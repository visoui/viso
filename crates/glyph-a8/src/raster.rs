//! Exact-coverage A8 rasterization: one glyph outline to an 8-bit coverage
//! bitmap, the MaskA8 representation's raster product.
//!
//! The outline comes from `ttf-parser`; the analytic coverage accumulation
//! comes from `ab_glyph_rasterizer`. The result is a CPU-side bitmap with no
//! caching, no atlas, and no residency knowledge: producing pixels and owning
//! where they live are separate lifecycles, and the latter belongs to the
//! caller and to `viso-render`.
//!
//! Font outlines are y-up in design units; the rasterizer's image space is
//! y-down. The sink scales design units to device pixels, translates the glyph
//! bounding box to the image origin, and flips y as it walks the outline.

use ab_glyph_rasterizer::{Point, Rasterizer, point};
use ttf_parser::{Face, GlyphId, OutlineBuilder};

use crate::CoverageBitmap;

/// Walks a glyph outline into the rasterizer, mapping design units to the
/// image's device-pixel, y-down space.
struct OutlineSink<'a> {
    rasterizer: &'a mut Rasterizer,
    /// Design units to device pixels: `px_per_em / units_per_em`.
    scale: f32,
    /// Bounding box origin in design units, subtracted so the image starts at
    /// pixel (0, 0). `x_min` is the left edge; `y_max` is the top edge, which
    /// maps to image row 0 as the outline is flipped y-up -> y-down.
    x_min: f32,
    y_max: f32,
    /// The subpath's current point and start, kept so `close` draws the closing
    /// edge back to the start.
    last: Point,
    start: Point,
}

impl OutlineSink<'_> {
    /// Map a design-unit (y-up) point to the y-down image point. The box's
    /// `y_max` maps to image row 0, and design y decreases downward.
    fn map(&self, x: f32, y: f32) -> Point {
        let px = (x - self.x_min) * self.scale;
        let py = (self.y_max - y) * self.scale;
        point(px, py)
    }
}

impl OutlineBuilder for OutlineSink<'_> {
    fn move_to(&mut self, x: f32, y: f32) {
        let p = self.map(x, y);
        self.last = p;
        self.start = p;
    }

    fn line_to(&mut self, x: f32, y: f32) {
        let p = self.map(x, y);
        self.rasterizer.draw_line(self.last, p);
        self.last = p;
    }

    fn quad_to(&mut self, x1: f32, y1: f32, x: f32, y: f32) {
        let c = self.map(x1, y1);
        let p = self.map(x, y);
        self.rasterizer.draw_quad(self.last, c, p);
        self.last = p;
    }

    fn curve_to(&mut self, x1: f32, y1: f32, x2: f32, y2: f32, x: f32, y: f32) {
        let c0 = self.map(x1, y1);
        let c1 = self.map(x2, y2);
        let p = self.map(x, y);
        self.rasterizer.draw_cubic(self.last, c0, c1, p);
        self.last = p;
    }

    fn close(&mut self) {
        self.rasterizer.draw_line(self.last, self.start);
        self.last = self.start;
    }
}

/// The empty pixels drawn around a glyph's box, so its outline keeps clear
/// of the rasterizer grid's edges.
pub(crate) const MARGIN: u32 = 1;

/// The largest bitmap edge, in pixels, a glyph is rasterized at: past any
/// atlas page, so nothing is lost refusing it. An outline whose points reach
/// far past its em (a hostile or corrupt font) is turned away here rather than
/// sizing a grid of terabytes.
pub(crate) const MAX_EDGE: f32 = 4096.0;

/// The whole-pixel width and height of a box `right - left` by `top - bottom`
/// pixels: `None` past [`MAX_EDGE`].
pub(crate) fn box_size(left: f32, right: f32, top: f32, bottom: f32) -> Option<(u32, u32)> {
    let (width, height) = ((right - left).max(0.0), (top - bottom).max(0.0));
    (width <= MAX_EDGE && height <= MAX_EDGE).then_some((width as u32, height as u32))
}

/// Rasterize one glyph of a face to exact A8 coverage at `px_per_em`.
///
/// `sfnt` and `index` are owned face bytes and face index; `glyph` is the glyph
/// index within the face; `px_per_em` is device pixels per em (logical size
/// times device scale). Returns `None` when the bytes do not parse as a usable
/// face or the glyph's box is past [`MAX_EDGE`] pixels on a side. A glyph with
/// no outline (a space, or `.notdef` with no contour) rasterizes to a
/// zero-area bitmap, which is `Some`, not a failure.
pub fn rasterize_coverage(
    sfnt: &[u8],
    index: u32,
    glyph: u16,
    px_per_em: f32,
) -> Option<CoverageBitmap> {
    rasterize_coverage_at(sfnt, index, &[], glyph, px_per_em)
}

/// [`rasterize_coverage`] of a variable face's instance: each `(axis tag,
/// value)` of `variations` set before the outline is read, the default
/// instance when it is empty.
pub fn rasterize_coverage_at(
    sfnt: &[u8],
    index: u32,
    variations: &[([u8; 4], f32)],
    glyph: u16,
    px_per_em: f32,
) -> Option<CoverageBitmap> {
    rasterize_coverage_phased(sfnt, index, variations, glyph, px_per_em, 0.0)
}

/// [`rasterize_coverage_at`] with the pen `x_offset` device pixels (a
/// fraction, `[0, 1)`) right of the pixel grid. The bitmap's box is whole
/// pixels — `left` and `top` are integers — so a glyph drawn with its pen on
/// a whole device pixel lands texel for pixel.
pub fn rasterize_coverage_phased(
    sfnt: &[u8],
    index: u32,
    variations: &[([u8; 4], f32)],
    glyph: u16,
    px_per_em: f32,
    x_offset: f32,
) -> Option<CoverageBitmap> {
    let face = open_face(sfnt, index, variations)?;

    let upem = face.units_per_em() as f32;
    let scale = px_per_em / upem;

    // First pass over the outline yields the design-unit bounding box; a glyph
    // with no contour (space) has no box and rasterizes to zero area.
    let mut measure = BoundsSink::default();
    let Some(_) = face.outline_glyph(GlyphId(glyph), &mut measure) else {
        return Some(CoverageBitmap::empty(0.0, 0.0));
    };
    let Some((x_min, y_min, x_max, y_max)) = measure.bounds else {
        return Some(CoverageBitmap::empty(0.0, 0.0));
    };

    // The box in device pixels from the pen, grown out to whole pixels.
    let left = (x_min * scale + x_offset).floor();
    let right = (x_max * scale + x_offset).ceil();
    let top = (y_max * scale).ceil();
    let bottom = (y_min * scale).floor();
    let (width, height) = box_size(left, right, top, bottom)?;
    if x_max <= x_min || y_max <= y_min || width == 0 || height == 0 {
        return Some(CoverageBitmap::empty(left, top));
    }
    // The design-unit point drawn at the box's corner.
    let (x_min, y_max) = ((left - x_offset) / scale, top / scale);

    // The rasterizer sums its cells in one run over the whole grid, row after
    // row. An edge along the box's left side whose end rounds a hair past it
    // puts its share in the cell before its row's first; in the first row that
    // is before the grid, the share is dropped, and the run carries the
    // imbalance into every pixel after it — a narrow glyph's gaps fill in, a
    // colon's dots joining into a bar. So the outline is drawn a pixel in from
    // every edge of a grid a pixel bigger all round, and the box cut back out.
    let (grid_w, grid_h) = (width + 2 * MARGIN, height + 2 * MARGIN);
    let mut rasterizer = Rasterizer::new(grid_w as usize, grid_h as usize);
    let start = point(0.0, 0.0);
    let mut sink = OutlineSink {
        rasterizer: &mut rasterizer,
        scale,
        x_min: x_min - MARGIN as f32 / scale,
        y_max: y_max + MARGIN as f32 / scale,
        last: start,
        start,
    };
    // The bounding box is known to exist, so the outline walk succeeds again.
    face.outline_glyph(GlyphId(glyph), &mut sink)?;

    let mut coverage = vec![0u8; (width * height) as usize];
    rasterizer.for_each_pixel_2d(|x, y, cov| {
        let (Some(x), Some(y)) = (x.checked_sub(MARGIN), y.checked_sub(MARGIN)) else {
            return;
        };
        if x < width && y < height {
            coverage[(y * width + x) as usize] = (cov * 255.0).round().clamp(0.0, 255.0) as u8;
        }
    });

    Some(CoverageBitmap {
        width,
        height,
        left,
        top,
        coverage,
    })
}

/// The face `index` of `sfnt` at `variations`, when its outlines can be read
/// faithfully here.
pub(crate) fn open_face<'a>(
    sfnt: &'a [u8],
    index: u32,
    variations: &[([u8; 4], f32)],
) -> Option<Face<'a>> {
    let mut face = Face::parse(sfnt, index).ok()?;
    for &(tag, value) in variations {
        face.set_variation(ttf_parser::Tag::from_bytes(&tag), value);
    }

    // CFF2 is a *variable* outline format: its charstrings carry only the default
    // master, and the true glyph shape is that master plus per-axis `blend`
    // deltas driven by the variation tables (`fvar`/`avar`/`CFF2` item-variation
    // store). A system face reassembled from CoreText tables at a fixed instance
    // has those deltas baked into the live handle, not into the sfnt bytes, and a
    // generic parser drawing the bare default master produces a *wrong* shape (a
    // different glyph, not the shaped one) — the Devanagari `.SFDevanagari`
    // regression, where the default master rendered as tofu-like ink. This static
    // fast path only faithfully serves non-variable outlines (`glyf`/`CFF`);
    // refuse a CFF2 face so the caller falls through to the authoritative
    // platform rasterizer, which honours the instance.
    if face.tables().cff2.is_some() {
        return None;
    }
    Some(face)
}

/// A first-pass sink that only accumulates the design-unit bounding box of an
/// outline, so the image size is known before the coverage walk.
#[derive(Default)]
struct BoundsSink {
    bounds: Option<(f32, f32, f32, f32)>,
}

impl BoundsSink {
    fn add(&mut self, x: f32, y: f32) {
        match &mut self.bounds {
            Some((x_min, y_min, x_max, y_max)) => {
                *x_min = x_min.min(x);
                *y_min = y_min.min(y);
                *x_max = x_max.max(x);
                *y_max = y_max.max(y);
            }
            none => *none = Some((x, y, x, y)),
        }
    }
}

impl OutlineBuilder for BoundsSink {
    fn move_to(&mut self, x: f32, y: f32) {
        self.add(x, y);
    }

    fn line_to(&mut self, x: f32, y: f32) {
        self.add(x, y);
    }

    fn quad_to(&mut self, x1: f32, y1: f32, x: f32, y: f32) {
        self.add(x1, y1);
        self.add(x, y);
    }

    fn curve_to(&mut self, x1: f32, y1: f32, x2: f32, y2: f32, x: f32, y: f32) {
        self.add(x1, y1);
        self.add(x2, y2);
        self.add(x, y);
    }

    fn close(&mut self) {}
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A subset of DejaVu Sans carrying the Latin letters the goldens use.
    const DEJAVU: &[u8] = include_bytes!("../../text/tests/fixtures/DejaVuSans-subset.ttf");

    #[test]
    fn covered_glyph_rasterizes_to_nonempty_coverage() {
        // 'A' is glyph 34 in the fixture. At 64 px/em it produces a bitmap with
        // both fully-covered interior pixels and empty corners, proving it is
        // exact coverage rather than an all-on or all-off fill.
        let bmp = rasterize_coverage(DEJAVU, 0, 34, 64.0).expect("fixture parses");
        assert!(bmp.width > 0 && bmp.height > 0);
        assert_eq!(bmp.byte_len(), (bmp.width * bmp.height) as usize);

        let max = *bmp.coverage.iter().max().unwrap();
        let min = *bmp.coverage.iter().min().unwrap();
        assert_eq!(max, 255, "a covered stroke has fully-opaque pixels");
        assert_eq!(min, 0, "the bounding box has empty pixels around the glyph");

        // The top-left corner of 'A' is outside the diagonal stroke, so empty.
        assert_eq!(bmp.coverage[0], 0);
    }

    /// A box past `MAX_EDGE` is refused, bare and smoothed alike, instead of
    /// sizing a grid for it; one just inside still rasterizes.
    #[test]
    fn oversized_box_is_refused() {
        let px = MAX_EDGE * 64.0;
        assert_eq!(rasterize_coverage(DEJAVU, 0, 34, px), None);
        assert_eq!(
            crate::rasterize_coverage_smoothed(DEJAVU, 0, &[], 34, px, 0.0, 0.3),
            None
        );
        assert!(rasterize_coverage(DEJAVU, 0, 34, 1024.0).is_some_and(|b| b.width > 0));
    }

    #[test]
    fn coverage_bitmap_byte_len_matches_dims() {
        let bmp = rasterize_coverage(DEJAVU, 0, 55, 48.0).expect("fixture parses");
        assert_eq!(bmp.byte_len(), (bmp.width * bmp.height) as usize);
        assert_eq!(bmp.coverage.len(), bmp.byte_len());
    }

    #[test]
    fn empty_glyph_has_zero_area() {
        // Glyph 0 (.notdef) in this subset carries no contour, the empty-outline
        // case: it rasterizes to a zero-area bitmap rather than failing.
        let bmp = rasterize_coverage(DEJAVU, 0, 0, 64.0).expect("fixture parses");
        assert_eq!(bmp.width, 0);
        assert_eq!(bmp.height, 0);
        assert_eq!(bmp.byte_len(), 0);
        assert!(bmp.is_empty());
    }

    /// Noto Sans, cut to Latin-1.
    const NOTO: &[u8] = include_bytes!("../../macros/tests/fixtures/NotoSans-Latin.ttf");

    /// The rows of `bitmap` holding ink, a row of coverage `limit` or less
    /// counting as empty, as runs of inked rows.
    fn inked_runs(bitmap: &CoverageBitmap, limit: u8) -> usize {
        let w = bitmap.width as usize;
        let inked = bitmap
            .coverage
            .chunks(w)
            .map(|row| row.iter().any(|&c| c > limit));
        let mut runs = 0;
        let mut was = false;
        for ink in inked {
            if ink && !was {
                runs += 1;
            }
            was = ink;
        }
        runs
    }

    /// A colon at small sizes is two dots with clear rows between them: a
    /// narrow glyph's edge on its box's side loses no coverage to fill the gap.
    #[test]
    fn a_small_colon_is_two_separate_dots() {
        let face = Face::parse(NOTO, 0).expect("the font parses");
        let colon = face.glyph_index(':').expect("a colon").0;
        for px in [11.0, 12.0, 12.5, 13.0, 13.5, 14.0, 15.0, 16.0, 26.0] {
            let bmp = rasterize_coverage(NOTO, 0, colon, px).expect("the font parses");
            assert_eq!(
                inked_runs(&bmp, 8),
                2,
                "at {px}px a colon is two dots: {:?}",
                bmp.coverage
            );
            let ink: u32 = bmp.coverage.iter().map(|&c| u32::from(c)).sum();
            let dot = std::f32::consts::PI * (0.068 * px).powi(2) * 255.0;
            assert!(
                (ink as f32) < 3.0 * dot,
                "at {px}px the colon inks two dots' worth: {ink} against {dot} a dot"
            );
        }
    }

    #[test]
    fn bad_bytes_do_not_parse() {
        assert!(rasterize_coverage(b"not a font", 0, 34, 64.0).is_none());
    }

    #[test]
    fn larger_px_per_em_yields_larger_bitmap() {
        // Exact coverage scales with device size: doubling px/em roughly doubles
        // each dimension (within rounding), confirming the scale is applied.
        let small = rasterize_coverage(DEJAVU, 0, 34, 32.0).expect("fixture parses");
        let large = rasterize_coverage(DEJAVU, 0, 34, 64.0).expect("fixture parses");
        assert!(large.width > small.width);
        assert!(large.height > small.height);
    }
}
