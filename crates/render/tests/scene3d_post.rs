//! The scene's post chain: FXAA smooths a silhouette's stair steps and
//! leaves flat color alone; the bloom spreads light past what is near white;
//! a frame without a chain draws as it did, and lets the chain go; the
//! depth of field blurs what is out of focus alone; the motion blur
//! streaks what moved along its motion alone; a look's table maps each
//! color through it; an accumulation is the mean of its samples; a
//! highlight rings what is highlighted, faintly where it is covered; a
//! frame's own passes take the picture in light or as shown.

mod devices;

use std::sync::Arc;

use viso_gpu::scene::{tonemap, untonemap};
use viso_gpu::{CpuRaster, GpuBackend, RawWindowHandle, SurfaceId};
use viso_math::{LinearStraight, Quat, Vec3, vec3};
use viso_render::scene3d::{
    AutoExposure, Camera, ColorLut, DepthOfField, Grade, Material, MaterialId, MotionBlur, Outline,
    PassStage, Post, SceneFrame, ScenePass, Shape, ToneCurve, instance,
};
use viso_render::{Border, Primitive, Quad, Rect, Renderer, Rgba, SceneDraw, SceneSlot};

const W: u32 = 96;
const H: u32 = 96;
const SLOT: SceneSlot = SceneSlot(0);

struct Kit {
    gpu: CpuRaster,
    surface: SurfaceId,
    r: Renderer,
    revision: u64,
    /// What the UI draws behind the scene.
    behind: Rgba,
}

impl Kit {
    fn new() -> Kit {
        let mut gpu = CpuRaster::new();
        let surface = gpu.create_surface(RawWindowHandle::Headless, W, H);
        let format = gpu.surface_format(surface);
        viso_render::scene3d::link_for(&gpu);
        let mut r = Renderer::new(&mut gpu, format);
        r.set_surface_size([W as f32, H as f32], 1.0);
        Kit {
            gpu,
            surface,
            r,
            revision: 0,
            behind: Rgba::new(0.0, 0.0, 0.0, 1.0),
        }
    }

    fn draw(&mut self, frame: SceneFrame) -> Vec<u8> {
        let rect = Rect {
            x: 0.0,
            y: 0.0,
            w: W as f32,
            h: H as f32,
        };
        self.draw_in(frame, rect)
    }

    /// Draws `frame` in `rect` of the window, over black.
    fn draw_in(&mut self, mut frame: SceneFrame, rect: Rect) -> Vec<u8> {
        self.r.swap_scene(SLOT, &mut frame);
        self.revision += 1;
        let stream = vec![
            Primitive::Quad(Quad {
                rect,
                color: self.behind,
                radius: 0.0,
                border: Border::NONE,
            }),
            Primitive::Scene(SceneDraw {
                rect,
                slot: SLOT,
                revision: self.revision,
                mask: None,
            }),
        ];
        self.r.upload(&mut self.gpu, &stream);
        self.r.submit(
            &mut self.gpu,
            self.surface,
            [0.0, 0.0, 0.0, 1.0],
            [W as f32, H as f32],
        );
        self.gpu.read_pixels_bgra8(self.surface)
    }
}

fn red(px: &[u8], x: u32, y: u32) -> u8 {
    px[((y * W + x) * 4 + 2) as usize]
}

/// A white unlit cube turned on black, its edges diagonal on screen.
fn frame(post: Post) -> SceneFrame {
    let mut frame = SceneFrame::new();
    frame.camera = Camera {
        eye: vec3(0.0, 0.0, 5.0),
        target: Vec3::ZERO,
        ..Camera::default()
    };
    frame.background = LinearStraight::new(0.0, 0.0, 0.0, 1.0);
    frame.post = post;
    let turn = Quat::from_axis_angle(vec3(0.0, 0.0, 1.0), 0.5);
    frame.push_with(
        Shape::Cube,
        MaterialId::UNLIT,
        instance(
            Vec3::ZERO,
            turn,
            Vec3::splat(1.6),
            LinearStraight::new(1.0, 1.0, 1.0, 1.0),
        ),
    );
    frame
}

/// How many pixels are neither black nor white.
fn between(px: &[u8]) -> usize {
    px.chunks(4).filter(|p| p[2] > 12 && p[2] < 243).count()
}

/// How many pixels are neither black nor the gray's flat inside.
fn between_gray(px: &[u8], inside: u8) -> usize {
    px.chunks(4)
        .filter(|p| p[2] > 12 && p[2].abs_diff(inside) > 12)
        .count()
}

#[test]
fn fxaa_smooths_the_stair_steps_and_keeps_flat_color() {
    let mut plain = Kit::new();
    let sharp = plain.draw(frame(Post::NONE));
    assert_eq!(plain.r.take_scene_stats().post_passes, 0);
    let mut smoothed = Kit::new();
    let fxaa = Post {
        fxaa: true,
        ..Post::NONE
    };
    let soft = smoothed.draw(frame(fxaa));
    let stats = smoothed.r.take_scene_stats();
    assert_eq!(stats.post_passes, 1);
    assert!(
        between(&soft) > between(&sharp) + 20,
        "{} edge pixels in between, {} without",
        between(&soft),
        between(&sharp)
    );
    // The middle of the cube and the corner of the background as they were.
    assert_eq!(red(&soft, 48, 48), red(&sharp, 48, 48));
    assert_eq!(red(&soft, 2, 2), red(&sharp, 2, 2));
}

#[test]
fn the_bloom_spreads_light_past_the_bright() {
    let mut plain = Kit::new();
    let sharp = plain.draw(frame(Post::NONE));
    let mut glowing = Kit::new();
    let bloom = Post {
        bloom: 1.0,
        ..Post::NONE
    };
    let glow = glowing.draw(frame(bloom));
    assert_eq!(glowing.r.take_scene_stats().post_passes, 1);
    // Near the cube, but off it: dark without the bloom, lit with it.
    let lit = sharp
        .chunks(4)
        .zip(glow.chunks(4))
        .filter(|(s, g)| s[2] < 8 && g[2] > s[2] + 8)
        .count();
    assert!(lit > 100, "{lit} background pixels glow");
    assert!(
        red(&glow, 2, 2) < red(&glow, 30, 48),
        "it fades with distance"
    );
}

#[test]
fn a_wider_scatter_spreads_the_bloom_farther() {
    // A small cube four times past white on black.
    let glow = |scatter| {
        let mut k = Kit::new();
        let mut f = frame(Post {
            bloom: 1.0,
            threshold: 0.9,
            bloom_scatter: scatter,
            ..Post::NONE
        });
        f.clear_instances();
        let lit = k.r.create_scene_material(
            &mut k.gpu,
            &Material {
                base_color: LinearStraight::new(0.0, 0.0, 0.0, 1.0),
                emissive: [4.0; 3],
                ..Material::default()
            },
        );
        f.push_with(
            Shape::Cube,
            lit,
            instance(
                Vec3::ZERO,
                Quat::IDENTITY,
                Vec3::splat(0.4),
                LinearStraight::new(1.0, 1.0, 1.0, 1.0),
            ),
        );
        k.draw(f)
    };
    let (near, wide) = (glow(0.2), glow(0.9));
    // Far off the small bright cube, the wide scatter's glow; near it,
    // the narrow one's.
    let far = |px: &[u8]| (24..34).map(|x| u32::from(red(px, x, 48))).sum::<u32>();
    assert!(
        far(&wide) > far(&near) + 10,
        "{} {}",
        far(&wide),
        far(&near)
    );
    assert!(
        red(&near, 42, 48) >= red(&wide, 42, 48),
        "{} {}",
        red(&near, 42, 48),
        red(&wide, 42, 48)
    );
}

#[test]
fn a_brighter_light_past_white_glows_farther() {
    // A small glowing cube, white in the middle however bright it is.
    let glow_of = |light: f32| {
        let mut k = Kit::new();
        let material = k.r.create_scene_material(
            &mut k.gpu,
            &Material {
                base_color: LinearStraight::new(0.0, 0.0, 0.0, 1.0),
                emissive: [light; 3],
                ..Material::default()
            },
        );
        let mut f = frame(Post {
            bloom: 1.0,
            ..Post::NONE
        });
        f.clear_instances();
        f.push_with(
            Shape::Cube,
            material,
            instance(
                Vec3::ZERO,
                Quat::IDENTITY,
                Vec3::splat(0.6),
                LinearStraight::new(1.0, 1.0, 1.0, 1.0),
            ),
        );
        k.draw(f)
    };
    let dim = glow_of(2.0);
    let bright = glow_of(20.0);
    assert!(red(&dim, 48, 48) > 240 && red(&bright, 48, 48) > 240);
    // Off the cube the brighter one lights more of the black around it.
    let lit = |px: &[u8]| px.chunks(4).filter(|p| p[2] > 24).count();
    assert!(
        lit(&bright) > lit(&dim) + 200,
        "{} pixels lit around the bright light, {} around the dim",
        lit(&bright),
        lit(&dim)
    );
    assert!(red(&bright, 48, 26) > red(&dim, 48, 26) + 8);
}

/// The white cube turned on black, seen from `eye`.
fn seen_from(post: Post, eye: Vec3) -> SceneFrame {
    let mut f = frame(post);
    f.camera.eye = eye;
    f
}

#[test]
fn taa_smooths_a_still_edge_over_fills() {
    let taa = Post {
        taa: true,
        ..Post::NONE
    };
    let mut plain = Kit::new();
    let sharp = plain.draw(frame(Post::NONE));
    let mut resolved = Kit::new();
    let first = resolved.draw(frame(taa));
    let mut soft = first.clone();
    for _ in 0..16 {
        soft = resolved.draw(frame(taa));
    }
    assert!(
        between(&soft) > between(&sharp) + 20,
        "{} edge pixels in between, {} without",
        between(&soft),
        between(&sharp)
    );
    // The middle of the cube and the corner of the background as they were.
    for (x, y) in [(48, 48), (2, 2)] {
        assert!(red(&soft, x, y).abs_diff(red(&sharp, x, y)) <= 2);
    }
    // A fill more changes the converged picture little.
    let again = resolved.draw(frame(taa));
    let moved = again
        .chunks(4)
        .zip(soft.chunks(4))
        .filter(|(a, b)| a[2].abs_diff(b[2]) > 24)
        .count();
    assert!(moved < 20, "{moved} pixels flicker");
}

#[test]
fn taa_follows_a_moving_camera_without_a_ghost() {
    let taa = Post {
        taa: true,
        ..Post::NONE
    };
    let (from, to) = (vec3(0.0, 0.0, 5.0), vec3(1.5, 0.0, 5.0));
    let mut moving = Kit::new();
    for _ in 0..12 {
        moving.draw(seen_from(taa, from));
    }
    let after = moving.draw(seen_from(taa, to));
    let mut still = Kit::new();
    let mut settled = Vec::new();
    for _ in 0..12 {
        settled = still.draw(seen_from(taa, to));
    }
    // Off the edges, where the settled picture is flat, they agree: no copy
    // of the cube where it was.
    let flat = |x: u32, y: u32| {
        let near: Vec<u8> = (x.saturating_sub(1)..=(x + 1).min(W - 1))
            .flat_map(|x| (y.saturating_sub(1)..=(y + 1).min(H - 1)).map(move |y| (x, y)))
            .map(|(x, y)| red(&settled, x, y))
            .collect();
        near.iter().max().unwrap() - near.iter().min().unwrap() < 24
    };
    let ghost = (0..H)
        .flat_map(|y| (0..W).map(move |x| (x, y)))
        .filter(|&(x, y)| flat(x, y) && red(&after, x, y).abs_diff(red(&settled, x, y)) > 24)
        .count();
    assert!(
        ghost < 4,
        "{ghost} pixels off the settled picture away from its edges"
    );
    // And its edges are near the settled ones: the history followed the
    // camera, so it still holds their smoothing (read where the camera
    // was, it would be a copy of other edges).
    let edges: Vec<(u32, u32)> = (0..H)
        .flat_map(|y| (0..W).map(move |x| (x, y)))
        .filter(|&(x, y)| !flat(x, y))
        .collect();
    let off: u32 = edges
        .iter()
        .map(|&(x, y)| u32::from(red(&after, x, y).abs_diff(red(&settled, x, y))))
        .sum();
    let mean = off / edges.len() as u32;
    assert!(
        mean < 50,
        "edge pixels {mean} off the settled ones on average"
    );
}

#[test]
fn a_frame_without_a_chain_draws_as_before_and_lets_it_go() {
    let mut k = Kit::new();
    let before = k.draw(frame(Post::NONE));
    k.draw(frame(Post::GLOW));
    k.r.take_scene_stats();
    let after = k.draw(frame(Post::NONE));
    assert_eq!(k.r.take_scene_stats().post_passes, 0);
    assert_eq!(after, before, "pixel for pixel");
}

#[test]
fn fxaa_over_a_clear_picture_leaves_what_is_behind_it_alone() {
    // A flat view: a thin bar over a clear background, the UI behind it
    // gray.
    let flat = |post: Post| {
        let mut frame = SceneFrame::new();
        frame.camera = Camera {
            eye: vec3(0.0, 0.0, 5.0),
            target: Vec3::ZERO,
            ..Camera::default()
        };
        frame.background = LinearStraight::new(0.0, 0.0, 0.0, 0.0);
        frame.post = post;
        frame.push_with(
            Shape::Cube,
            MaterialId::UNLIT,
            instance(
                vec3(-0.5, 0.3, 0.0),
                Quat::IDENTITY,
                vec3(1.0, 0.1, 0.1),
                LinearStraight::new(0.9, 0.9, 0.2, 1.0),
            ),
        );
        frame
    };
    let fxaa = Post {
        fxaa: true,
        ..Post::NONE
    };
    let rect = Rect {
        x: 7.0,
        y: 21.0,
        w: 83.0,
        h: 51.0,
    };
    let gray = || Kit {
        behind: Rgba::new(0.5, 0.5, 0.5, 1.0),
        ..Kit::new()
    };
    let sharp = gray().draw_in(flat(Post::NONE), rect);
    let soft = gray().draw_in(flat(fxaa), rect);
    let far: Vec<(u32, u32)> = (0..H)
        .flat_map(|y| (0..W).map(move |x| (x, y)))
        .filter(|&(x, y)| {
            let at = ((y * W + x) * 4) as usize;
            sharp[at..at + 4] != soft[at..at + 4]
        })
        .collect();
    // Only pixels at the bar's edges change.
    let (ys, xs): (Vec<u32>, Vec<u32>) = far.iter().map(|&(x, y)| (y, x)).unzip();
    assert!(
        far.len() < 80,
        "{} pixels changed, rows {:?}..{:?}, columns {:?}..{:?}",
        far.len(),
        ys.iter().min(),
        ys.iter().max(),
        xs.iter().min(),
        xs.iter().max()
    );
}

/// The turned white cube at `x`, moved by `motion` in the latest step,
/// drawn `lag` behind it.
fn moving(x: f32, motion: f32, lag: f32) -> SceneFrame {
    let mut f = frame(Post {
        taa: true,
        ..Post::NONE
    });
    f.clear_instances();
    let turn = Quat::from_axis_angle(vec3(0.0, 0.0, 1.0), 0.5);
    let mut box_at = instance(
        vec3(x, 0.0, 0.0),
        turn,
        Vec3::splat(1.2),
        LinearStraight::new(1.0, 1.0, 1.0, 1.0),
    );
    box_at.motion = [motion, 0.0, 0.0, 0.0];
    f.push_with(Shape::Cube, MaterialId::UNLIT, box_at);
    f.lag = lag;
    f
}

/// The cube moving right by `v` a step for `steps` steps, two fills a
/// step: half way, then where the step left it. With `vectors` each fill
/// is drawn as the frame of a simulation draws it, at the step's place
/// less its motion by the lag, so the motion pass sees it move; without,
/// at the same place with no motion, so the resolve reprojects it by its
/// depth alone. Returns the last fill and the cube's place.
fn sweep(k: &mut Kit, v: f32, steps: u32, vectors: bool) -> (Vec<u8>, f32) {
    let mut x = -1.5;
    let mut last = Vec::new();
    for _ in 0..steps {
        x += v;
        for lag in [0.5, 0.0] {
            last = if vectors {
                k.draw(moving(x, v, lag))
            } else {
                k.draw(moving(x - v * lag, 0.0, 0.0))
            };
        }
    }
    (last, x)
}

#[test]
fn taa_moves_a_moving_cube_s_history_with_it_and_leaves_no_trail() {
    let trail_of = |vectors: bool| {
        let mut k = Kit::new();
        let (last, x) = sweep(&mut k, 0.1, 20, vectors);
        let motion_draws = k.r.take_scene_stats().motion_draws;
        // The cube where it ended, drawn sharp.
        let mut sharp = moving(x, 0.0, 0.0);
        sharp.post = Post::NONE;
        let sharp = Kit::new().draw(sharp);
        // Off the cube and its edges, where it was a few fills ago and the
        // background is black: what of it is left there.
        let off = |x: u32, y: u32| {
            (x.saturating_sub(1)..=(x + 1).min(W - 1))
                .all(|x| (y.saturating_sub(1)..=(y + 1).min(H - 1)).all(|y| red(&sharp, x, y) == 0))
        };
        let trail: u32 = (0..H)
            .flat_map(|y| (0..W).map(move |x| (x, y)))
            .filter(|&(x, y)| off(x, y))
            .map(|(x, y)| u32::from(red(&last, x, y)))
            .sum();
        (trail, motion_draws)
    };
    let (depth_only, none) = trail_of(false);
    let (vectors, drawn) = trail_of(true);
    assert_eq!(none, 0, "nothing moves without motion");
    assert!(drawn >= 39, "{drawn} motion draws over 40 fills");
    assert!(
        depth_only > 4000,
        "reprojected by its depth it trails: {depth_only}"
    );
    assert!(
        vectors * 4 < depth_only,
        "a trail of {vectors} with motion vectors, {depth_only} without"
    );
}

/// The FNV-1a hash of the twelve fills of the still scene below as the
/// resolve drew them before the motion pass was added.
const STILL_HASH: u64 = 0x8467_5cbe_73e9_ea86;

#[test]
fn a_still_scene_draws_no_motion_and_resolves_as_it_did() {
    let mut k = Kit::new();
    let still = || {
        let mut f = frame(Post {
            taa: true,
            ..Post::NONE
        });
        f.push(
            Shape::Sphere,
            instance(
                vec3(1.2, 0.5, -1.0),
                Quat::from_axis_angle(vec3(0.0, 0.0, 1.0), 0.5),
                Vec3::splat(1.0),
                LinearStraight::new(0.2, 0.6, 0.9, 1.0),
            ),
        );
        f
    };
    let mut hash = 0xcbf2_9ce4_8422_2325u64;
    let mut passes = Vec::new();
    for _ in 0..12 {
        for b in k.draw(still()) {
            hash = (hash ^ u64::from(b)).wrapping_mul(0x0100_0000_01b3);
        }
        let stats = k.r.take_scene_stats();
        assert_eq!(stats.motion_draws, 0);
        passes.push(stats.passes);
    }
    // The motion target is cleared once, when it is made, and no more.
    assert_eq!(passes[0], passes[1] + 1, "{passes:?}");
    assert!(passes[1..].iter().all(|&p| p == passes[1]), "{passes:?}");
    // Pixel for pixel the twelve fills the resolve made before it read
    // motion vectors.
    assert_eq!(hash, STILL_HASH, "{hash:#018x}");
}

fn graded(grade: Grade) -> Post {
    Post {
        grade,
        ..Post::NONE
    }
}

fn at(px: &[u8], x: u32, y: u32) -> [u8; 3] {
    let i = ((y * W + x) * 4) as usize;
    [px[i + 2], px[i + 1], px[i]]
}

/// A cube of `color`, glowing `light` times past white, filling the view.
fn lit_frame(k: &mut Kit, post: Post, color: [f32; 3], light: f32) -> SceneFrame {
    let material = k.r.create_scene_material(
        &mut k.gpu,
        &Material {
            base_color: LinearStraight::new(0.0, 0.0, 0.0, 1.0),
            emissive: color.map(|c| c * light),
            ..Material::default()
        },
    );
    let mut f = frame(post);
    f.background = LinearStraight::new(0.6, 0.6, 0.6, 1.0);
    f.clear_instances();
    f.push_with(
        Shape::Cube,
        material,
        instance(
            Vec3::ZERO,
            Quat::IDENTITY,
            Vec3::splat(2.5),
            LinearStraight::new(1.0, 1.0, 1.0, 1.0),
        ),
    );
    f
}

#[test]
fn a_grade_left_at_none_runs_no_pass() {
    let mut k = Kit::new();
    k.draw(frame(graded(Grade::NONE)));
    assert_eq!(k.r.take_scene_stats().post_passes, 0);
}

#[test]
fn a_vignette_darkens_the_corners_and_keeps_the_centre() {
    let mut plain = Kit::new();
    let f = lit_frame(&mut plain, Post::NONE, [0.6; 3], 1.0);
    let flat = plain.draw(f);
    assert!(at(&flat, 3, 3)[0] > 150);
    let mut k = Kit::new();
    let vignette = Grade {
        vignette: 0.8,
        vignette_softness: 0.8,
        ..Grade::NONE
    };
    let f = lit_frame(&mut k, graded(vignette), [0.6; 3], 1.0);
    let px = k.draw(f);
    assert_eq!(k.r.take_scene_stats().post_passes, 1);
    let centre = at(&px, 48, 48)[0];
    assert!(centre.abs_diff(at(&flat, 48, 48)[0]) <= 2, "{centre}");
    assert!(
        at(&px, 3, 3)[0] + 40 < centre,
        "{:?} {centre}",
        at(&px, 3, 3)
    );
}

#[test]
fn no_saturation_draws_grey_and_a_fade_reaches_its_color() {
    let mut k = Kit::new();
    let grey = Grade {
        saturation: 0.0,
        ..Grade::NONE
    };
    let f = lit_frame(&mut k, graded(grey), [0.8, 0.1, 0.1], 1.0);
    let [r, g, b] = at(&k.draw(f), 48, 48);
    assert!(r.abs_diff(g) <= 2 && g.abs_diff(b) <= 2, "{r} {g} {b}");
    let mut k = Kit::new();
    let fade = Grade {
        fade: [0.0, 0.0, 1.0],
        fade_amount: 1.0,
        ..Grade::NONE
    };
    let f = lit_frame(&mut k, graded(fade), [0.8, 0.1, 0.1], 1.0);
    let px = k.draw(f);
    for (x, y) in [(48, 48), (2, 2)] {
        let [r, g, b] = at(&px, x, y);
        assert!(r < 3 && g < 3 && b > 250, "{r} {g} {b}");
    }
}

#[test]
fn bars_black_out_the_top_and_bottom_of_the_picture() {
    let mut k = Kit::new();
    let bars = Grade {
        bars: 0.2,
        ..Grade::NONE
    };
    let f = lit_frame(&mut k, graded(bars), [0.6; 3], 1.0);
    let px = k.draw(f);
    assert_eq!(k.r.take_scene_stats().post_passes, 1);
    let h = H as f32;
    for y in [0, (h * 0.2) as u32 - 2, (h * 0.8) as u32 + 2, H - 1] {
        assert_eq!(at(&px, W / 2, y), [0; 3], "{y}");
    }
    for y in [(h * 0.2) as u32 + 2, H / 2, (h * 0.8) as u32 - 2] {
        assert!(at(&px, W / 2, y)[0] > 150, "{y}: {:?}", at(&px, W / 2, y));
    }
}

#[test]
fn the_curves_take_light_past_white_each_its_own_way() {
    let look = |curve: ToneCurve, exposure: f32| {
        let mut k = Kit::new();
        let post = Post {
            bloom: 0.01,
            grade: Grade {
                curve,
                exposure,
                ..Grade::NONE
            },
            ..Post::NONE
        };
        let f = lit_frame(&mut k, post, [0.9, 0.3, 0.1], 0.6);
        at(&k.draw(f), 48, 48)
    };
    let curves = [
        ToneCurve::Neutral,
        ToneCurve::Reinhard,
        ToneCurve::Aces,
        ToneCurve::Agx,
        ToneCurve::Filmic,
        ToneCurve::Linear,
    ];
    let looks: Vec<_> = curves.iter().map(|&c| look(c, 0.0)).collect();
    for (i, a) in looks.iter().enumerate() {
        for b in &looks[i + 1..] {
            assert_ne!(a, b, "{looks:?}");
        }
    }
    // A stop brighter is brighter under every curve.
    for (&c, dim) in curves.iter().zip(&looks) {
        let bright = look(c, 1.0);
        assert!(bright[1] > dim[1], "{c:?}: {bright:?} vs {dim:?}");
    }
}

#[test]
fn grain_and_aberration_move_pixels_and_a_new_seed_moves_the_grain() {
    let draw = |grade: Grade| {
        let mut k = Kit::new();
        let f = lit_frame(&mut k, graded(grade), [0.5; 3], 1.0);
        k.draw(f)
    };
    let flat = draw(Grade {
        contrast: 1.0001,
        ..Grade::NONE
    });
    let grain = |seed: f32| {
        draw(Grade {
            grain: 0.2,
            grain_seed: seed,
            ..Grade::NONE
        })
    };
    let (one, two) = (grain(0.0), grain(17.0));
    let moved = |a: &[u8], b: &[u8]| a.chunks(4).zip(b.chunks(4)).filter(|(p, q)| p != q).count();
    assert!(moved(&flat, &one) > 4000, "{}", moved(&flat, &one));
    assert!(moved(&one, &two) > 4000, "{}", moved(&one, &two));
    // The aberration splits the white cube's turned edges into red and
    // blue over black.
    let fringe = |px: &[u8]| px.chunks(4).filter(|p| p[2].abs_diff(p[0]) > 20).count();
    let mut k = Kit::new();
    let plain = k.draw(frame(Post::NONE));
    let mut k = Kit::new();
    let split = k.draw(frame(graded(Grade {
        aberration: 0.2,
        ..Grade::NONE
    })));
    assert_eq!(fringe(&plain), 0);
    assert!(fringe(&split) > 30, "{} fringe pixels", fringe(&split));
}

/// Grain is film's: it stirs the midtones and leaves the shadows nearly
/// as they are, so a dim picture is not drowned in it.
#[test]
fn grain_stirs_the_midtones_far_more_than_the_shadows() {
    // The mean change grain makes to a picture of one `light` all over.
    let spread = |light: f32| {
        let draw = |grain: f32| {
            let mut k = Kit::new();
            let post = graded(Grade {
                grain,
                contrast: 1.0001,
                ..Grade::NONE
            });
            let mut f = lit_frame(&mut k, post, [light; 3], 1.0);
            f.background = LinearStraight::new(light, light, light, 1.0);
            k.draw(f)
        };
        let (flat, grainy) = (draw(0.0), draw(0.2));
        let moved: u64 = flat
            .chunks(4)
            .zip(grainy.chunks(4))
            .map(|(p, q)| u64::from(p[1].abs_diff(q[1])))
            .sum();
        moved as f64 / (flat.len() / 4) as f64
    };
    let (dark, mid) = (spread(0.004), spread(0.2));
    assert!(mid > 2.0, "the midtones move: {mid}");
    assert!(
        dark * 3.0 < mid,
        "the shadows move {dark}, the midtones {mid}"
    );
}

#[test]
fn the_meter_brings_a_dim_and_a_bright_picture_towards_middle_grey() {
    let metered = Post {
        exposure: AutoExposure::EYE,
        ..Post::NONE
    };
    let plain = Post {
        grade: Grade {
            curve: ToneCurve::Reinhard,
            ..Grade::NONE
        },
        ..Post::NONE
    };
    let metered = Post {
        grade: plain.grade,
        ..metered
    };
    let centre = |post: Post, light: f32| {
        let mut k = Kit::new();
        let mut f = lit_frame(&mut k, post, [1.0; 3], light);
        f.background = LinearStraight::new(0.0, 0.0, 0.0, 1.0);
        at(&k.draw(f), 48, 48)[1]
    };
    let (dim, bright) = (0.02, 40.0);
    assert!(centre(metered, dim) > centre(plain, dim) + 40);
    assert!(centre(metered, bright) + 40 < centre(plain, bright));
    // Both land near the same grey however far apart the light.
    assert!(centre(metered, dim).abs_diff(centre(metered, bright)) < 24);
}

#[test]
fn the_meter_eases_from_one_fill_to_the_next() {
    let post = Post {
        exposure: AutoExposure {
            speed: 0.1,
            ..AutoExposure::OFF
        },
        ..Post::NONE
    };
    let mut k = Kit::new();
    let mut f = lit_frame(&mut k, post, [1.0; 3], 0.05);
    f.background = LinearStraight::new(0.0, 0.0, 0.0, 1.0);
    let settled = at(&k.draw(f), 48, 48)[1];
    // The light jumps up: the first fill after it is still exposed for the
    // dark, so it is brighter than where it settles.
    let mut seen = Vec::new();
    for _ in 0..40 {
        let mut f = lit_frame(&mut k, post, [1.0; 3], 2.0);
        f.background = LinearStraight::new(0.0, 0.0, 0.0, 1.0);
        seen.push(at(&k.draw(f), 48, 48)[1]);
    }
    assert!(seen[0] > seen[39] + 30, "{settled} then {seen:?}");
    assert!(seen.windows(2).all(|w| w[1] <= w[0] + 1), "{seen:?}");
    assert!(seen[39].abs_diff(settled) < 24, "{settled} then {seen:?}");
}

/// A white cube near the camera on the left and a grey one far on the
/// right, through `post`.
fn near_and_far(post: Post) -> SceneFrame {
    let mut frame = SceneFrame::new();
    frame.camera = Camera {
        eye: vec3(0.0, 0.0, 5.0),
        target: Vec3::ZERO,
        ..Camera::default()
    };
    frame.background = LinearStraight::new(0.0, 0.0, 0.0, 1.0);
    frame.post = post;
    let turn = Quat::from_axis_angle(vec3(0.3, 1.0, 0.2).normalize(), 0.6);
    for (at, size, grey) in [
        (vec3(-0.9, 0.0, 1.5), 0.6, 1.0),
        (vec3(4.0, 0.0, -6.0), 2.0, 0.6),
    ] {
        frame.push_with(
            Shape::Cube,
            MaterialId::UNLIT,
            instance(
                at,
                turn,
                Vec3::splat(size),
                LinearStraight::new(grey, grey, grey, 1.0),
            ),
        );
    }
    frame
}

fn focused(distance: f32) -> Post {
    Post {
        focus: DepthOfField {
            distance,
            range: 2.5,
            blur: 0.03,
        },
        ..Post::NONE
    }
}

/// How many pixels left of the gap between the cubes and right of it are
/// neither black nor either cube's color: the white near one's, the grey
/// far one's.
fn soft_halves(px: &[u8]) -> (usize, usize) {
    let grey = red(&Kit::new().draw(near_and_far(Post::NONE)), 66, 48);
    let mut halves = (0, 0);
    for y in 0..H {
        for x in 0..W {
            let r = red(px, x, y);
            let soft = [0, grey, 255].iter().all(|c| r.abs_diff(*c) > 8);
            if soft && x < 52 {
                halves.0 += 1;
            } else if soft {
                halves.1 += 1;
            }
        }
    }
    halves
}

#[test]
fn the_depth_of_field_blurs_what_is_out_of_focus_and_keeps_what_is_in_it() {
    let mut k = Kit::new();
    let sharp = k.draw(near_and_far(Post::NONE));
    let (near0, far0) = soft_halves(&sharp);
    let mut k = Kit::new();
    let on_near = k.draw(near_and_far(focused(3.6)));
    assert_eq!(k.r.take_scene_stats().post_passes, 1);
    let (near1, far1) = soft_halves(&on_near);
    let mut k = Kit::new();
    let on_far = k.draw(near_and_far(focused(11.7)));
    let (near2, far2) = soft_halves(&on_far);
    // In focus near: the near cube as sharp as without, the far one soft.
    assert!(
        near1 <= near0 + 8,
        "{near1} soft near pixels, {near0} sharp"
    );
    assert!(far1 > far0 + 40, "{far1} soft far pixels, {far0} sharp");
    // In focus far: the other way about.
    assert!(far2 <= far0 + 8, "{far2} soft far pixels, {far0} sharp");
    assert!(
        near2 > near0 + 40,
        "{near2} soft near pixels, {near0} sharp"
    );
    // The middles of each cube keep their color.
    assert!(red(&on_near, 24, 48).abs_diff(red(&sharp, 24, 48)) <= 1);
    assert!(red(&on_far, 66, 48).abs_diff(red(&sharp, 66, 48)) <= 1);
}

#[test]
fn the_depth_of_field_runs_under_taa_and_the_bloom_and_lets_its_targets_go() {
    let mut k = Kit::new();
    let lens = focused(11.7).focus;
    for post in [
        Post {
            focus: lens,
            ..Post::TEMPORAL
        },
        Post {
            focus: lens,
            ..Post::GLOW
        },
        Post::NONE,
    ] {
        let px = (0..3).map(|_| k.draw(near_and_far(post))).last().unwrap();
        let (near, _) = soft_halves(&px);
        if post.focus.on() {
            assert!(near > 40, "{post:?}: {near} soft near pixels");
        }
        assert!(red(&px, 66, 48) > 100, "{post:?}: the far cube shows");
    }
}

/// [`near_and_far`] in focus far, drawn on a device.
struct Lens;

impl devices::Draw for Lens {
    fn draw<B: devices::Device>(&self, gpu: &mut B) -> Vec<u8> {
        use viso_gpu::{TextureDesc, TextureFormat};
        viso_render::scene3d::link_for(gpu);
        let mut r = Renderer::new(gpu, TextureFormat::Bgra8Unorm);
        r.set_surface_size([W as f32, H as f32], 1.0);
        let mut frame = near_and_far(focused(11.7));
        r.swap_scene(SLOT, &mut frame);
        let rect = Rect {
            x: 0.0,
            y: 0.0,
            w: W as f32,
            h: H as f32,
        };
        r.upload(
            gpu,
            &[Primitive::Scene(SceneDraw {
                rect,
                slot: SLOT,
                revision: 1,
                mask: None,
            })],
        );
        let target = gpu.create_texture(&TextureDesc {
            width: W,
            height: H,
            format: TextureFormat::Bgra8Unorm,
            render_target: true,
            label: "lens",
        });
        r.render_to_texture(gpu, target, [0.0, 0.0, 0.0, 1.0], [W as f32, H as f32]);
        gpu.read(target)
    }
}

#[test]
fn the_depth_of_field_draws_alike_on_every_device_here() {
    use devices::Draw as _;
    let cpu = Lens.draw(&mut CpuRaster::new());
    for (device, px) in devices::on_devices(&Lens) {
        let off = devices::differing(&cpu, &px, 4);
        assert!(
            off * 100 < (W * H) as usize,
            "{off} pixels differ between the CPU raster and {device}"
        );
    }
}

/// How many pixels are near white, and the mean column they lie in.
fn white_spread(px: &[u8]) -> (usize, f32) {
    let (mut n, mut sum) = (0, 0.0);
    for y in 0..H {
        for x in 0..W {
            if red(px, x, y) > 200 {
                n += 1;
                sum += x as f32;
            }
        }
    }
    (n, sum / n.max(1) as f32)
}

#[test]
fn a_zoom_and_a_shake_move_the_frame_and_a_tint_colors_the_bloom() {
    let graded = |zoom, shake| Post {
        grade: Grade {
            zoom,
            shake,
            ..Grade::NONE
        },
        ..Post::NONE
    };
    // The cube from farther off, a quarter of the frame.
    let frame = |post| {
        let mut f = frame(post);
        f.camera.eye = vec3(0.0, 0.0, 11.0);
        f
    };
    let (n, x) = white_spread(&Kit::new().draw(frame(Post::NONE)));
    let (zn, zx) = white_spread(&Kit::new().draw(frame(graded(1.5, [0.0; 2]))));
    assert!(
        zn as f32 > n as f32 * 1.8,
        "zoomed in: {zn} white, {n} before"
    );
    assert!((zx - x).abs() < 1.5, "about the centre: {zx} against {x}");
    let (sn, sx) = white_spread(&Kit::new().draw(frame(graded(1.0, [0.1, 0.0]))));
    assert!(
        sn.abs_diff(n) * 20 < n,
        "the same cube: {sn} white, {n} before"
    );
    assert!(
        (x - sx - 0.1 * W as f32).abs() < 1.5,
        "a tenth of the width left: {sx} against {x}"
    );
    // Off the cube, the halation glows red, not grey.
    let px = Kit::new().draw(frame(Post::HALATION));
    let glow = px
        .chunks(4)
        .filter(|p| p[2] > 12 && p[2] < 200 && p[2] > p[1] + 8 && p[1] >= p[0])
        .count();
    assert!(glow > 100, "{glow} red-orange pixels about the cube");
}

/// How many pixels are near black.
fn inked(px: &[u8]) -> usize {
    px.chunks(4).filter(|p| p[2] < 40).count()
}

#[test]
fn outlines_ink_a_cube_s_silhouette_and_its_creases() {
    let draw = |outline| {
        let mut k = Kit::new();
        let mut f = near_and_far(Post {
            outline,
            ..Post::NONE
        });
        f.background = LinearStraight::new(1.0, 1.0, 1.0, 1.0);
        k.draw(f)
    };
    let plain = draw(Outline::OFF);
    let silhouette = draw(Outline {
        width: 1.0,
        ..Outline::OFF
    });
    let creased = draw(Outline {
        width: 1.0,
        ..Outline::INK
    });
    let (a, b, c) = (inked(&plain), inked(&silhouette), inked(&creased));
    assert_eq!(a, 0, "white cubes on white");
    assert!(b > 150, "the silhouettes: {b} dark pixels");
    assert!(c > b + 20, "and the creases: {c} dark pixels, {b} without");
    // The middle of the near cube's face keeps its shade.
    assert_eq!(at(&creased, 24, 48), at(&plain, 24, 48));
}

/// An outlined, lit cube drawn on a device.
struct Inked;

impl devices::Draw for Inked {
    fn draw<B: devices::Device>(&self, gpu: &mut B) -> Vec<u8> {
        use viso_gpu::{TextureDesc, TextureFormat};
        viso_render::scene3d::link_for(gpu);
        let mut r = Renderer::new(gpu, TextureFormat::Bgra8Unorm);
        r.set_surface_size([W as f32, H as f32], 1.0);
        let mut frame = near_and_far(Post {
            outline: Outline::INK,
            ..Post::NONE
        });
        frame.background = LinearStraight::new(0.3, 0.4, 0.5, 1.0);
        r.swap_scene(SLOT, &mut frame);
        let rect = Rect {
            x: 0.0,
            y: 0.0,
            w: W as f32,
            h: H as f32,
        };
        r.upload(
            gpu,
            &[Primitive::Scene(SceneDraw {
                rect,
                slot: SLOT,
                revision: 1,
                mask: None,
            })],
        );
        let target = gpu.create_texture(&TextureDesc {
            width: W,
            height: H,
            format: TextureFormat::Bgra8Unorm,
            render_target: true,
            label: "inked",
        });
        r.render_to_texture(gpu, target, [0.0, 0.0, 0.0, 1.0], [W as f32, H as f32]);
        gpu.read(target)
    }
}

#[test]
fn outlines_draw_alike_on_every_device_here() {
    use devices::Draw as _;
    let cpu = Inked.draw(&mut CpuRaster::new());
    for (device, px) in devices::on_devices(&Inked) {
        let off = devices::differing(&cpu, &px, 4);
        assert!(
            off * 100 < (W * H) as usize,
            "{off} pixels differ between the CPU raster and {device}"
        );
    }
}

/// A whole fill's motion a streak, as long as a pass takes.
const STREAKING: Post = Post {
    motion_blur: MotionBlur {
        shutter: 1.0,
        most: MotionBlur::MOST,
    },
    ..Post::NONE
};

/// A white unturned cube at `x` on black, moved by `motion` in the latest
/// step, drawn `lag` behind it, seen from `eye`: its sides upright on the
/// screen, its top and bottom level.
fn upright(post: Post, x: f32, motion: f32, lag: f32, eye: Vec3) -> SceneFrame {
    let mut f = SceneFrame::new();
    f.camera = Camera {
        eye,
        target: vec3(eye.x, 0.0, 0.0),
        ..Camera::default()
    };
    f.background = LinearStraight::new(0.0, 0.0, 0.0, 1.0);
    f.post = post;
    let mut cube = instance(
        vec3(x, 0.0, 0.0),
        Quat::IDENTITY,
        Vec3::splat(1.2),
        LinearStraight::new(1.0, 1.0, 1.0, 1.0),
    );
    cube.motion = [motion, 0.0, 0.0, 0.0];
    f.push_with(Shape::Cube, MaterialId::UNLIT, cube);
    f.lag = lag;
    f
}

/// How many pixels of row `y` are neither black nor white.
fn between_across(px: &[u8], y: u32) -> usize {
    (0..W)
        .filter(|&x| (13..243).contains(&red(px, x, y)))
        .count()
}

/// How many pixels of column `x` are neither black nor white.
fn between_down(px: &[u8], x: u32) -> usize {
    (0..H)
        .filter(|&y| (13..243).contains(&red(px, x, y)))
        .count()
}

/// The upright cube moving right by `v` a step for `steps` steps, two
/// fills a step as a simulation draws them; the last fill and where the
/// cube was drawn in it.
fn streak_sweep(k: &mut Kit, post: Post, v: f32, steps: u32) -> (Vec<u8>, f32) {
    let eye = vec3(0.0, 0.0, 5.0);
    let mut x = -1.0;
    let mut last = Vec::new();
    for _ in 0..steps {
        x += v;
        for lag in [0.5, 0.0] {
            last = k.draw(upright(post, x, v, lag, eye));
        }
    }
    (last, x)
}

#[test]
fn the_motion_blur_streaks_a_moving_cube_along_its_motion_alone() {
    let eye = vec3(0.0, 0.0, 5.0);
    let mut k = Kit::new();
    let (blurred, x) = streak_sweep(&mut k, STREAKING, 0.8, 3);
    let sharp = Kit::new().draw(upright(Post::NONE, x, 0.0, 0.0, eye));
    // Across, its sides streak; down, its top and bottom stay sharp.
    let (across, sharp_across) = (between_across(&blurred, 48), between_across(&sharp, 48));
    assert!(
        across >= sharp_across + 8,
        "{across} soft pixels across, {sharp_across} sharp"
    );
    let centre = (0..W).find(|&x| red(&sharp, x, 48) > 128).unwrap() + 8;
    let down = between_down(&blurred, centre);
    assert!(
        down <= between_down(&sharp, centre) + 2,
        "{down} soft pixels down its middle"
    );
    // Its middle and the far corners are as they were.
    for (x, y) in [(centre, 48), (2, 2), (93, 93)] {
        assert!(
            red(&blurred, x, y).abs_diff(red(&sharp, x, y)) <= 2,
            "{x} {y}"
        );
    }
    // Held still, it draws as it does without the blur.
    let mut k = Kit::new();
    let mut still = Vec::new();
    for _ in 0..3 {
        still = k.draw(upright(STREAKING, x, 0.0, 0.0, eye));
    }
    let worst = still
        .iter()
        .zip(&sharp)
        .map(|(a, b)| a.abs_diff(*b))
        .max()
        .unwrap();
    assert!(worst <= 2, "a still cube {worst} off its sharp picture");
    assert!(k.r.take_scene_stats().motion_draws == 0);
}

#[test]
fn the_motion_blur_streaks_the_still_world_as_the_camera_moves() {
    let mut k = Kit::new();
    k.draw(upright(STREAKING, 0.0, 0.0, 0.0, vec3(0.0, 0.0, 5.0)));
    let panned = k.draw(upright(STREAKING, 0.0, 0.0, 0.0, vec3(0.4, 0.0, 5.0)));
    let sharp = Kit::new().draw(upright(Post::NONE, 0.0, 0.0, 0.0, vec3(0.4, 0.0, 5.0)));
    let (across, sharp_across) = (between_across(&panned, 48), between_across(&sharp, 48));
    assert!(
        across >= sharp_across + 6,
        "{across} soft pixels across, {sharp_across} sharp"
    );
    // A fill later, held still, it is sharp again.
    let held = k.draw(upright(STREAKING, 0.0, 0.0, 0.0, vec3(0.4, 0.0, 5.0)));
    assert_eq!(between_across(&held, 48), sharp_across);
}

#[test]
fn the_motion_blur_runs_under_taa_and_the_bloom_and_lets_its_targets_go() {
    let mut k = Kit::new();
    let post = Post {
        motion_blur: MotionBlur::FILM,
        ..Post::TEMPORAL
    };
    let (blurred, _) = streak_sweep(&mut k, post, 0.8, 3);
    assert!(k.r.take_scene_stats().motion_draws > 0);
    let mut plain = Kit::new();
    let (resolved, _) = streak_sweep(&mut plain, Post::TEMPORAL, 0.8, 3);
    // Behind its trailing edge, more of its light: the streak.
    let trailing = |px: &[u8]| (40..50).map(|x| u32::from(red(px, x, 48))).sum::<u32>();
    assert!(
        trailing(&blurred) > trailing(&resolved) + 60,
        "{} behind the edge, {} without the blur",
        trailing(&blurred),
        trailing(&resolved)
    );
    // Turned off, the chain is made again without it.
    let eye = vec3(0.0, 0.0, 5.0);
    let off = k.draw(upright(Post::TEMPORAL, 0.0, 0.0, 0.0, eye));
    assert!(red(&off, 48, 48) > 200);
}

/// The upright cube moving under a motion blur, then the view panned,
/// drawn on a device; under TAA, past white.
struct Streaked {
    taa: bool,
}

impl devices::Draw for Streaked {
    fn draw<B: devices::Device>(&self, gpu: &mut B) -> Vec<u8> {
        use viso_gpu::{TextureDesc, TextureFormat};
        viso_render::scene3d::link_for(gpu);
        let mut r = Renderer::new(gpu, TextureFormat::Bgra8Unorm);
        r.set_surface_size([W as f32, H as f32], 1.0);
        let rect = Rect {
            x: 0.0,
            y: 0.0,
            w: W as f32,
            h: H as f32,
        };
        let target = gpu.create_texture(&TextureDesc {
            width: W,
            height: H,
            format: TextureFormat::Bgra8Unorm,
            render_target: true,
            label: "streaked",
        });
        let post = Post {
            taa: self.taa,
            ..STREAKING
        };
        let fills = [
            (-0.6, 0.0, 0.0, 0.0),
            (-0.2, 0.4, 0.5, 0.0),
            (0.2, 0.4, 0.0, 0.0),
            (0.2, 0.0, 0.0, 0.3),
        ];
        for (revision, (x, motion, lag, eye)) in fills.into_iter().enumerate() {
            let mut frame = upright(post, x, motion, lag, vec3(eye, 0.0, 5.0));
            r.swap_scene(SLOT, &mut frame);
            r.upload(
                gpu,
                &[Primitive::Scene(SceneDraw {
                    rect,
                    slot: SLOT,
                    revision: revision as u64 + 1,
                    mask: None,
                })],
            );
            r.render_to_texture(gpu, target, [0.0, 0.0, 0.0, 1.0], [W as f32, H as f32]);
        }
        gpu.read(target)
    }
}

#[test]
fn the_motion_blur_draws_alike_on_every_device_here() {
    use devices::Draw as _;
    for taa in [false, true] {
        let streaked = Streaked { taa };
        let cpu = streaked.draw(&mut CpuRaster::new());
        for (device, px) in devices::on_devices(&streaked) {
            let off = devices::differing(&cpu, &px, 4);
            assert!(
                off * 100 < (W * H) as usize,
                "{off} pixels differ between the CPU raster and {device}, TAA {taa}"
            );
        }
    }
}

/// The cube's places an accumulation's samples draw it at: a still, or
/// moving across for a motion-blurred export.
fn sampled(k: &mut Kit, n: u32, x: f32) -> Vec<u8> {
    let post = Post {
        accumulate: Some(n),
        ..Post::NONE
    };
    k.draw(upright(post, x, 0.0, 0.0, vec3(0.0, 0.0, 5.0)))
}

/// The linear light an sRGB byte holds.
fn linear(v: u8) -> f32 {
    let c = f32::from(v) / 255.0;
    if c <= 0.04045 {
        c / 12.92
    } else {
        ((c + 0.055) / 1.055).powf(2.4)
    }
}

#[test]
fn an_accumulation_is_the_mean_of_its_samples() {
    let places = [-0.3, -0.1, 0.1, 0.3];
    let mut k = Kit::new();
    let mut mean = Vec::new();
    for (n, &x) in places.iter().enumerate() {
        mean = sampled(&mut k, n as u32, x);
    }
    // Each sample on its own: a first sample keeps nothing before it.
    let alone: Vec<Vec<u8>> = places
        .iter()
        .enumerate()
        .map(|(n, &x)| sampled(&mut Kit::new(), n as u32, x))
        .collect();
    // The mean is of the light, before the curve: an unlit white is far
    // past white, so a quarter of it is still near white.
    let mut worst = 0.0f32;
    for i in (2..mean.len()).step_by(4) {
        let light = |v: u8| untonemap([linear(v); 3])[0];
        let sum = alone.iter().map(|px| light(px[i])).sum::<f32>();
        let want = tonemap([sum / places.len() as f32; 3])[0];
        worst = worst.max((linear(mean[i]) - want).abs());
    }
    assert!(worst < 0.02, "the mean off by {worst} of white");
    // A first sample again starts anew.
    let fresh = sampled(&mut k, 0, places[3]);
    assert_eq!(fresh, sampled(&mut Kit::new(), 0, places[3]));
}

#[test]
fn a_still_accumulates_into_a_smooth_edge_that_settles() {
    // A gray cube, its light in reach of the curve, so a pixel it partly
    // covers shows between.
    let gray = |post: Post| {
        let mut f = frame(post);
        f.clear_instances();
        let turn = Quat::from_axis_angle(vec3(0.0, 0.0, 1.0), 0.5);
        let color = LinearStraight::new(0.5, 0.5, 0.5, 1.0);
        f.push_with(
            Shape::Cube,
            MaterialId::UNLIT,
            instance(Vec3::ZERO, turn, Vec3::splat(1.6), color),
        );
        f
    };
    let mut k = Kit::new();
    let still = |n| {
        gray(Post {
            accumulate: Some(n),
            ..Post::NONE
        })
    };
    let sharp = Kit::new().draw(gray(Post::NONE));
    let mut at16 = Vec::new();
    for n in 0..32 {
        let px = k.draw(still(n));
        if n == 15 {
            at16 = px;
        } else if n == 31 {
            let inside = red(&sharp, 48, 48);
            assert!(
                between_gray(&px, inside) > between_gray(&sharp, inside) + 20,
                "{} edge pixels in between, {} without",
                between_gray(&px, inside),
                between_gray(&sharp, inside)
            );
            // Later samples move it ever less.
            let moved = px
                .chunks(4)
                .zip(at16.chunks(4))
                .filter(|(a, b)| a[2].abs_diff(b[2]) > 24)
                .count();
            assert!(moved < 8, "{moved} pixels moved from sample 16 to 32");
            for (x, y) in [(48, 48), (2, 2)] {
                assert!(red(&px, x, y).abs_diff(red(&sharp, x, y)) <= 2);
            }
        }
    }
}

/// The upright cube's four samples moving across, drawn on a device.
struct Accumulated;

impl devices::Draw for Accumulated {
    fn draw<B: devices::Device>(&self, gpu: &mut B) -> Vec<u8> {
        use viso_gpu::{TextureDesc, TextureFormat};
        viso_render::scene3d::link_for(gpu);
        let mut r = Renderer::new(gpu, TextureFormat::Bgra8Unorm);
        r.set_surface_size([W as f32, H as f32], 1.0);
        let rect = Rect {
            x: 0.0,
            y: 0.0,
            w: W as f32,
            h: H as f32,
        };
        let target = gpu.create_texture(&TextureDesc {
            width: W,
            height: H,
            format: TextureFormat::Bgra8Unorm,
            render_target: true,
            label: "accumulated",
        });
        for (n, x) in [-0.3, -0.1, 0.1, 0.3].into_iter().enumerate() {
            let post = Post {
                accumulate: Some(n as u32),
                ..Post::GLOW
            };
            let mut frame = upright(post, x, 0.0, 0.0, vec3(0.0, 0.0, 5.0));
            r.swap_scene(SLOT, &mut frame);
            r.upload(
                gpu,
                &[Primitive::Scene(SceneDraw {
                    rect,
                    slot: SLOT,
                    revision: n as u64 + 1,
                    mask: None,
                })],
            );
            r.render_to_texture(gpu, target, [0.0, 0.0, 0.0, 1.0], [W as f32, H as f32]);
        }
        gpu.read(target)
    }
}

#[test]
fn an_accumulation_draws_alike_on_every_device_here() {
    use devices::Draw as _;
    let cpu = Accumulated.draw(&mut CpuRaster::new());
    for (device, px) in devices::on_devices(&Accumulated) {
        let off = devices::differing(&cpu, &px, 4);
        assert!(
            off * 100 < (W * H) as usize,
            "{off} pixels differ between the CPU raster and {device}"
        );
    }
}

/// Two white cubes side by side, the left highlighted; with `cover`, a
/// gray one nearer in front of the left's lower half.
fn highlighted(post: Post, highlight: bool, cover: bool) -> SceneFrame {
    let mut f = SceneFrame::new();
    f.camera = Camera {
        eye: vec3(0.0, 0.0, 6.0),
        target: Vec3::ZERO,
        ..Camera::default()
    };
    f.background = LinearStraight::new(0.0, 0.0, 0.0, 1.0);
    f.post = post;
    let white = LinearStraight::new(1.0, 1.0, 1.0, 1.0);
    let left = instance(
        vec3(-1.1, 0.0, 0.0),
        Quat::IDENTITY,
        Vec3::splat(0.5),
        white,
    );
    let right = instance(vec3(1.1, 0.0, 0.0), Quat::IDENTITY, Vec3::splat(0.5), white);
    f.push_with(Shape::Cube, MaterialId::UNLIT, left);
    f.push_with(Shape::Cube, MaterialId::UNLIT, right);
    if cover {
        let gray = LinearStraight::new(0.3, 0.3, 0.3, 1.0);
        let wall = instance(
            vec3(-1.1, -0.6, 2.0),
            Quat::IDENTITY,
            vec3(1.0, 0.45, 0.1),
            gray,
        );
        f.push_with(Shape::Cube, MaterialId::UNLIT, wall);
    }
    if highlight {
        f.highlight(Shape::Cube, MaterialId::UNLIT, left);
    }
    f
}

const SELECTING: Post = Post {
    highlight: viso_render::scene3d::Highlight::SELECTED,
    ..Post::NONE
};

/// The BGRA pixel at `(x, y)` is the highlight's orange, and how strongly:
/// its red over its blue.
fn orange(px: &[u8], x: u32, y: u32) -> i32 {
    let i = ((y * W + x) * 4) as usize;
    i32::from(px[i + 2]) - i32::from(px[i])
}

#[test]
fn a_highlight_rings_what_is_highlighted_alone() {
    let mut k = Kit::new();
    let lit = k.draw(highlighted(SELECTING, true, false));
    let plain = Kit::new().draw(highlighted(Post::NONE, false, false));
    // Each cube's left edge along the middle row.
    let edges: Vec<u32> = (1..W)
        .filter(|&x| red(&plain, x - 1, 48) < 128 && red(&plain, x, 48) >= 128)
        .collect();
    assert_eq!(edges.len(), 2, "two cubes");
    let ring = |px: &[u8], edge: u32| {
        (edge.saturating_sub(4)..edge)
            .map(|x| orange(px, x, 48))
            .max()
            .unwrap()
    };
    assert!(
        ring(&lit, edges[0]) > 150,
        "the left ringed: {}",
        ring(&lit, edges[0])
    );
    assert!(
        ring(&lit, edges[1]) < 20,
        "the right not: {}",
        ring(&lit, edges[1])
    );
    // Inside it and far from it as without.
    for (x, y) in [(edges[0] + 4, 48), (2, 2), (93, 93)] {
        assert!(red(&lit, x, y).abs_diff(red(&plain, x, y)) <= 2, "{x} {y}");
    }
    // Let go, the ring goes.
    let after = k.draw(highlighted(SELECTING, false, false));
    let worst = after
        .iter()
        .zip(&plain)
        .map(|(a, b)| a.abs_diff(*b))
        .max()
        .unwrap();
    assert!(worst <= 2, "{worst} off without the highlight");
}

#[test]
fn a_highlight_shows_faintly_through_what_covers_it() {
    let lit = Kit::new().draw(highlighted(SELECTING, true, true));
    let plain = Kit::new().draw(highlighted(Post::NONE, false, true));
    // The left cube's left edge, above the cover and behind it.
    let edge =
        |y: u32| (1..W / 2).find(|&x| red(&plain, x, y) >= 128 && red(&plain, x - 1, y) < 128);
    let shown = edge(42).expect("the left cube above the cover");
    let ring = |y: u32, from: u32| {
        (from.saturating_sub(4)..from)
            .map(|x| orange(&lit, x, y))
            .max()
            .unwrap()
    };
    let full = ring(42, shown);
    // Behind the cover, the gray in front of it; its edge where the
    // cube's is above.
    let hidden = ring(57, shown);
    assert!(full > 150, "a full line where seen: {full}");
    assert!(
        hidden > 15 && hidden < full / 2,
        "a faint one where covered: {hidden} against {full}"
    );
}

/// The highlighted cubes, one partly covered, drawn on a device.
struct Highlighted;

impl devices::Draw for Highlighted {
    fn draw<B: devices::Device>(&self, gpu: &mut B) -> Vec<u8> {
        use viso_gpu::{TextureDesc, TextureFormat};
        viso_render::scene3d::link_for(gpu);
        let mut r = Renderer::new(gpu, TextureFormat::Bgra8Unorm);
        r.set_surface_size([W as f32, H as f32], 1.0);
        let rect = Rect {
            x: 0.0,
            y: 0.0,
            w: W as f32,
            h: H as f32,
        };
        let target = gpu.create_texture(&TextureDesc {
            width: W,
            height: H,
            format: TextureFormat::Bgra8Unorm,
            render_target: true,
            label: "highlighted",
        });
        let post = Post {
            outline: Outline::INK,
            ..SELECTING
        };
        let mut frame = highlighted(post, true, true);
        r.swap_scene(SLOT, &mut frame);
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
        gpu.read(target)
    }
}

#[test]
fn a_highlight_draws_alike_on_every_device_here() {
    use devices::Draw as _;
    let cpu = Highlighted.draw(&mut CpuRaster::new());
    for (device, px) in devices::on_devices(&Highlighted) {
        let off = devices::differing(&cpu, &px, 4);
        assert!(
            off * 100 < (W * H) as usize,
            "{off} pixels differ between the CPU raster and {device}"
        );
    }
}

/// Every language a test program carries code in, so each device draws it.
const LANGS: [viso_gpu::ShaderLang; 6] = [
    viso_gpu::ShaderLang::None,
    viso_gpu::ShaderLang::Msl,
    viso_gpu::ShaderLang::Wgsl,
    viso_gpu::ShaderLang::Hlsl,
    viso_gpu::ShaderLang::SpirV,
    viso_gpu::ShaderLang::Glsl,
];

/// A pass multiplying the picture by `k`, as a `.vs` shader that samples
/// its `picture` at `uv` and returns it times `k` compiles to.
fn scaling(k: [f32; 4]) -> std::sync::Arc<viso_render::BrushProgram> {
    scaling_through("picture", k)
}

/// [`scaling`], its texture named `texture`.
fn scaling_through(texture: &str, k: [f32; 4]) -> std::sync::Arc<viso_render::BrushProgram> {
    use viso_shader::program::brush::{declare_builtins, finish_builtins};
    use viso_shader::program::{
        BinaryOp, Binding, Block, BrushLayout, Expr, ExprKind, Function, Intrinsic, Program, Span,
        Stage, Stmt, Texel, Ty, code,
    };
    let e = Expr::new;
    let binding = |name: &str, ty| Binding {
        name: name.into(),
        ty,
        span: Span::default(),
    };
    let mut program = Program {
        name: "Scale".into(),
        ..Program::default()
    };
    declare_builtins(&mut program, true, Span::default());
    program
        .textures
        .push(binding(texture, Ty::Texture(Texel::Vec4F32)));
    program.samplers.push(binding("pixels", Ty::Sampler));
    let texel = e(
        Ty::VEC4,
        ExprKind::Intrinsic(
            Intrinsic::Sample,
            vec![
                e(Ty::Texture(Texel::Vec4F32), ExprKind::Texture(0)),
                e(Ty::Sampler, ExprKind::Sampler(0)),
                e(Ty::VEC2, ExprKind::Varying(0)),
            ],
        ),
    );
    let by = e(
        Ty::VEC4,
        ExprKind::Construct(k.iter().map(|v| e(Ty::F32, ExprKind::F32(*v))).collect()),
    );
    let scaled = e(
        Ty::VEC4,
        ExprKind::Binary(BinaryOp::Mul, Box::new(texel), Box::new(by)),
    );
    program.fragment = Some(Function {
        name: "fragment".into(),
        stage: Some(Stage::Fragment),
        params: 0,
        builtins: Vec::new(),
        ret: Ty::VEC4,
        locals: Vec::new(),
        body: Block(vec![Stmt::Return(Some(scaled))]),
        span: Span::default(),
    });
    finish_builtins(&mut program, true, Span::default());
    program.validate().expect("a valid program");
    let interface = program.interface();
    let layout = BrushLayout::new(&program, &interface).expect("a brush");
    let code = LANGS
        .into_iter()
        .map(|lang| code(&program, &interface, lang).expect("its code"))
        .collect();
    std::sync::Arc::new(viso_render::BrushProgram {
        name: "Scale".into(),
        layout,
        code,
    })
}

/// The gray cube, through `passes`.
fn passed(
    post: Post,
    passes: &[(&std::sync::Arc<viso_render::BrushProgram>, PassStage)],
) -> SceneFrame {
    let mut f = frame(post);
    f.clear_instances();
    let turn = Quat::from_axis_angle(vec3(0.0, 0.0, 1.0), 0.5);
    let color = LinearStraight::new(0.5, 0.5, 0.5, 1.0);
    f.push_with(
        Shape::Cube,
        MaterialId::UNLIT,
        instance(Vec3::ZERO, turn, Vec3::splat(1.6), color),
    );
    f.passes = passes
        .iter()
        .map(|(program, stage)| ScenePass::new((*program).clone(), &[], *stage).expect("a pass"))
        .collect();
    f
}

/// The BGRA bytes at `(x, y)`.
fn bgra(px: &[u8], x: u32, y: u32) -> [u8; 4] {
    let i = ((y * W + x) * 4) as usize;
    [px[i], px[i + 1], px[i + 2], px[i + 3]]
}

#[test]
fn a_light_pass_takes_the_picture_before_the_curve() {
    let quarter = scaling([0.25, 0.25, 0.25, 1.0]);
    let half = scaling([0.5, 0.5, 0.5, 1.0]);
    let plain = Kit::new().draw(passed(Post::NONE, &[]));
    let mut k = Kit::new();
    let dim = k.draw(passed(Post::NONE, &[(&quarter, PassStage::Light)]));
    assert!(k.r.take_scene_stats().post_passes > 0);
    let (lit, dimmed) = (bgra(&plain, 48, 48)[2], bgra(&dim, 48, 48)[2]);
    assert!(
        dimmed + 40 < lit,
        "a quarter of the light: {dimmed} against {lit}"
    );
    // The background black either way, the cube's hue kept.
    assert_eq!(bgra(&dim, 2, 2), bgra(&plain, 2, 2));
    let c = bgra(&dim, 48, 48);
    assert!(c[0] == c[1] && c[1] == c[2], "{c:?}");
    // Two halves run in turn, as a quarter.
    let twice = Kit::new().draw(passed(
        Post::NONE,
        &[(&half, PassStage::Light), (&half, PassStage::Light)],
    ));
    let worst = twice
        .iter()
        .zip(&dim)
        .map(|(a, b)| a.abs_diff(*b))
        .max()
        .unwrap();
    assert!(worst <= 2, "two halves {worst} off a quarter");
    // Taken away, the chain goes with it.
    let back = k.draw(passed(Post::NONE, &[]));
    assert_eq!(back, plain);
    assert_eq!(k.r.take_scene_stats().post_passes, 0);
}

#[test]
fn a_pass_the_device_cannot_draw_is_left_out() {
    let half = scaling([0.5, 0.5, 0.5, 1.0]);
    // The same pass with no code for the CPU raster.
    let elsewhere = std::sync::Arc::new(viso_render::BrushProgram {
        name: half.name.clone(),
        layout: half.layout.clone(),
        code: half
            .code
            .iter()
            .filter(|c| c.lang() != viso_gpu::ShaderLang::None)
            .cloned()
            .collect(),
    });
    let mut k = Kit::new();
    let dim = k.draw(passed(Post::NONE, &[(&half, PassStage::Light)]));
    for (post, stage) in [
        (Post::NONE, PassStage::Light),
        (Post::GLOW, PassStage::Display),
    ] {
        let plain = Kit::new().draw(passed(post, &[]));
        let out = k.draw(passed(post, &[(&elsewhere, stage)]));
        assert_eq!(out, plain, "{stage:?}");
    }
    // Beside one it can, that one still runs.
    let out = k.draw(passed(
        Post::NONE,
        &[
            (&elsewhere, PassStage::Light),
            (&half, PassStage::Light),
            (&elsewhere, PassStage::Display),
        ],
    ));
    assert_eq!(out, dim);
}

#[test]
fn a_program_reading_no_picture_is_no_pass() {
    let other = scaling_through("image", [1.0; 4]);
    assert_eq!(
        ScenePass::new(other, &[], PassStage::Light).err(),
        Some(viso_render::scene3d::PassError::NoPicture)
    );
}

#[test]
fn a_display_pass_takes_the_picture_as_shown_last() {
    let no_red = scaling([0.0, 1.0, 1.0, 1.0]);
    let plain = Kit::new().draw(passed(Post::GLOW, &[]));
    let cyan = Kit::new().draw(passed(Post::GLOW, &[(&no_red, PassStage::Display)]));
    for (x, y) in [(48, 48), (20, 20)] {
        let (a, b) = (bgra(&plain, x, y), bgra(&cyan, x, y));
        assert_eq!(b[2], 0, "no red at {x} {y}: {b:?}");
        assert!(
            a[1].abs_diff(b[1]) <= 1 && a[0].abs_diff(b[0]) <= 1,
            "{a:?} {b:?}"
        );
    }
    // Behind a light pass and through the glow and the resolve as well.
    let both = Kit::new().draw(passed(
        Post::TEMPORAL,
        &[
            (&no_red, PassStage::Display),
            (&scaling([1.0; 4]), PassStage::Light),
        ],
    ));
    assert_eq!(bgra(&both, 48, 48)[2], 0);
    assert!(bgra(&both, 48, 48)[1] > 60);
}

/// The gray cube through a light pass and a display pass, under TAA and
/// the glow, drawn on a device.
struct Passed;

impl devices::Draw for Passed {
    fn draw<B: devices::Device>(&self, gpu: &mut B) -> Vec<u8> {
        use viso_gpu::{TextureDesc, TextureFormat};
        viso_render::scene3d::link_for(gpu);
        let mut r = Renderer::new(gpu, TextureFormat::Bgra8Unorm);
        r.set_surface_size([W as f32, H as f32], 1.0);
        let rect = Rect {
            x: 0.0,
            y: 0.0,
            w: W as f32,
            h: H as f32,
        };
        let target = gpu.create_texture(&TextureDesc {
            width: W,
            height: H,
            format: TextureFormat::Bgra8Unorm,
            render_target: true,
            label: "passed",
        });
        let (dim, no_red) = (scaling([0.5, 0.5, 0.5, 1.0]), scaling([0.0, 1.0, 1.0, 1.0]));
        for revision in 1..=3 {
            let mut frame = passed(
                Post::TEMPORAL,
                &[(&dim, PassStage::Light), (&no_red, PassStage::Display)],
            );
            r.swap_scene(SLOT, &mut frame);
            r.upload(
                gpu,
                &[Primitive::Scene(SceneDraw {
                    rect,
                    slot: SLOT,
                    revision,
                    mask: None,
                })],
            );
            r.render_to_texture(gpu, target, [0.0, 0.0, 0.0, 1.0], [W as f32, H as f32]);
        }
        gpu.read(target)
    }
}

#[test]
fn passes_draw_alike_on_every_device_here() {
    use devices::Draw as _;
    let cpu = Passed.draw(&mut CpuRaster::new());
    for (device, px) in devices::on_devices(&Passed) {
        let off = devices::differing(&cpu, &px, 4);
        assert!(
            off * 100 < (W * H) as usize,
            "{off} pixels differ between the CPU raster and {device}"
        );
    }
}

/// A gray cube on a lighter gray, graded through `lut` by `amount`.
fn looked(k: &mut Kit, lut: Option<&Arc<ColorLut>>, amount: f32) -> Vec<u8> {
    let post = graded(Grade {
        lut_amount: amount,
        ..Grade::NONE
    });
    let mut f = lit_frame(k, post, [0.2; 3], 1.0);
    f.lut = lut.cloned();
    k.draw(f)
}

#[test]
fn a_look_maps_each_color_through_its_table() {
    let mut k = Kit::new();
    let plain = looked(&mut k, None, 1.0);
    let same = looked(&mut k, Some(&Arc::new(ColorLut::identity(17))), 1.0);
    let worst = same
        .iter()
        .zip(&plain)
        .map(|(a, b)| a.abs_diff(*b))
        .max()
        .unwrap();
    assert!(worst <= 2, "an identity moves a color {worst}");
    // A table that inverts the display color, and swaps red and blue.
    let invert = ColorLut::from_fn(33, |c| [1.0 - c[2], 1.0 - c[1], 1.0 - c[0]]);
    let inverted = Arc::new(invert);
    let out = looked(&mut k, Some(&inverted), 1.0);
    for (x, y) in [(48, 48), (2, 2)] {
        let [r, g, b] = at(&plain, x, y);
        let [r2, g2, b2] = at(&out, x, y);
        for (a, b) in [(r2, b), (g2, g), (b2, r)] {
            assert!(
                a.abs_diff(255 - b) <= 3,
                "{x} {y}: {:?} of {:?}",
                at(&out, x, y),
                at(&plain, x, y)
            );
        }
    }
    // Half of it: half way between, in linear light.
    let half = looked(&mut k, Some(&inverted), 0.5);
    let lin = |v: u8| {
        let v = f32::from(v) / 255.0;
        if v <= 0.04045 {
            v / 12.92
        } else {
            ((v + 0.055) / 1.055).powf(2.4)
        }
    };
    let (p, o, h) = (
        at(&plain, 48, 48)[1],
        at(&out, 48, 48)[1],
        at(&half, 48, 48)[1],
    );
    assert!(
        ((lin(p) + lin(o)) * 0.5 - lin(h)).abs() < 0.01,
        "{h} between {p} and {o}"
    );
    // Taken away, the frame looks through nothing.
    let gone = looked(&mut k, None, 1.0);
    assert!(
        at(&gone, 48, 48)
            .iter()
            .zip(at(&plain, 48, 48))
            .all(|(a, b)| a.abs_diff(b) <= 2)
    );
    // Long unnamed, the table is let go; named again, it is uploaded anew.
    for _ in 0..121 {
        looked(&mut k, None, 1.0);
    }
    assert_eq!(looked(&mut k, Some(&inverted), 1.0), out);
}

#[test]
fn a_look_draws_alike_on_every_device_here() {
    struct Looked;
    impl devices::Draw for Looked {
        fn draw<B: devices::Device>(&self, gpu: &mut B) -> Vec<u8> {
            use viso_gpu::{TextureDesc, TextureFormat};
            viso_render::scene3d::link_for(gpu);
            let mut r = Renderer::new(gpu, TextureFormat::Bgra8Unorm);
            r.set_surface_size([W as f32, H as f32], 1.0);
            // A teal-orange look, warm highlights and cool shadows.
            let lut = Arc::new(ColorLut::from_fn(17, |c| {
                let l = c[0] * 0.3 + c[1] * 0.6 + c[2] * 0.1;
                [
                    l + (c[0] - l) * 1.3 + 0.1 * l,
                    c[1],
                    c[2] * 0.8 + 0.2 * (1.0 - l),
                ]
            }));
            let mut frame = near_and_far(graded(Grade::NONE));
            frame.lut = Some(lut);
            frame.background = LinearStraight::new(0.3, 0.4, 0.5, 1.0);
            r.swap_scene(SLOT, &mut frame);
            let rect = Rect {
                x: 0.0,
                y: 0.0,
                w: W as f32,
                h: H as f32,
            };
            r.upload(
                gpu,
                &[Primitive::Scene(SceneDraw {
                    rect,
                    slot: SLOT,
                    revision: 1,
                    mask: None,
                })],
            );
            let target = gpu.create_texture(&TextureDesc {
                width: W,
                height: H,
                format: TextureFormat::Bgra8Unorm,
                render_target: true,
                label: "looked",
            });
            r.render_to_texture(gpu, target, [0.0, 0.0, 0.0, 1.0], [W as f32, H as f32]);
            gpu.read(target)
        }
    }
    use devices::Draw as _;
    let cpu = Looked.draw(&mut CpuRaster::new());
    for (device, px) in devices::on_devices(&Looked) {
        let off = devices::differing(&cpu, &px, 4);
        assert!(
            off * 100 < (W * H) as usize,
            "{off} pixels differ between the CPU raster and {device}"
        );
    }
}

/// A pass keeping `keep` of what it drew last and the rest of the picture:
/// a `.vs` shader reading `texture picture` and `texture history`.
fn echo(keep: f32) -> std::sync::Arc<viso_render::BrushProgram> {
    use viso_shader::program::brush::{declare_builtins, finish_builtins};
    use viso_shader::program::{
        BinaryOp, Binding, Block, BrushLayout, Expr, ExprKind, Function, Intrinsic, Program, Span,
        Stage, Stmt, Texel, Ty, code,
    };
    let e = Expr::new;
    let binding = |name: &str, ty| Binding {
        name: name.into(),
        ty,
        span: Span::default(),
    };
    let mut program = Program {
        name: "Echo".into(),
        ..Program::default()
    };
    declare_builtins(&mut program, true, Span::default());
    for name in ["picture", "history"] {
        program
            .textures
            .push(binding(name, Ty::Texture(Texel::Vec4F32)));
    }
    program.samplers.push(binding("pixels", Ty::Sampler));
    let sample = |t: u32| {
        e(
            Ty::VEC4,
            ExprKind::Intrinsic(
                Intrinsic::Sample,
                vec![
                    e(Ty::Texture(Texel::Vec4F32), ExprKind::Texture(t)),
                    e(Ty::Sampler, ExprKind::Sampler(0)),
                    e(Ty::VEC2, ExprKind::Varying(0)),
                ],
            ),
        )
    };
    let times = |x: Expr, k: f32| {
        e(
            Ty::VEC4,
            ExprKind::Binary(
                BinaryOp::Mul,
                Box::new(x),
                Box::new(e(
                    Ty::VEC4,
                    ExprKind::Construct(vec![e(Ty::F32, ExprKind::F32(k)); 4]),
                )),
            ),
        )
    };
    let mixed = e(
        Ty::VEC4,
        ExprKind::Binary(
            BinaryOp::Add,
            Box::new(times(sample(0), 1.0 - keep)),
            Box::new(times(sample(1), keep)),
        ),
    );
    program.fragment = Some(Function {
        name: "fragment".into(),
        stage: Some(Stage::Fragment),
        params: 0,
        builtins: Vec::new(),
        ret: Ty::VEC4,
        locals: Vec::new(),
        body: Block(vec![Stmt::Return(Some(mixed))]),
        span: Span::default(),
    });
    finish_builtins(&mut program, true, Span::default());
    program.validate().expect("a valid program");
    let interface = program.interface();
    let layout = BrushLayout::new(&program, &interface).expect("a brush");
    let code = LANGS
        .into_iter()
        .map(|lang| code(&program, &interface, lang).expect("its code"))
        .collect();
    std::sync::Arc::new(viso_render::BrushProgram {
        name: "Echo".into(),
        layout,
        code,
    })
}

/// A pass reading its own history takes what it drew the last time: half
/// of it and half of the picture comes to the picture fill by fill (a
/// half, three quarters, seven eighths of its light), from nothing at
/// first and again past a change of size; in the light stage and the
/// display stage, the last pass drawing into the targets.
#[test]
fn a_pass_reading_its_own_history_takes_what_it_drew_last() {
    let half = echo(0.5);
    let plain = Kit::new().draw(passed(Post::NONE, &[]));
    for stage in [PassStage::Display, PassStage::Light] {
        // What a share of the picture comes to, drawn over no history.
        let share = |keep: f32| {
            let px = Kit::new().draw(passed(Post::NONE, &[(&echo(keep), stage)]));
            bgra(&px, 48, 48)[2]
        };
        let want = [share(0.5), share(0.25), share(0.125)];
        let mut k = Kit::new();
        let got: Vec<u8> = (0..3)
            .map(|_| {
                let px = k.draw(passed(Post::NONE, &[(&half, stage)]));
                assert_eq!(bgra(&px, 2, 2), bgra(&plain, 2, 2), "the black stays");
                bgra(&px, 48, 48)[2]
            })
            .collect();
        assert!(want.windows(2).all(|w| w[0] < w[1]), "{stage:?}: {want:?}");
        for (g, w) in got.iter().zip(want) {
            assert!(g.abs_diff(w) <= 2, "{stage:?}: {got:?} for {want:?}");
        }
        // Past a new size, from nothing again.
        let smaller = Rect {
            x: 0.0,
            y: 0.0,
            w: W as f32 - 8.0,
            h: H as f32 - 8.0,
        };
        let px = k.draw_in(passed(Post::NONE, &[(&half, stage)]), smaller);
        let again = bgra(&px, 44, 44)[2];
        assert!(again.abs_diff(want[0]) <= 2, "{stage:?} anew: {again}");
    }
    // Under TAA and between other passes, it keeps coming.
    let mut k = Kit::new();
    let dim = scaling([1.0; 4]);
    let shares: Vec<u8> = (0..4)
        .map(|_| {
            let px = k.draw(passed(
                Post::TEMPORAL,
                &[
                    (&dim, PassStage::Light),
                    (&half, PassStage::Light),
                    (&dim, PassStage::Display),
                ],
            ));
            bgra(&px, 48, 48)[2]
        })
        .collect();
    assert!(shares.windows(2).all(|w| w[1] > w[0]), "{shares:?}");
}

/// The gray cube through a pass reading its own history, over four fills,
/// drawn on a device.
struct Echoed;

impl devices::Draw for Echoed {
    fn draw<B: devices::Device>(&self, gpu: &mut B) -> Vec<u8> {
        use viso_gpu::{TextureDesc, TextureFormat};
        viso_render::scene3d::link_for(gpu);
        let mut r = Renderer::new(gpu, TextureFormat::Bgra8Unorm);
        r.set_surface_size([W as f32, H as f32], 1.0);
        let rect = Rect {
            x: 0.0,
            y: 0.0,
            w: W as f32,
            h: H as f32,
        };
        let target = gpu.create_texture(&TextureDesc {
            width: W,
            height: H,
            format: TextureFormat::Bgra8Unorm,
            render_target: true,
            label: "echoed",
        });
        let half = echo(0.5);
        for revision in 1..=4 {
            let mut frame = passed(Post::NONE, &[(&half, PassStage::Display)]);
            r.swap_scene(SLOT, &mut frame);
            r.upload(
                gpu,
                &[Primitive::Scene(SceneDraw {
                    rect,
                    slot: SLOT,
                    revision,
                    mask: None,
                })],
            );
            r.render_to_texture(gpu, target, [0.0, 0.0, 0.0, 1.0], [W as f32, H as f32]);
        }
        gpu.read(target)
    }
}

#[test]
fn a_pass_reading_its_own_history_draws_alike_on_every_device_here() {
    use devices::Draw as _;
    let cpu = Echoed.draw(&mut CpuRaster::new());
    for (device, px) in devices::on_devices(&Echoed) {
        let off = devices::differing(&cpu, &px, 4);
        assert!(
            off * 100 < (W * H) as usize,
            "{off} pixels differ between the CPU raster and {device}"
        );
    }
}

/// What a pass reading its own history costs over one that does not, at
/// 1920 × 1080 on Metal: one more full-size draw a fill, the copy on into
/// the chain. Run by hand, in release.
#[cfg(target_os = "macos")]
#[test]
#[ignore]
fn what_a_pass_reading_its_own_history_costs() {
    use viso_gpu::{MetalBackend, TextureDesc, TextureFormat};
    const FRAMES: u64 = 200;
    let (w, h) = (1920.0, 1080.0);
    let Some(mut gpu) = MetalBackend::try_new() else {
        return;
    };
    let rect = Rect {
        x: 0.0,
        y: 0.0,
        w,
        h,
    };
    let target = gpu.create_texture(&TextureDesc {
        width: w as u32,
        height: h as u32,
        format: TextureFormat::Bgra8Unorm,
        render_target: true,
        label: "cost",
    });
    let (dim, half) = (scaling([0.5; 4]), echo(0.5));
    let mut best = [f64::MAX; 3];
    for _ in 0..5 {
        for (k, passes) in [
            Vec::new(),
            vec![(&dim, PassStage::Display)],
            vec![(&half, PassStage::Display)],
        ]
        .iter()
        .enumerate()
        {
            viso_render::scene3d::link_for(&gpu);
            let mut r = Renderer::new(&mut gpu, TextureFormat::Bgra8Unorm);
            r.set_surface_size([w, h], 1.0);
            let run = |r: &mut Renderer, gpu: &mut MetalBackend, revision: u64| {
                let mut frame = passed(Post::TEMPORAL, passes);
                r.swap_scene(SLOT, &mut frame);
                r.upload(
                    gpu,
                    &[Primitive::Scene(SceneDraw {
                        rect,
                        slot: SLOT,
                        revision,
                        mask: None,
                    })],
                );
                r.render_to_texture(gpu, target, [0.0, 0.0, 0.0, 1.0], [w, h]);
            };
            for f in 1..=10 {
                run(&mut r, &mut gpu, f);
            }
            let _ = gpu.read_texture(target);
            let t = std::time::Instant::now();
            for f in 11..11 + FRAMES {
                run(&mut r, &mut gpu, f);
            }
            let _ = gpu.read_texture(target);
            best[k] = best[k].min(t.elapsed().as_secs_f64() * 1e3 / FRAMES as f64);
        }
    }
    println!(
        "temporal: {:.3} ms, + a pass {:.3} ms, + a pass reading its history {:.3} ms",
        best[0], best[1], best[2]
    );
}
