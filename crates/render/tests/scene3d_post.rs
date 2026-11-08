//! The scene's post chain: FXAA smooths a silhouette's stair steps and
//! leaves flat color alone; the bloom spreads light past what is near white;
//! a frame without a chain draws as it did, and lets the chain go.

use viso_gpu::{CpuRaster, GpuBackend, RawWindowHandle, SurfaceId};
use viso_math::{LinearStraight, Quat, Vec3, vec3};
use viso_render::scene3d::{Camera, MaterialId, Post, SceneFrame, Shape, instance};
use viso_render::{Border, Primitive, Quad, Rect, Renderer, Rgba, SceneDraw, SceneSlot};

const W: u32 = 96;
const H: u32 = 96;
const SLOT: SceneSlot = SceneSlot(0);

struct Kit {
    gpu: CpuRaster,
    surface: SurfaceId,
    r: Renderer,
    revision: u64,
}

impl Kit {
    fn new() -> Kit {
        let mut gpu = CpuRaster::new();
        let surface = gpu.create_surface(RawWindowHandle::Headless, W, H);
        let format = gpu.surface_format(surface);
        let mut r = Renderer::new(&mut gpu, format);
        r.set_surface_size([W as f32, H as f32], 1.0);
        Kit {
            gpu,
            surface,
            r,
            revision: 0,
        }
    }

    fn draw(&mut self, mut frame: SceneFrame) -> Vec<u8> {
        self.r.swap_scene(SLOT, &mut frame);
        self.revision += 1;
        let rect = Rect {
            x: 0.0,
            y: 0.0,
            w: W as f32,
            h: H as f32,
        };
        let stream = vec![
            Primitive::Quad(Quad {
                rect,
                color: Rgba::new(0.0, 0.0, 0.0, 1.0),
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
fn a_frame_without_a_chain_draws_as_before_and_lets_it_go() {
    let mut k = Kit::new();
    let before = k.draw(frame(Post::NONE));
    k.draw(frame(Post::GLOW));
    k.r.take_scene_stats();
    let after = k.draw(frame(Post::NONE));
    assert_eq!(k.r.take_scene_stats().post_passes, 0);
    assert_eq!(after, before, "pixel for pixel");
}
