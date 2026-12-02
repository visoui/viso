//! A draw of many instances, most of them off the surface, is cut to the run
//! the surface shows: what it draws is what the shown instances alone draw.

use viso_gpu::{CpuRaster, GpuBackend, RawWindowHandle};
use viso_render::{Border, Primitive, Quad, QuadBatch, Rect, Renderer, Rgba};

const W: u32 = 96;
const H: u32 = 64;

/// 128 × 128 quads of 3 points a cell, spanning four surfaces each way, in
/// rows; `keep` picks which are drawn.
fn field(keep: impl Fn(&Rect) -> bool) -> Vec<Primitive> {
    let quads: Vec<Quad> = (0..128 * 128)
        .map(|i| {
            let (x, y) = (
                (i % 128) as f32 * 3.0 - 100.0,
                (i / 128) as f32 * 2.0 - 60.0,
            );
            Quad {
                rect: Rect::new(x, y, 2.5, 1.5),
                color: Rgba::new((i % 7) as f32 / 7.0, (i % 5) as f32 / 5.0, 0.6, 1.0),
                radius: 0.5,
                border: Border::NONE,
            }
        })
        .filter(|q| keep(&q.rect))
        .collect();
    vec![Primitive::Quads(QuadBatch::new(quads))]
}

fn draw(prims: &[Primitive]) -> Vec<u8> {
    let mut gpu = CpuRaster::new();
    let surface = gpu.create_surface(RawWindowHandle::Headless, W, H);
    let mut r = Renderer::for_surface(&mut gpu, surface);
    r.upload(&mut gpu, prims);
    r.submit(
        &mut gpu,
        surface,
        [0.0, 0.0, 0.0, 1.0],
        [W as f32, H as f32],
    );
    gpu.read_pixels_bgra8(surface)
}

#[test]
fn a_field_mostly_off_the_surface_draws_what_its_shown_part_draws() {
    let view = Rect::new(-2.0, -2.0, W as f32 + 4.0, H as f32 + 4.0);
    let shown = field(|r| r.intersects(view));
    let Primitive::Quads(batch) = &shown[0] else {
        unreachable!()
    };
    assert!(batch.quads.len() < 4096, "the shown part is drawn whole");
    assert_eq!(draw(&field(|_| true)), draw(&shown));
}
