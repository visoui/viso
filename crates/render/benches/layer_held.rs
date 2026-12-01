//! What a frame costs whose offscreen layers held still while something
//! apart from them changed: blurred cards and faded groups beside a tile
//! that changes color every frame. A renderer that keeps a still layer's
//! target composites it without drawing, blurring or filtering it again.
//!
//! `CpuRaster` timing: the work the frame does on the CPU, not device time.
//! Run release (`cargo bench -p viso-render --bench layer_held`).

use std::hint::black_box;

use criterion::{Criterion, criterion_group, criterion_main};
use viso_gpu::{CpuRaster, GpuBackend, RawWindowHandle, SurfaceId, TextureFormat};
use viso_render::{Border, LayerClip, Primitive, Quad, Rect, Renderer, Rgba};

const W: u32 = 800;
const H: u32 = 600;

fn rect(x: f32, y: f32, w: f32, h: f32) -> Rect {
    Rect { x, y, w, h }
}

fn tinted(rect: Rect, color: Rgba) -> Primitive {
    Primitive::Quad(Quad {
        rect,
        color,
        radius: 6.0,
        border: Border::NONE,
    })
}

fn layer(clip: Rect, opacity: f32, blur_sigma: f32) -> Primitive {
    Primitive::Layer(LayerClip {
        clip,
        opacity,
        blur_sigma,
        backdrop_sigma: 0.0,
    })
}

/// Six cards, each a layer of 40 overlapping tiles faded to `opacity` and
/// blurred by `sigma`, beside a tile colored `tick`.
fn scene(opacity: f32, sigma: f32, tick: bool) -> Vec<Primitive> {
    let mut out = vec![tinted(
        rect(0.0, 0.0, W as f32, H as f32),
        Rgba::new(0.2, 0.35, 0.5, 1.0),
    )];
    for card in 0..6 {
        let (x, y) = (
            20.0 + (card % 3) as f32 * 250.0,
            20.0 + (card / 3) as f32 * 280.0,
        );
        out.push(layer(rect(x, y, 230.0, 260.0), opacity, sigma));
        for i in 0..40 {
            let (cx, cy) = (x + (i % 5) as f32 * 40.0, y + (i / 5) as f32 * 30.0);
            let t = i as f32 / 40.0;
            out.push(tinted(
                rect(cx, cy, 60.0, 44.0),
                Rgba::new(0.9 - 0.5 * t, 0.4 + 0.4 * t, 0.3, 1.0),
            ));
        }
        out.push(Primitive::LayerEnd);
    }
    let color = if tick {
        Rgba::new(0.9, 0.2, 0.2, 1.0)
    } else {
        Rgba::new(0.2, 0.9, 0.3, 1.0)
    };
    out.push(tinted(rect(770.0, 570.0, 20.0, 20.0), color));
    out
}

struct Harness {
    gpu: CpuRaster,
    surface: SurfaceId,
    renderer: Renderer,
    scenes: [Vec<Primitive>; 2],
    tick: usize,
}

impl Harness {
    fn new(opacity: f32, sigma: f32) -> Harness {
        let mut gpu = CpuRaster::new();
        let surface = gpu.create_surface(RawWindowHandle::Headless, W, H);
        let format: TextureFormat = gpu.surface_format(surface);
        let mut renderer = Renderer::new(&mut gpu, format);
        renderer.set_surface_size([W as f32, H as f32], 1.0);
        let mut h = Harness {
            gpu,
            surface,
            renderer,
            scenes: [scene(opacity, sigma, false), scene(opacity, sigma, true)],
            tick: 0,
        };
        for _ in 0..4 {
            h.frame();
        }
        h
    }

    fn frame(&mut self) {
        self.tick ^= 1;
        let scene = &self.scenes[self.tick];
        self.renderer.upload(&mut self.gpu, scene);
        self.renderer.submit(
            &mut self.gpu,
            self.surface,
            [0.0, 0.0, 0.0, 1.0],
            [W as f32, H as f32],
        );
    }
}

fn bench(c: &mut Criterion) {
    let mut blurred = Harness::new(1.0, 6.0);
    c.bench_function("held_blurred_cards_frame", |b| {
        b.iter(|| black_box(&mut blurred).frame())
    });
    let mut faded = Harness::new(0.8, 0.0);
    c.bench_function("held_faded_cards_frame", |b| {
        b.iter(|| black_box(&mut faded).frame())
    });
}

criterion_group!(benches, bench);
criterion_main!(benches);
