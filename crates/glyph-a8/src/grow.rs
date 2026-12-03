//! Coverage grown by a radius: a glyph's halo.
//!
//! The halo is everything within the radius of the glyph's edge, and the glyph
//! itself; its rim is antialiased over a pixel. The edge is found from the
//! coverage alone, so the halo holds for any glyph source: a pixel the edge
//! crosses places it inside itself by its coverage, along the coverage's
//! gradient, and a pixel the glyph covers whole next to one it does not has it
//! on its side. Each such pixel lays its distance over the pixels around it —
//! exact Euclidean distance to its center plus where the edge lies in it — and
//! every pixel keeps the nearest.

use alloc::vec;

use crate::CoverageBitmap;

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
    // The coverage, with a ring of nothing around it.
    let mut a = vec![0.0f32; gw * gh];
    for y in 0..h {
        let row = &bitmap.coverage[y * w..(y + 1) * w];
        for (x, &c) in row.iter().enumerate() {
            a[(y + pad) * gw + x + pad] = f32::from(c) / 255.0;
        }
    }
    // Every pixel the nearest edge lies within `reach` of may be laid over.
    let reach = pad as isize;
    let side = 2 * pad + 1;
    let mut table = vec![0.0f32; side * side];
    for dy in -reach..=reach {
        for dx in -reach..=reach {
            let at = (dy + reach) as usize * side + (dx + reach) as usize;
            table[at] = ((dx * dx + dy * dy) as f32).sqrt();
        }
    }
    let far = radius + 2.0;
    let mut distance = vec![far; gw * gh];
    let at = |x: usize, y: usize| a[y * gw + x];
    for y in 1..gh - 1 {
        for x in 1..gw - 1 {
            let c = at(x, y);
            if c <= 0.0 {
                continue;
            }
            let around = [
                at(x - 1, y - 1),
                at(x, y - 1),
                at(x + 1, y - 1),
                at(x - 1, y),
                at(x + 1, y),
                at(x - 1, y + 1),
                at(x, y + 1),
                at(x + 1, y + 1),
            ];
            // Covered whole and among covered pixels: the edge is nearer
            // through a neighbor.
            if c >= 1.0 && around.iter().all(|&n| n >= 1.0) {
                continue;
            }
            let offset = edge_offset(around, c);
            for dy in -reach..=reach {
                let py = y as isize + dy;
                if py < 0 || py >= gh as isize {
                    continue;
                }
                let lo = (x as isize - reach).max(0);
                let hi = (x as isize + reach).min(gw as isize - 1);
                let row = py as usize * gw;
                let laid = (dy + reach) as usize * side;
                for px in lo..=hi {
                    let d = table[laid + (px - x as isize + reach) as usize] + offset;
                    let slot = &mut distance[row + px as usize];
                    if d < *slot {
                        *slot = d;
                    }
                }
            }
        }
    }
    let coverage = a
        .iter()
        .zip(&distance)
        .map(|(&c, &d)| {
            let halo = (radius + 0.5 - d).clamp(0.0, 1.0).max(c);
            (halo * 255.0 + 0.5) as u8
        })
        .collect();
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
