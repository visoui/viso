//! Glyph outlines drawn from their curves: a glyph's quadratic Béziers in a
//! block of texels, read per pixel to its exact coverage at any size. The
//! lane for type too large for any distance field, where a field's corners
//! would round and its edges blur.
//!
//! A pixel casts a ray along `+x` and another along `+y` through its centre
//! and counts the curves each crosses, a crossing near the centre counting
//! by how far into the pixel it falls; the two are weighed by how close
//! their nearest crossing is, so an edge along either axis stays smooth. A
//! glyph is split into bands across each axis, a curve listed in every band
//! its extent meets, sorted so a ray stops at the first curve wholly behind
//! it: a pixel reads only the curves of its row and column.
//!
//! # Block layout
//!
//! A block is a run of RGBA8 texels laid row by row from the first texel of
//! its first row; each texel holds two 16-bit words, `r g` and `b a`, high
//! byte first.
//!
//! - texel 0: the band counts across `y` (`H`) and across `x` (`V`);
//! - texels `1 ..= H`, then the next `V`: each band's first index texel and
//!   its curve count;
//! - the bands' curve lists: each curve named by its first texel, two to a
//!   texel;
//! - the curves: three texels each, its start, control and end point.
//!
//! Points are in the glyph's box, `0` to `1` from its left and top edges, in
//! 65 535ths.

/// The most bands a block splits a glyph into across each axis.
pub const MOST_BANDS: usize = 16;

/// A texel's two words.
#[inline]
pub fn words(t: [u8; 4]) -> [u32; 2] {
    [
        (u32::from(t[0]) << 8) | u32::from(t[1]),
        (u32::from(t[2]) << 8) | u32::from(t[3]),
    ]
}

#[inline]
fn texel(a: u32, b: u32) -> [u8; 4] {
    [(a >> 8) as u8, a as u8, (b >> 8) as u8, b as u8]
}

#[inline]
fn quantize(v: f32) -> u32 {
    (v.clamp(0.0, 1.0) * 65535.0).round() as u32
}

/// The block of `curves` (each start, control and end, in the glyph's box,
/// y down); empty for no curves, `None` for more than a block can name.
pub fn encode(curves: &[[[f32; 2]; 3]]) -> Option<Vec<[u8; 4]>> {
    if curves.is_empty() {
        return Some(Vec::new());
    }
    let q: Vec<[[u32; 2]; 3]> = curves
        .iter()
        .map(|c| c.map(|p| [quantize(p[0]), quantize(p[1])]))
        .collect();
    let bands = (curves.len() / 4).clamp(1, MOST_BANDS);
    let extent = |c: &[[u32; 2]; 3], axis: usize| {
        let v = c.map(|p| p[axis]);
        (v[0].min(v[1]).min(v[2]), v[0].max(v[1]).max(v[2]))
    };
    // Each band's curves, the farthest along the ray first.
    let lists = |across: usize| -> Vec<Vec<usize>> {
        let along = 1 - across;
        (0..bands)
            .map(|b| {
                let lo = (b as u64 * 65535 / bands as u64) as u32;
                let hi = ((b as u64 + 1) * 65535 / bands as u64) as u32;
                let mut list: Vec<usize> = (0..q.len())
                    .filter(|&i| {
                        let (a, z) = extent(&q[i], across);
                        a <= hi + 1 && z + 1 >= lo
                    })
                    .collect();
                list.sort_by_key(|&i| std::cmp::Reverse(extent(&q[i], along).1));
                list
            })
            .collect()
    };
    let (rows, columns) = (lists(1), lists(0));
    let heads = 1 + 2 * bands;
    let index_texels: usize = rows
        .iter()
        .chain(&columns)
        .map(|l| l.len().div_ceil(2))
        .sum();
    let first_curve = heads + index_texels;
    let len = first_curve + 3 * q.len();
    if len > 65535 {
        return None;
    }
    let mut out = vec![[0u8; 4]; len];
    out[0] = texel(bands as u32, bands as u32);
    let mut at = heads;
    for (b, list) in rows.iter().chain(&columns).enumerate() {
        out[1 + b] = texel(at as u32, list.len() as u32);
        for pair in list.chunks(2) {
            let name = |i: usize| (first_curve + 3 * i) as u32;
            out[at] = texel(name(pair[0]), pair.get(1).map_or(0, |&i| name(i)));
            at += 1;
        }
    }
    for (i, c) in q.iter().enumerate() {
        for (k, p) in c.iter().enumerate() {
            out[first_curve + 3 * i + k] = texel(p[0], p[1]);
        }
    }
    Some(out)
}

/// One ray's count through the curves of a band: the signed coverage and
/// how near its nearest crossing lies, for points relative to the pixel's
/// centre in pixels, the ray along the first coordinate.
#[inline]
fn ray(cov: &mut f32, weight: &mut f32, p1: [f32; 2], p2: [f32; 2], p3: [f32; 2]) {
    // Which of the two roots the ray crosses, by which side of it each
    // point lies.
    let side = |v: f32| u32::from(v > 0.0);
    let code = (0x2E74u32 >> (side(p1[1]) * 2 + side(p2[1]) * 4 + side(p3[1]) * 8)) & 3;
    if code == 0 {
        return;
    }
    let (ax, ay) = (p1[0] - 2.0 * p2[0] + p3[0], p1[1] - 2.0 * p2[1] + p3[1]);
    let (bx, by) = (p1[0] - p2[0], p1[1] - p2[1]);
    // `ay t² - 2 by t + y1 = 0`, solved without cancellation.
    let (t1, t2) = if ay.abs() <= 1e-4 * by.abs() {
        let t = p1[1] * 0.5 / by;
        (t, t)
    } else {
        let d = (by * by - ay * p1[1]).max(0.0).sqrt();
        if by >= 0.0 {
            let q = by + d;
            (if q != 0.0 { p1[1] / q } else { 0.0 }, q / ay)
        } else {
            let q = by - d;
            (q / ay, if q != 0.0 { p1[1] / q } else { 0.0 })
        }
    };
    let x1 = (ax * t1 - 2.0 * bx) * t1 + p1[0];
    let x2 = (ax * t2 - 2.0 * bx) * t2 + p1[0];
    if code & 1 != 0 {
        *cov += (x1 + 0.5).clamp(0.0, 1.0);
        *weight = weight.max((1.0 - x1.abs() * 2.0).clamp(0.0, 1.0));
    }
    if code > 1 {
        *cov -= (x2 + 0.5).clamp(0.0, 1.0);
        *weight = weight.max((1.0 - x2.abs() * 2.0).clamp(0.0, 1.0));
    }
}

/// The coverage at `uv` (in the glyph's box, y down) of the block whose
/// texels `fetch` reads by index, `ppu` device pixels to a box unit along
/// each axis. Out of the box, nothing.
pub fn coverage(fetch: impl Fn(u32) -> [u8; 4], uv: [f32; 2], ppu: [f32; 2]) -> f32 {
    let [hb, vb] = words(fetch(0));
    if hb == 0 || vb == 0 {
        return 0.0;
    }
    let point = |i: u32| {
        let [x, y] = words(fetch(i));
        [x as f32 / 65535.0, y as f32 / 65535.0]
    };
    let mut cov = [0.0f32; 2];
    let mut weight = [0.0f32; 2];
    for axis in 0..2 {
        // Rows of bands for the ray along x, columns for the one along y.
        let (count, first, across) = if axis == 0 {
            (hb, 1, 1)
        } else {
            (vb, 1 + hb, 0)
        };
        let along = 1 - across;
        let band = ((uv[across] * count as f32) as i64).clamp(0, i64::from(count) - 1) as u32;
        let [start, n] = words(fetch(first + band));
        for k in 0..n {
            let pair = words(fetch(start + k / 2));
            let c = pair[(k & 1) as usize];
            let rel = |p: [f32; 2]| {
                [
                    (p[along] - uv[along]) * ppu[along],
                    (p[across] - uv[across]) * ppu[across],
                ]
            };
            let (p1, p2, p3) = (rel(point(c)), rel(point(c + 1)), rel(point(c + 2)));
            // The rest lie wholly behind the ray's start.
            if p1[0].max(p2[0]).max(p3[0]) < -0.5 {
                break;
            }
            ray(&mut cov[axis], &mut weight[axis], p1, p2, p3);
        }
    }
    // Swapping the axes mirrors the outline, so the column count runs the
    // other way round.
    let (x, y) = (cov[0], -cov[1]);
    let mixed = (x * weight[0] + y * weight[1]).abs() / (weight[0] + weight[1]).max(1.0 / 65536.0);
    mixed.max(x.abs().min(y.abs())).clamp(0.0, 1.0)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn line(a: [f32; 2], b: [f32; 2]) -> [[f32; 2]; 3] {
        [a, [(a[0] + b[0]) * 0.5, (a[1] + b[1]) * 0.5], b]
    }

    fn polygon(points: &[[f32; 2]]) -> Vec<[[f32; 2]; 3]> {
        (0..points.len())
            .map(|i| line(points[i], points[(i + 1) % points.len()]))
            .collect()
    }

    /// The block's covered area over a `n × n` grid of pixels spanning the
    /// box.
    fn area(block: &[[u8; 4]], n: usize) -> f32 {
        let fetch = |i: u32| block[i as usize];
        let mut sum = 0.0;
        for y in 0..n {
            for x in 0..n {
                let uv = [(x as f32 + 0.5) / n as f32, (y as f32 + 0.5) / n as f32];
                sum += coverage(fetch, uv, [n as f32; 2]);
            }
        }
        sum / (n * n) as f32
    }

    #[test]
    fn a_square_either_way_round_covers_its_area_and_its_edges_by_half() {
        let square = [[0.25, 0.25], [0.75, 0.25], [0.75, 0.75], [0.25, 0.75]];
        for points in [square.to_vec(), square.iter().rev().copied().collect()] {
            let block = encode(&polygon(&points)).unwrap();
            let fetch = |i: u32| block[i as usize];
            assert!((coverage(fetch, [0.5, 0.5], [100.0; 2]) - 1.0).abs() < 1e-4);
            assert_eq!(coverage(fetch, [0.1, 0.5], [100.0; 2]), 0.0);
            // A pixel centred on the left edge is half in.
            let half = coverage(fetch, [0.25, 0.5], [100.0; 2]);
            assert!((half - 0.5).abs() < 0.02, "{half}");
            let half = coverage(fetch, [0.5, 0.75], [100.0; 2]);
            assert!((half - 0.5).abs() < 0.02, "{half}");
            assert!((area(&block, 64) - 0.25).abs() < 2e-3);
        }
    }

    #[test]
    fn curves_cover_a_disc_and_a_hole_is_left_open() {
        // A circle of radius 0.4 as eight quadratic arcs.
        let arcs = |r: f32, reverse: bool| -> Vec<[[f32; 2]; 3]> {
            let k = 8;
            let at = |a: f32, s: f32| [0.5 + s * a.cos(), 0.5 + s * a.sin()];
            let step = std::f32::consts::TAU / k as f32;
            let mut out: Vec<_> = (0..k)
                .map(|i| {
                    let (a0, a1) = (i as f32 * step, (i + 1) as f32 * step);
                    let c = r / (step * 0.5).cos();
                    [at(a0, r), at((a0 + a1) * 0.5, c), at(a1, r)]
                })
                .collect();
            if reverse {
                out.reverse();
                for c in &mut out {
                    c.swap(0, 2);
                }
            }
            out
        };
        let disc = encode(&arcs(0.4, false)).unwrap();
        let a = area(&disc, 128);
        assert!((a - std::f32::consts::PI * 0.16).abs() < 0.01, "{a}");
        // A ring: the inner circle wound the other way.
        let mut ring = arcs(0.4, false);
        ring.extend(arcs(0.2, true));
        let ring = encode(&ring).unwrap();
        let fetch = |i: u32| ring[i as usize];
        assert!(coverage(fetch, [0.5, 0.5], [128.0; 2]) < 1e-4, "the hole");
        assert!(coverage(fetch, [0.5, 0.2], [128.0; 2]) > 0.999, "the ring");
        let a = area(&ring, 128);
        assert!(
            (a - std::f32::consts::PI * (0.16 - 0.04)).abs() < 0.01,
            "{a}"
        );
        assert_eq!(encode(&[]), Some(Vec::new()));
    }
}
