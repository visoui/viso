//! Quads drawn as opaque cores under their edges, in a 2D pass with a depth
//! of its own (`Caps::depth_2d`), draw what the blended quads draw.

#![cfg(target_vendor = "apple")]

use viso_gpu::{GpuBackend, MetalBackend, TextureDesc, TextureFormat};
use viso_render::{Border, Primitive, Quad, QuadBatch, Rect, Renderer, Rgba};

const W: u32 = 192;
const H: u32 = 128;

/// Quads of every kind over each other: opaque and see-through fills, sharp
/// and round corners, borders, sizes from under a pixel to most of the
/// target, one by one and in a batch; `n` of them, so many their cores are
/// rectangles, or few enough that they are octagons.
fn scene(n: u32) -> Vec<Primitive> {
    let mut out = Vec::new();
    let mut batch = Vec::new();
    for i in 0..n {
        let f = i as f32;
        let alpha = match i % 5 {
            0 => 0.5,
            1 => 0.999,
            _ => 1.0,
        };
        let quad = Quad {
            rect: Rect {
                x: (f * 7.3) % 170.0 - 4.0,
                y: (f * 4.1) % 110.0 - 3.0,
                w: 0.6 + (f * 2.7) % 40.0,
                h: 0.8 + (f * 1.9) % 30.0,
            },
            color: Rgba::new(
                (f * 0.37).fract(),
                (f * 0.61).fract(),
                (f * 0.83).fract(),
                alpha,
            ),
            radius: [0.0, 1.0, 3.0, 7.5, 40.0][i as usize % 5],
            border: if i % 7 == 0 {
                Border {
                    width: 1.0 + (i % 3) as f32,
                    color: Rgba::new(1.0, 1.0, 1.0, if i % 2 == 0 { 1.0 } else { 0.4 }),
                }
            } else {
                Border::NONE
            },
        };
        if i % 3 == 0 {
            out.push(Primitive::Quad(quad));
        } else {
            batch.push(quad);
        }
    }
    out.push(Primitive::Quads(QuadBatch::new(batch)));
    out
}

/// Small opaque rounded quads in one batch, packed about three deep: at
/// scale 1 their cores do not pay and the run draws as its edges alone.
fn dense(_: u32) -> Vec<Primitive> {
    let quads = (0..600)
        .map(|i| {
            let f = i as f32;
            Quad {
                rect: Rect {
                    x: (i % 30) as f32 * 6.4 + (f * 0.1).sin() * 3.0,
                    y: (i / 30) as f32 * 6.0 + (f * 0.13).cos() * 3.0,
                    w: 12.0,
                    h: 12.0,
                },
                color: Rgba::new((f * 0.37).fract(), (f * 0.61).fract(), 0.6, 1.0),
                radius: 3.0,
                border: Border::NONE,
            }
        })
        .collect::<Vec<_>>();
    vec![Primitive::Quads(QuadBatch::new(quads))]
}

fn draw(depth: bool, scale: f32, n: u32) -> Vec<u8> {
    draw_scene(depth, scale, n, scene)
}

fn draw_scene(depth: bool, scale: f32, n: u32, scene: fn(u32) -> Vec<Primitive>) -> Vec<u8> {
    let mut gpu = MetalBackend::new();
    gpu.set_depth_2d(depth);
    assert_eq!(gpu.caps().depth_2d, depth, "an Apple GPU has the depth");
    let mut renderer = Renderer::new(&mut gpu, TextureFormat::Bgra8UnormSrgb);
    renderer.set_surface_size([W as f32, H as f32], scale);
    renderer.upload(&mut gpu, &scene(n));
    let target = gpu.create_texture(&TextureDesc {
        width: W,
        height: H,
        format: TextureFormat::Bgra8UnormSrgb,
        render_target: true,
        label: "quad-depth",
    });
    renderer.render_to_texture(
        &mut gpu,
        target,
        [0.05, 0.06, 0.08, 1.0],
        [W as f32 / scale, H as f32 / scale],
    );
    gpu.read_texture(target)
}

/// The worst channel difference between two images and the pixels that
/// differ at all.
fn difference(a: &[u8], b: &[u8]) -> (u8, usize) {
    let worst = a
        .iter()
        .zip(b)
        .map(|(a, b)| a.abs_diff(*b))
        .max()
        .unwrap_or(0);
    let off = a
        .as_chunks::<4>()
        .0
        .iter()
        .zip(b.as_chunks::<4>().0)
        .filter(|(a, b)| a != b)
        .count();
    (worst, off)
}

#[test]
fn dense_small_quads_draw_what_blended_quads_draw_with_cores_or_without() {
    for scale in [1.0, 2.0] {
        let (ordered, blended) = (
            draw_scene(true, scale, 0, dense),
            draw_scene(false, scale, 0, dense),
        );
        let (worst, off) = difference(&ordered, &blended);
        assert!(
            worst <= 1 && off * 1000 <= (W * H) as usize,
            "scale {scale}: worst channel {worst}, {off} pixels differ"
        );
    }
}

#[test]
fn quads_over_their_cores_draw_what_blended_quads_draw() {
    for (scale, n) in [1.0, 2.0, 1.5]
        .into_iter()
        .flat_map(|s| [(s, 240), (s, 40)])
    {
        let (cored, blended) = (draw(true, scale, n), draw(false, scale, n));
        let (worst, off) = difference(&cored, &blended);
        assert!(
            worst <= 1 && off * 1000 <= (W * H) as usize,
            "{n} quads at scale {scale}: worst channel {worst}, {off} pixels differ"
        );
    }
}
