//! What each corner shape costs to draw: an 800×480 panel of 48 bordered
//! boxes with large corners, every pixel of each box shaded, drawn whole on
//! the CPU raster, which works out a corner as the shaders do.
//!
//! Run release (`cargo bench -p viso-render --bench corner_shapes`).

use std::hint::black_box;

use criterion::{Criterion, criterion_group, criterion_main};
use viso_gpu::{ColorSpace, CpuRaster, GpuBackend, RawWindowHandle, SurfaceId, TextureFormat};
use viso_render::{AnalyticRRect, Border, CornerShape, Corners, Primitive, Rect, Renderer, Rgba};

const W: u32 = 800;
const H: u32 = 480;
const BORDER: f32 = 2.0;

/// Eight by six boxes rounded by `shape`, their fill a shade lighter for
/// `lit`: alternate frames differ everywhere, so every box is drawn again.
fn panel(shape: CornerShape, lit: bool) -> Vec<Primitive> {
    let tone = if lit { 0.56 } else { 0.55 };
    let mut scene = Vec::new();
    for row in 0..6 {
        for col in 0..8 {
            scene.push(Primitive::AnalyticRRect(AnalyticRRect {
                rect: Rect::new(4.0 + col as f32 * 99.0, 4.0 + row as f32 * 79.0, 92.0, 72.0),
                color: Rgba::new(0.85, tone, 0.25, 1.0),
                radius: Corners::uniform(14.0).shaped(shape),
                border: Border {
                    width: BORDER,
                    color: Rgba::new(0.95, 0.95, 0.95, 1.0),
                },
            }));
        }
    }
    scene
}

struct Target {
    gpu: CpuRaster,
    surface: SurfaceId,
    r: Renderer,
}

impl Target {
    fn new() -> Target {
        let mut gpu = CpuRaster::with_workers(0);
        let surface = gpu.create_surface(RawWindowHandle::Headless, W, H);
        gpu.set_surface_color_target(surface, TextureFormat::Bgra8UnormSrgb, ColorSpace::Srgb);
        let format = gpu.surface_format(surface);
        let mut r = Renderer::new(&mut gpu, format);
        r.set_surface_size([W as f32, H as f32], 1.0);
        Target { gpu, surface, r }
    }

    /// The panel, redrawn.
    fn frame(&mut self, scene: &[Primitive]) {
        self.r.upload(&mut self.gpu, scene);
        self.r.submit(
            &mut self.gpu,
            self.surface,
            [0.1, 0.1, 0.1, 1.0],
            [W as f32, H as f32],
        );
    }
}

fn corner_shapes(c: &mut Criterion) {
    let mut group = c.benchmark_group("corner_shapes");
    for (name, shape) in [
        ("round", CornerShape::ROUND),
        ("squircle", CornerShape::SQUIRCLE),
        ("smooth", CornerShape::SMOOTH),
    ] {
        let scenes = [panel(shape, false), panel(shape, true)];
        let mut target = Target::new();
        target.frame(&scenes[0]);
        let mut at = 0;
        group.bench_function(name, |b| {
            b.iter(|| {
                at ^= 1;
                target.frame(black_box(&scenes[at]))
            })
        });
    }
    group.finish();
}

criterion_group!(benches, corner_shapes);
criterion_main!(benches);
