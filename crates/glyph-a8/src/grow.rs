//! Coverage grown by a radius: a glyph's halo.
//!
//! The halo is everything within the radius of the glyph's edge, and the glyph
//! itself; its rim is antialiased over a pixel. The edge is found from the
//! coverage alone, so the halo holds for any glyph source: a pixel the edge
//! crosses places it inside itself by its coverage, along the coverage's
//! gradient, and a pixel the glyph covers whole next to one it does not has
//! it on its side. Each such pixel lays the halo it alone would cast over the
//! pixels around it — exact Euclidean distance to its center plus where the
//! edge lies in it — and every pixel keeps the most.
//!
//! What a pixel casts is one table of distances, made once, moved by where
//! its edge lies: in 255ths, so it is cast a row at a time in integer lanes
//! the compiler draws many at once.

use alloc::vec;
use alloc::vec::Vec;

use crate::CoverageBitmap;

/// The pixels a row of the table is cast in at once.
const LANES: usize = 16;

/// `bitmap` grown by `radius` device pixels: what lies within `radius` of
/// its edge, and what it covers. The bitmap grows by the radius and a pixel
/// for the rim on every side, its pen origin where it was. A radius of zero
/// or less, or an empty bitmap, is the bitmap as it is.
pub fn grow_coverage(bitmap: &CoverageBitmap, radius: f32) -> CoverageBitmap {
    if radius.is_nan() || radius <= 0.0 || bitmap.is_empty() {
        return bitmap.clone();
    }
    let pad = (radius + 1.0).ceil() as usize;
    let (w, h) = (bitmap.width as usize, bitmap.height as usize);
    let (gw, gh) = (w + 2 * pad, h + 2 * pad);
    let side = 2 * pad + 1;
    let width = side.next_multiple_of(LANES);
    // The halo, with room on the right for the table's whole rows; the
    // glyph's own coverage to begin with.
    let stride = gw + width;
    let mut halo = vec![0u8; stride * gh];
    for (y, row) in bitmap.coverage.chunks_exact(w).enumerate() {
        let at = (y + pad) * stride + pad;
        halo[at..at + w].copy_from_slice(row);
    }
    // What a pixel whose edge lies at its center casts over each pixel of
    // the window round it, in 255ths; far enough past 0 and 255 that
    // wherever its edge moves it, it stays there.
    let mut table = vec![i16::MIN / 2; side * width];
    for dy in 0..side {
        for dx in 0..side {
            let (fx, fy) = (dx as f32 - pad as f32, dy as f32 - pad as f32);
            let cast = (radius + 0.5 - (fx * fx + fy * fy).sqrt()) * 255.0;
            table[dy * width + dx] = cast.round().clamp(-1024.0, 1024.0) as i16;
        }
    }
    // The coverage in a ring of nothing, so every pixel has 8 neighbors.
    let sw = w + 2;
    let mut source = vec![0u8; sw * (h + 2)];
    for (y, row) in bitmap.coverage.chunks_exact(w).enumerate() {
        let at = (y + 1) * sw + 1;
        source[at..at + w].copy_from_slice(row);
    }
    for y in 0..h {
        for x in 0..w {
            let i = (y + 1) * sw + x + 1;
            let c = source[i];
            if c == 0 {
                continue;
            }
            let (above, below) = (i - sw, i + sw);
            let around = [
                source[above - 1],
                source[above],
                source[above + 1],
                source[i - 1],
                source[i + 1],
                source[below - 1],
                source[below],
                source[below + 1],
            ];
            // Covered whole among covered pixels: the edge is nearer
            // through a neighbor.
            if c == u8::MAX && around.iter().all(|&n| n == u8::MAX) {
                continue;
            }
            let unit = |c: u8| f32::from(c) / 255.0;
            let offset = edge_offset(around.map(unit), unit(c));
            let moved = (offset * 255.0).round() as i16;
            // The window round the pixel, its left edge `pad` before it:
            // the bitmap's own pixels lie a pad in from every side.
            let (x, y) = (x + pad, y + pad);
            for (dy, row) in table.chunks_exact(width).enumerate() {
                let line = (y + dy - pad) * stride + x - pad;
                for (out, &cast) in halo[line..line + width].iter_mut().zip(row) {
                    *out = (*out).max((cast - moved).clamp(0, 255) as u8);
                }
            }
        }
    }
    let mut coverage = Vec::with_capacity(gw * gh);
    for row in halo.chunks_exact(stride) {
        coverage.extend_from_slice(&row[..gw]);
    }
    CoverageBitmap {
        width: gw as u32,
        height: gh as u32,
        left: bitmap.left - pad as f32,
        top: bitmap.top + pad as f32,
        coverage,
    }
}

/// How far past the center of a pixel covered `c` the edge lies, outward
/// along the coverage's gradient (negative inside it), from its 8 neighbors
/// `around` in reading order: a straight edge crossing the pixel at the angle
/// the gradient gives, covering `c` of it.
fn edge_offset(around: [f32; 8], c: f32) -> f32 {
    let [nw, n, ne, w, e, sw, s, se] = around;
    let k = core::f32::consts::SQRT_2;
    // The coverage falls toward the outside: the gradient points in.
    let gx = (ne + k * e + se) - (nw + k * w + sw);
    let gy = (sw + k * s + se) - (nw + k * n + ne);
    let length = (gx * gx + gy * gy).sqrt();
    if length <= 0.0 {
        return 0.5 - c;
    }
    let (mut gx, mut gy) = ((gx / length).abs(), (gy / length).abs());
    if gx < gy {
        core::mem::swap(&mut gx, &mut gy);
    }
    if gy <= 0.0 {
        return 0.5 - c;
    }
    // The area a line at this angle cuts from the pixel, inverted.
    let corner = 0.5 * gy / gx;
    if c < corner {
        0.5 * (gx + gy) - (2.0 * gx * gy * c).sqrt()
    } else if c < 1.0 - corner {
        (0.5 - c) * gx
    } else {
        -0.5 * (gx + gy) + (2.0 * gx * gy * (1.0 - c)).sqrt()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use alloc::vec::Vec;

    /// A `w` by `h` bitmap covering the pixels `covered` says, `left` and
    /// `top` 0.
    fn bitmap(w: u32, h: u32, covered: impl Fn(u32, u32) -> u8) -> CoverageBitmap {
        let mut coverage = Vec::new();
        for y in 0..h {
            for x in 0..w {
                coverage.push(covered(x, y));
            }
        }
        CoverageBitmap {
            width: w,
            height: h,
            left: 0.0,
            top: 0.0,
            coverage,
        }
    }

    fn at(b: &CoverageBitmap, x: u32, y: u32) -> u8 {
        b.coverage[(y * b.width + x) as usize]
    }

    #[test]
    fn a_square_grows_by_the_radius_on_every_side() {
        // A 6 by 6 square of whole pixels.
        let square = bitmap(6, 6, |_, _| 255);
        let grown = grow_coverage(&square, 2.0);
        assert_eq!((grown.width, grown.height), (12, 12));
        assert_eq!((grown.left, grown.top), (-3.0, 3.0), "the pen stays put");
        // Its row through the middle: the square from 3 to 9, two pixels of
        // halo either side of it, the rim between.
        let row: Vec<u8> = (0..12).map(|x| at(&grown, x, 6)).collect();
        assert_eq!(&row[1..11], &[255; 10], "{row:?}");
        assert!(row[0] < 128 && row[11] < 128, "{row:?}");
        // Corners round: the pixel two out on both axes lies past the radius.
        assert!(at(&grown, 1, 1) < 160, "{}", at(&grown, 1, 1));
        assert_eq!(at(&grown, 2, 2), 255);
    }

    #[test]
    fn an_edge_crossing_a_pixel_grows_from_where_it_lies() {
        // A vertical edge a quarter into the fourth column, then a half: the
        // halo's rim moves with it.
        let rim = |cover: u8| {
            let b = bitmap(8, 8, |x, _| match x {
                0..3 => 255,
                3 => cover,
                _ => 0,
            });
            let grown = grow_coverage(&b, 1.0);
            // The pixel after the edge's, past the padding of 2: a pixel's
            // reach out, its center lies the radius and a half past where
            // the edge's pixel begins, so it is covered as far as the edge
            // reached into that pixel.
            at(&grown, 2 + 4, 4)
        };
        let (quarter, half) = (rim(64), rim(128));
        assert!((60..=68).contains(&quarter), "{quarter}");
        assert!((124..=132).contains(&half), "{half}");
    }

    /// Noto Sans, cut to Latin-1.
    const NOTO: &[u8] = include_bytes!("../../macros/tests/fixtures/NotoSans-Latin.ttf");

    #[test]
    fn a_glyph_grown_holds_it_and_a_ring_around_it() {
        let face = ttf_parser::Face::parse(NOTO, 0).expect("the font parses");
        let o = face.glyph_index('o').expect("an o").0;
        let glyph = crate::rasterize_coverage(NOTO, 0, o, 32.0).expect("the font parses");
        let grown = grow_coverage(&glyph, 2.0);
        let pad = 3;
        // Everything the glyph covers, the halo covers at least as much.
        for y in 0..glyph.height {
            for x in 0..glyph.width {
                assert!(at(&grown, x + pad, y + pad) >= at(&glyph, x, y));
            }
        }
        // Its ink grows by about the ring's area: the outline's length
        // times twice the radius, the hole of the o shrinking as the outside
        // grows.
        let ink = |b: &CoverageBitmap| b.coverage.iter().map(|&c| u32::from(c)).sum::<u32>() / 255;
        assert!(
            ink(&grown) > ink(&glyph) + 100,
            "{} then {}",
            ink(&glyph),
            ink(&grown)
        );
        // Left of the bowl, along the middle row, the halo reaches out two
        // pixels and then stops.
        let row = glyph.height / 2 + pad;
        let first = |b: &CoverageBitmap, row: u32| (0..b.width).find(|&x| at(b, x, row) > 128);
        let bowl = first(&glyph, row - pad).expect("the bowl") + pad;
        let halo = first(&grown, row).expect("the halo");
        assert_eq!(bowl - halo, 2, "{bowl} {halo}");
    }

    #[test]
    fn nothing_grows_nothing() {
        let empty = CoverageBitmap::empty(1.0, 2.0);
        assert_eq!(grow_coverage(&empty, 3.0), empty);
        let dot = bitmap(3, 3, |x, y| if (x, y) == (1, 1) { 255 } else { 0 });
        assert_eq!(grow_coverage(&dot, 0.0), dot);
    }
}
