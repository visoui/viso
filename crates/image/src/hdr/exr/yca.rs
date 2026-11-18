//! Luminance and chroma (`Y`, `RY`, `BY`) to RGB, and the bilinear
//! upsampling of any other subsampled channel.
//!
//! Chroma sampled every second pixel both ways is reconstructed with the
//! format's filter: 27 taps across, then down, the result converted with
//! the luminance weights of the part's primaries, then over-saturated
//! pixels pulled toward their neighbours' saturation. Intermediate values
//! round to half precision at each stage, as the format's decoders store
//! them, so the colors are the ones the file is meant to show.

use crate::hdr::{fused, round_to_half};

/// A chroma plane at its own resolution.
pub(super) struct Chroma<'a> {
    pub(super) data: &'a [f32],
    pub(super) width: usize,
    pub(super) height: usize,
    /// Pixels per sample across and down.
    pub(super) sampling: (usize, usize),
}

/// The reconstruction filter's taps for the odd positions between samples,
/// at offsets ±1, ±3 … ±13.
const TAPS: [f32; 7] = [
    0.627123, -0.186077, 0.087929, -0.043159, 0.019597, -0.007540, 0.002128,
];

/// A plane of `pw × ph` samples, one every `xs` pixels across and `ys`
/// down, interpolated bilinearly to `w × h` pixels; edge samples extend.
pub(super) fn upsample(
    plane: &[f32],
    pw: usize,
    ph: usize,
    xs: usize,
    ys: usize,
    w: usize,
    h: usize,
) -> Vec<f32> {
    let mut out = vec![0.0; w * h];
    if pw == 0 || ph == 0 || plane.len() < pw * ph {
        return out;
    }
    // For each pixel along an axis: the two samples it lies between and the
    // weight of the second.
    let weights = |n: usize, s: usize, samples: usize| -> Vec<(usize, usize, f32)> {
        (0..n)
            .map(|p| {
                let k = p / s;
                let t = (p % s) as f32 / s as f32;
                let k0 = k.min(samples - 1);
                let k1 = (k + 1).min(samples - 1);
                (k0, k1, t)
            })
            .collect()
    };
    let across = weights(w, xs, pw);
    let down = weights(h, ys, ph);
    for (row, &(y0, y1, ty)) in out.chunks_exact_mut(w).zip(&down) {
        let (a, b) = (&plane[y0 * pw..][..pw], &plane[y1 * pw..][..pw]);
        for (v, &(x0, x1, tx)) in row.iter_mut().zip(&across) {
            let top = a[x0] + (a[x1] - a[x0]) * tx;
            let bottom = b[x0] + (b[x1] - b[x0]) * tx;
            *v = top + (bottom - top) * ty;
        }
    }
    out
}

/// The weights of red, green and blue in luminance for `chromaticities`
/// (red, green, blue, white x, y), Rec. 709's when absent or degenerate.
fn luminance_weights(chromaticities: Option<[f32; 8]>) -> [f32; 3] {
    const REC709: [f32; 8] = [0.64, 0.33, 0.30, 0.60, 0.15, 0.06, 0.3127, 0.3290];
    let weights = |c: [f32; 8]| -> Option<[f32; 3]> {
        let [rx, ry, gx, gy, bx, by, wx, wy] = c;
        let y = 1.0f32;
        let x = wx * y / wy;
        let z = (1.0 - wx - wy) * y / wy;
        // Each `a * b ± c` in one rounding where the target fuses it.
        let d = fused(gx, ry - by, fused(rx, by - gy, bx * (gy - ry)));
        let p = fused(y, by - 1.0, by * (x + z));
        let q = fused(y, gy - 1.0, gy * (x + z));
        let r = fused(y, ry - 1.0, ry * (x + z));
        let sr = fused(bx, q, fused(x, by - gy, -(gx * p))) / d;
        let sg = fused(-bx, r, fused(x, ry - by, rx * p)) / d;
        let sb = fused(gx, r, fused(x, gy - ry, -(rx * q))) / d;
        let (r, g, b) = (sr * ry, sg * gy, sb * by);
        let sum = r + g + b;
        let w = [r / sum, g / sum, b / sum];
        w.iter().all(|v| v.is_finite()).then_some(w)
    };
    chromaticities
        .and_then(weights)
        .or_else(|| weights(REC709))
        .unwrap_or([0.2126, 0.7152, 0.0722])
}

/// `luma` (`w × h`, full resolution) with chroma `ry` and `by` as RGB.
/// The data window starts on a chroma sample, as the sampling requires.
pub(super) fn to_rgb(
    luma: &[f32],
    w: usize,
    h: usize,
    ry: Chroma<'_>,
    by: Chroma<'_>,
    chromaticities: Option<[f32; 8]>,
) -> Vec<[f32; 3]> {
    let weights = luminance_weights(chromaticities);
    let convert = |luma: &[f32], cr: &[f32], cb: &[f32]| -> Vec<[f32; 3]> {
        luma.iter()
            .zip(cr.iter().zip(cb))
            .map(|(&y, (&r, &b))| yca_to_rgb(round_to_half(y), r, b, weights))
            .collect()
    };
    if ry.sampling == (2, 2) && by.sampling == (2, 2) {
        let ((cr, above_r), (cb, above_b)) = (reconstruct(&ry, w, h), reconstruct(&by, w, h));
        let rgb = convert(luma, &cr, &cb);
        // The neighbours past the image: above the first row, that row's
        // luminance with chroma filtered as for a row between samples;
        // below the last, the row two up.
        let above = convert(&luma[..w], &above_r, &above_b);
        desaturate_outliers(&rgb, w, h, weights, &above, h.max(2) - 2)
    } else {
        let full = |c: &Chroma<'_>| {
            let mut v = upsample(c.data, c.width, c.height, c.sampling.0, c.sampling.1, w, h);
            v.iter_mut().for_each(|v| *v = round_to_half(*v));
            v
        };
        let rgb = convert(luma, &full(&ry), &full(&by));
        let above = rgb[..w].to_vec();
        desaturate_outliers(&rgb, w, h, weights, &above, h - 1)
    }
}

/// One pixel's luminance and reconstructed chroma as RGB.
#[inline]
fn yca_to_rgb(y: f32, ry: f32, by: f32, [wr, wg, wb]: [f32; 3]) -> [f32; 3] {
    if ry == 0.0 && by == 0.0 {
        // No chroma: gray exactly, without rounding through the weights.
        return [y, y, y];
    }
    let r = (ry + 1.0) * y;
    let b = (by + 1.0) * y;
    let g = fused(-b, wb, fused(-r, wr, y)) / wg;
    [round_to_half(r), round_to_half(g), round_to_half(b)]
}

/// The filter at a point halfway between samples `0` and `1`, `sample(j)`
/// giving sample `j`: in single precision, summed from the farthest left
/// tap to the farthest right, in that order.
#[inline]
fn filter(sample: impl Fn(isize) -> f32) -> f32 {
    let mut sum = sample(-6) * TAPS[6];
    for (j, &tap) in TAPS.iter().enumerate().rev().skip(1) {
        sum = fused(sample(-(j as isize)), tap, sum);
    }
    for (j, &tap) in TAPS.iter().enumerate() {
        sum = fused(sample(1 + j as isize), tap, sum);
    }
    sum
}

/// Chroma sampled at every second column and row as a full-resolution
/// plane: the samples where they are, the filter between them — across in
/// each sampled row, then down between rows — each step stored at half
/// precision. Rows past the image are its edge rows. With it, the row the
/// filter gives just above the image.
fn reconstruct(c: &Chroma<'_>, w: usize, h: usize) -> (Vec<f32>, Vec<f32>) {
    let (cw, ch) = (c.width, c.height);
    let mut out = vec![0.0f32; w * h];
    let mut above = vec![0.0f32; w];
    if cw == 0 || ch == 0 || c.data.len() < cw * ch {
        return (out, above);
    }
    // Across: each sampled row at full width.
    let mut rows = vec![0.0f32; w * ch];
    for (k, row) in rows.chunks_exact_mut(w).enumerate() {
        let samples = &c.data[k * cw..][..cw];
        let at = |i: isize| round_to_half(samples[i.clamp(0, cw as isize - 1) as usize]);
        for (x, v) in row.iter_mut().enumerate() {
            *v = if x % 2 == 0 {
                at((x / 2) as isize)
            } else {
                // Odd x lies between samples x/2 and x/2 + 1.
                let k = (x / 2) as isize;
                round_to_half(filter(|j| at(k + j)))
            };
        }
    }
    // Down: even rows are the sampled rows, odd ones filtered between them.
    let line = |i: isize| &rows[i.clamp(0, ch as isize - 1) as usize * w..][..w];
    let between = |row: &mut [f32], k: isize| {
        for (x, v) in row.iter_mut().enumerate() {
            *v = round_to_half(filter(|j| line(k + j)[x]));
        }
    };
    for (y, row) in out.chunks_exact_mut(w).enumerate() {
        if y % 2 == 0 {
            row.copy_from_slice(line((y / 2) as isize));
        } else {
            between(row, (y / 2) as isize);
        }
    }
    between(&mut above, -1);
    (out, above)
}

/// How saturated a color is: 0 gray, 1 a primary or beyond.
#[inline]
fn saturation([r, g, b]: [f32; 3]) -> f32 {
    let max = r.max(g).max(b);
    let min = r.min(g).min(b);
    if max > 0.0 { 1.0 - min / max } else { 0.0 }
}

/// The reconstruction's over-saturated pixels — more saturated than their
/// diagonal neighbours by a margin, as a chroma edge leaves them — pulled
/// back toward the neighbours' saturation, luminance kept. `above` is the
/// row taken to lie above the first, `below` the row taken to lie below the
/// last.
fn desaturate_outliers(
    rgb: &[[f32; 3]],
    w: usize,
    h: usize,
    [wr, wg, wb]: [f32; 3],
    above_first: &[[f32; 3]],
    below_last: usize,
) -> Vec<[f32; 3]> {
    let mut out = rgb.to_vec();
    let luminance = |[r, g, b]: [f32; 3]| fused(b, wb, fused(g, wg, r * wr));
    let mut above = vec![0.0f32; w];
    let mut below = vec![0.0f32; w];
    for y in 0..h {
        let row_above = if y == 0 {
            above_first
        } else {
            &rgb[(y - 1) * w..][..w]
        };
        let row_below = &rgb[if y + 1 == h { below_last } else { y + 1 } * w..][..w];
        for x in 0..w {
            above[x] = saturation(row_above[x]);
            below[x] = saturation(row_below[x]);
        }
        for x in 0..w {
            let (left, right) = (x.saturating_sub(1), (x + 1).min(w - 1));
            let mean = (0.25 * (above[left] + above[right] + below[left] + below[right])).min(1.0);
            let pixel = rgb[y * w + x];
            let s = saturation(pixel);
            if s <= mean {
                continue;
            }
            let limit = fused(-(1.0 - mean), 0.25, 1.0).min(1.0);
            if s <= limit {
                continue;
            }
            let f = limit / s;
            let max = pixel[0].max(pixel[1]).max(pixel[2]);
            let mut d = pixel.map(|c| round_to_half(fused(-(max - c), f, max).max(0.0)));
            let (lin, lout) = (luminance(pixel), luminance(d));
            if lout > 0.0 {
                d = d.map(|c| round_to_half(c * (lin / lout)));
            }
            out[y * w + x] = d;
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rec709_weights_are_the_standard_ones() {
        let [r, g, b] = luminance_weights(None);
        assert!(
            (r - 0.2126).abs() < 1e-4 && (g - 0.7152).abs() < 1e-4 && (b - 0.0722).abs() < 1e-4
        );
        // Degenerate primaries fall back.
        assert_eq!(luminance_weights(Some([0.0; 8])), luminance_weights(None));
    }

    #[test]
    fn flat_chroma_reconstructs_flat_and_gray_stays_gray() {
        let (w, h) = (9, 7);
        let data = vec![0.25f32; 5 * 4];
        let c = Chroma {
            data: &data,
            width: 5,
            height: 4,
            sampling: (2, 2),
        };
        let (full, _) = reconstruct(&c, w, h);
        assert!(full.iter().all(|&v| (v - 0.25).abs() < 1e-3), "{full:?}");
        let zero = vec![0.0f32; 20];
        let z = || Chroma {
            data: &zero,
            width: 5,
            height: 4,
            sampling: (2, 2),
        };
        let luma = vec![0.5f32; w * h];
        let rgb = to_rgb(&luma, w, h, z(), z(), None);
        assert!(rgb.iter().all(|&p| p == [0.5; 3]));
    }

    #[test]
    fn bilinear_upsampling_meets_the_samples() {
        let plane = [0.0f32, 1.0, 2.0, 3.0];
        let full = upsample(&plane, 2, 2, 2, 2, 4, 4);
        assert_eq!(full[0], 0.0);
        assert_eq!(full[1], 0.5);
        assert_eq!(full[2], 1.0);
        assert_eq!(full[3], 1.0);
        assert_eq!(full[8], 2.0);
        assert_eq!(full[4], 1.0);
    }
}
