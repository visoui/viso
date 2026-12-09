//! Grid fitting: glyph outlines moved onto the pixel grid vertically before
//! they are rasterized, the way FreeType's light hinting moves them.
//!
//! A face with TrueType instructions runs them in the interpreter's
//! vertical-only mode, its `gasp` table choosing the sizes it fits; any other
//! face is fitted by the automatic hinter, which snaps its baseline, x-height
//! and cap height and its horizontal stems to whole pixels. Nothing moves
//! sideways and no advance changes, so a fitted glyph keeps its unhinted
//! layout and its subpixel phase.

use alloc::sync::Arc;

use skrifa::{DrawMemory, Font, GlyphId, HintOptions, RasterTarget, ScalerFont, Tag};

use crate::CoverageBitmap;
use crate::smooth::Outline;

/// A face at one instance, ready to be fitted at any size.
///
/// What the automatic hinter derives from the face is kept with it and shared
/// by every size made from it.
#[derive(Clone)]
pub struct HintedFace {
    font: Font,
}

impl core::fmt::Debug for HintedFace {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        f.debug_struct("HintedFace").finish_non_exhaustive()
    }
}

impl HintedFace {
    /// The face `index` of `sfnt` at `variations`, each `(axis tag, value)`
    /// set as [`crate::rasterize_coverage_at`] sets it. `None` when the bytes
    /// hold no face it reads.
    pub fn new(
        sfnt: Arc<dyn AsRef<[u8]> + Send + Sync>,
        index: u32,
        variations: &[([u8; 4], f32)],
    ) -> Option<Self> {
        let font = Font::new(sfnt, index)?;
        let font = if variations.is_empty() {
            font
        } else {
            font.instance_builder()
                .variations(
                    variations
                        .iter()
                        .map(|&(tag, value)| (Tag::new(&tag), value)),
                )
                .build()
        };
        Some(Self { font })
    }

    /// The face fitted at `px_per_em` device pixels per em, or `None` where
    /// it is not: the face has nothing to fit with, asks for no fitting at
    /// the size, or its setup fails.
    pub fn at(&self, px_per_em: f32) -> Option<HintedSize> {
        let options = HintOptions::auto_fallback()
            .with_target(RasterTarget::Light)
            .with_preserve_linear_metrics(true);
        let scaler = ScalerFont::hinted(self.font.clone(), px_per_em, options);
        scaler.is_hinted().then_some(HintedSize { scaler })
    }
}

/// A face fitted to the pixel grid at one size.
pub struct HintedSize {
    scaler: ScalerFont,
}

impl core::fmt::Debug for HintedSize {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        f.debug_struct("HintedSize")
            .field("ppem", &self.scaler.ppem())
            .field("engine", &self.scaler.hint_engine())
            .finish()
    }
}

impl HintedSize {
    /// [`crate::rasterize_coverage_smoothed`] of `glyph` fitted to the grid:
    /// the pen `x_offset` device pixels right of it, grown by `radius`. `None`
    /// when the face has no outline for the glyph, fitting it fails, or its box
    /// is too large to rasterize.
    pub fn rasterize(&self, glyph: u16, x_offset: f32, radius: f32) -> Option<CoverageBitmap> {
        let outline = self.scaler.outline(GlyphId::new(u32::from(glyph)))?;
        let mut collected = Outline::new(1.0, x_offset);
        outline.draw(DrawMemory::Scratch, &mut collected).ok()?;
        collected.rasterize(radius)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{rasterize_coverage_phased, rasterize_coverage_smoothed};

    /// Noto Sans, cut to Latin-1: TrueType outlines and instructions.
    const NOTO: &[u8] = include_bytes!("../../macros/tests/fixtures/NotoSans-Latin.ttf");

    /// DejaVu Sans Mono, cut down: TrueType instructions and a `gasp` table.
    const MONO: &[u8] = include_bytes!("../fixtures/DejaVuSansMono-subset.ttf");

    fn face() -> HintedFace {
        HintedFace::new(Arc::new(NOTO), 0, &[]).unwrap()
    }

    fn glyph(c: char) -> u16 {
        glyph_of(NOTO, c)
    }

    fn glyph_of(sfnt: &[u8], c: char) -> u16 {
        ttf_parser::Face::parse(sfnt, 0)
            .unwrap()
            .glyph_index(c)
            .unwrap()
            .0
    }

    /// Each row's ink, in pixels.
    fn rows(b: &CoverageBitmap) -> Vec<f32> {
        b.coverage
            .chunks(b.width.max(1) as usize)
            .map(|row| row.iter().map(|&c| f32::from(c)).sum::<f32>() / 255.0)
            .collect()
    }

    /// Fitted, a flat top and the baseline land on whole pixels: the top bar
    /// of a `z` fills one row, where the bare outline splits it over two.
    #[test]
    fn a_flat_top_and_the_baseline_land_on_whole_pixels() {
        let z = glyph('z');
        let fitted = face().at(12.0).unwrap().rasterize(z, 0.0, 0.0).unwrap();
        let bare = rasterize_coverage_phased(NOTO, 0, &[], z, 12.0, 0.0).unwrap();
        let bottom = |b: &CoverageBitmap| b.top - b.height as f32;
        assert_eq!(bottom(&fitted), 0.0, "the baseline");
        // The bar, then the diagonal under it.
        let (fitted_rows, bare_rows) = (rows(&fitted), rows(&bare));
        assert!(
            fitted_rows[0] > 3.0 * fitted_rows[1],
            "fitted {fitted_rows:?}"
        );
        assert!(bare_rows[0] < bare_rows[1], "bare {bare_rows:?}");
    }

    /// A face with instructions runs them, vertically only: its `z` sits on
    /// the baseline with its bar in one row, and its columns keep their ink.
    #[test]
    fn an_instructed_face_runs_its_instructions_vertically() {
        let mono = HintedFace::new(Arc::new(MONO), 0, &[]).unwrap();
        let size = mono.at(12.0).expect("DejaVu Sans Mono fits at 12 px");
        assert_eq!(
            size.scaler.hint_engine(),
            Some(skrifa::HintEngine::TrueType)
        );
        let z = glyph_of(MONO, 'z');
        let fitted = size.rasterize(z, 0.0, 0.0).unwrap();
        let bare = rasterize_coverage_phased(MONO, 0, &[], z, 12.0, 0.0).unwrap();
        assert_eq!(fitted.top - fitted.height as f32, 0.0, "the baseline");
        let fitted_rows = rows(&fitted);
        assert!(
            fitted_rows[0] > 3.0 * fitted_rows[1],
            "fitted {fitted_rows:?}"
        );
        assert_eq!((fitted.left, fitted.width), (bare.left, bare.width));
    }

    /// Fitting moves nothing sideways: a glyph's columns carry the same ink
    /// fitted as bare, phase by phase.
    #[test]
    fn nothing_moves_sideways() {
        let l = glyph('l');
        let size = face().at(12.0).unwrap();
        for phase in [0.0, 0.25, 0.5, 0.75] {
            let fitted = size.rasterize(l, phase, 0.0).unwrap();
            let bare = rasterize_coverage_phased(NOTO, 0, &[], l, 12.0, phase).unwrap();
            assert_eq!(fitted.left, bare.left, "phase {phase}");
            assert_eq!(fitted.width, bare.width, "phase {phase}");
            let columns = |b: &CoverageBitmap| -> Vec<f32> {
                (0..b.width as usize)
                    .map(|x| {
                        b.coverage
                            .chunks(b.width as usize)
                            .map(|row| f32::from(row[x]))
                            .sum::<f32>()
                            / 255.0
                            / b.height as f32
                    })
                    .collect()
            };
            let (f, b) = (columns(&fitted), columns(&bare));
            for (f, b) in f.iter().zip(&b) {
                assert!((f - b).abs() < 0.1, "phase {phase}: {f:?} vs {b:?}");
            }
        }
    }

    /// Smoothing grows a fitted outline as it grows a bare one.
    #[test]
    fn a_fitted_outline_smooths() {
        let o = glyph('o');
        let size = face().at(14.0).unwrap();
        let ink = |b: &CoverageBitmap| b.coverage.iter().map(|&c| u32::from(c)).sum::<u32>();
        let fitted = ink(&size.rasterize(o, 0.0, 0.0).unwrap());
        let grown = ink(&size.rasterize(o, 0.0, 0.3).unwrap());
        let bare = ink(&rasterize_coverage_phased(NOTO, 0, &[], o, 14.0, 0.0).unwrap());
        let bare_grown =
            ink(&rasterize_coverage_smoothed(NOTO, 0, &[], o, 14.0, 0.0, 0.3).unwrap());
        let (gain, bare_gain) = (grown - fitted, bare_grown - bare);
        assert!(
            (gain as f32 - bare_gain as f32).abs() < 0.15 * bare_gain as f32,
            "fitted gains {gain}, bare {bare_gain}"
        );
    }
}
