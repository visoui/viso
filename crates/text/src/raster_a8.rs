//! Exact-coverage A8 glyphs, the MaskA8 representation's raster product.
//!
//! This is the default text lane. Stable UI, CJK, and editor text render as
//! exact coverage — the sharpest edges and smallest footprint, with the
//! simplest fragment shader — rather than being fed through an SDF. A glyph's
//! coverage comes from one of two sources that agree pixel for pixel, both in
//! `viso-glyph-a8`: [`rasterize_coverage`], which walks the `ttf-parser`
//! outline through `ab_glyph_rasterizer`, and a [`BakedFace`], the pages a
//! build rasterized ahead of time with that same function for the sizes it
//! declared. Producing pixels and owning where they live are separate
//! lifecycles; the latter belongs to the caller and to `viso-render`.

pub use viso_glyph_a8::{
    BakedFace, BakedGlyph, BakedStrike, CoverageBitmap, HintedFace, HintedSize, Lookup,
    grow_coverage, rasterize_coverage, rasterize_coverage_at, rasterize_coverage_phased,
    rasterize_coverage_smoothed,
};

/// The ink step of a linear-sRGB color for font smoothing: its Rec. 709
/// luminance rounded to a quarter, `0` (black) to `4` (white). Alpha plays no
/// part.
pub fn smoothing_ink([r, g, b]: [f32; 3]) -> u8 {
    let y = 0.2126 * r + 0.7152 * g + 0.0722 * b;
    (y * 4.0).round().clamp(0.0, 4.0) as u8
}

/// The [`crate::GlyphKey::ink`] of a glyph of `px_per_em` smoothed in ink
/// step `step`: `1 +` the smallest step that grows it as much, since steps
/// past the radius cap draw the same pixels.
pub fn smoothed_ink(px_per_em: u16, step: u8) -> u8 {
    let px = f32::from(px_per_em);
    let radius = step_radius(px, step);
    1 + (0..step)
        .find(|&lower| step_radius(px, lower) >= radius)
        .unwrap_or(step)
}

/// The radius, in device pixels, font smoothing grows a glyph of
/// `px_per_em` by under [`crate::GlyphKey::ink`] `ink`: none for `0`.
pub fn smoothing_radius(px_per_em: f32, ink: u8) -> f32 {
    match ink {
        0 => 0.0,
        ink => step_radius(px_per_em, ink - 1),
    }
}

/// macOS's smoothing radius: `px_per_em · (0.0058 + 0.0025 · step)`, at most
/// `0.3` px.
fn step_radius(px_per_em: f32, step: u8) -> f32 {
    (px_per_em * smoothing_growth(step)).min(0.3)
}

/// The radius font smoothing grows a glyph by in ink step `step`, in em
/// before the cap: a glyph drawn at a size the radius is not fixed for (a
/// distance field scaled on screen) grows by this times its size on screen,
/// at most 0.3 device pixels.
pub fn smoothing_growth(step: u8) -> f32 {
    0.0058 + 0.0025 * f32::from(step.min(4))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_radius_rises_with_luminance_and_size_to_a_cap() {
        assert_eq!(smoothing_radius(26.0, 0), 0.0);
        assert!(smoothing_radius(13.0, 1) < smoothing_radius(13.0, 5));
        assert!(smoothing_radius(13.0, 1) < smoothing_radius(26.0, 1));
        assert_eq!(smoothing_radius(100.0, 1), 0.3);
        assert_eq!(smoothing_ink([0.0; 3]), 0);
        assert_eq!(smoothing_ink([1.0; 3]), 4);
        assert_eq!(smoothing_ink([0.5, 0.5, 0.5]), 2);
        // Past the cap the brighter steps share the pixels of the first one
        // to reach it.
        assert_eq!(smoothed_ink(40, 4), 2);
        assert_eq!(smoothed_ink(40, 3), 2);
        assert_eq!(smoothed_ink(13, 4), 5);
        assert_eq!(smoothed_ink(13, 0), 1);
        assert_eq!(smoothed_ink(100, 4), 1);
    }
}
