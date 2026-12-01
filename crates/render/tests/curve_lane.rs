//! The curve text lane: a glyph drawn from its quadratic curves, its
//! coverage read per pixel, for type past every distance field.
//!
//! Defended here, on the headless raster backend (whose fragment reads the
//! curves through the same evaluator the shaders mirror):
//!
//! 1. the lane is its own pipeline and batch;
//! 2. at a size the exact rasterizer can draw, it inks what that inks;
//! 3. magnified far past a field's reach, its edges stay a pixel wide.

use viso_gpu::{CpuRaster, GpuBackend, RawWindowHandle};
use viso_render::{
    BatchPipeline, CurveAtlas, GlyphInstanceData, GlyphLane, GlyphRunDraw, Primitive, Rect,
    Renderer, Rgba,
};
use viso_text::{Direction, FontFaceId, Shaper, rasterize_coverage};

const FONT: &[u8] = include_bytes!("../src/fixtures/DejaVuSans-subset.ttf");
const W: u32 = 320;
const H: u32 = 320;
const MARGIN: f32 = 1.0 / 32.0;

fn glyph_id(text: &str) -> viso_text::GlyphId {
    let run = Shaper::new()
        .shape_run(
            FontFaceId(0),
            &std::sync::Arc::<[u8]>::from(FONT),
            0,
            &viso_text::Variations::DEFAULT,
            text,
            Direction::LeftToRight,
        )
        .expect("the subset face shapes");
    run.glyphs[0].glyph_id
}

/// `text`'s first glyph on the curve lane at `px_per_em`, its pen at
/// `origin`.
fn curve_run(gpu: &mut CpuRaster, text: &str, px_per_em: f32, origin: [f32; 2]) -> GlyphRunDraw {
    let curves = viso_text::glyph_curves(FONT, 0, viso_text::Variations::DEFAULT, glyph_id(text))
        .expect("the subset face has outlines");
    let mut atlas = CurveAtlas::new(gpu, 256, 64);
    let block = atlas
        .insert(gpu, &curves.curves)
        .expect("one glyph fits")
        .block;
    let [left, bottom, right, top] = curves.bbox;
    let (w, h) = ((right - left) * px_per_em, (top - bottom) * px_per_em);
    GlyphRunDraw {
        origin: viso_render::Point::ZERO,
        glyphs: vec![GlyphInstanceData {
            rect: Rect {
                x: origin[0] + left * px_per_em - MARGIN * w,
                y: origin[1] - top * px_per_em - MARGIN * h,
                w: w * (1.0 + 2.0 * MARGIN),
                h: h * (1.0 + 2.0 * MARGIN),
            },
            uv: Rect {
                x: block.row as f32,
                y: MARGIN,
                w: 0.0,
                h: 0.0,
            },
            turn: 0.0,
            grow: 0.0,
        }]
        .into(),
        atlas: atlas.texture(),
        color: Rgba::new(1.0, 1.0, 1.0, 1.0),
        lane: GlyphLane::Curves,
    }
}

fn coverage_of(gpu: &mut CpuRaster, prims: &[Primitive]) -> Vec<f32> {
    let surface = gpu.create_surface(RawWindowHandle::Headless, W, H);
    let format = gpu.surface_format(surface);
    let mut r = Renderer::new(gpu, format);
    r.upload(gpu, prims);
    r.submit(gpu, surface, [0.0, 0.0, 0.0, 1.0], [W as f32, H as f32]);
    gpu.read_pixels_bgra8(surface)
        .as_chunks::<4>()
        .0
        .iter()
        .map(|p| p[0] as f32 / 255.0)
        .collect()
}

#[test]
fn a_curve_run_draws_through_its_own_pipeline() {
    let mut gpu = CpuRaster::new();
    let surface = gpu.create_surface(RawWindowHandle::Headless, W, H);
    let format = gpu.surface_format(surface);
    let run = curve_run(&mut gpu, "V", 32.0, [24.0, 120.0]);
    let mut r = Renderer::new(&mut gpu, format);
    r.upload(&mut gpu, &[Primitive::GlyphRun(run)]);
    let batches = r.inspect_batches();
    assert_eq!(batches.len(), 1);
    let b = batches.get(viso_render::BatchId(0)).expect("batch 0");
    assert_eq!(b.pipeline, BatchPipeline::CurveRun);
    assert!(b.bind_group.is_some());
}

#[test]
fn curves_ink_what_the_exact_raster_inks() {
    let px = 48.0;
    let origin = [40.0, 120.0];
    let mut gpu = CpuRaster::new();
    let run = curve_run(&mut gpu, "o", px, origin);
    let curves = coverage_of(&mut gpu, &[Primitive::GlyphRun(run)]);
    let bitmap = rasterize_coverage(FONT, 0, glyph_id("o").0, px).expect("rasterizes");
    let exact: f32 = bitmap.coverage.iter().map(|&c| f32::from(c) / 255.0).sum();
    let ink: f32 = curves.iter().sum();
    assert!(exact > 100.0, "{exact}");
    assert!(
        (ink - exact).abs() / exact < 0.03,
        "curves {ink} px, exact {exact} px"
    );
    // The counter is open: the middle of the "o" is not inked.
    let (cx, cy) = (origin[0] + 0.3 * px, origin[1] - 0.27 * px);
    assert!(curves[cy as usize * W as usize + cx as usize] < 0.05);
}

#[test]
fn magnified_far_past_a_field_the_edges_stay_a_pixel_wide() {
    // 2000 px to the em, the middle of the "V"'s left arm on the surface:
    // the arm's two edges cross every row, each a pixel or two soft.
    let mut gpu = CpuRaster::new();
    let run = curve_run(&mut gpu, "V", 2000.0, [-180.0, 890.0]);
    let cov = coverage_of(&mut gpu, &[Primitive::GlyphRun(run)]);
    let soft = cov.iter().filter(|c| **c > 0.05 && **c < 0.95).count();
    let inked = cov.iter().filter(|c| **c >= 0.95).count();
    assert!(inked > 1000, "{inked}");
    assert!(
        soft < H as usize * 4 * 2,
        "{soft} soft pixels over {H} rows"
    );
}
