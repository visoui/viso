//! BC4 and BC5, the formats of one and two channels of data: a BC4 block is
//! the alpha block of BC3 holding any channel, a BC5 block two of them, red
//! then green. A single-channel mask or height map is BC4; a tangent-space
//! normal map is BC5, its X and Y stored and Z rebuilt where it is sampled.
//!
//! The values are data, not premultiplied color: every value counts alike
//! and none is pinned to zero. The encoder tries eight levels spread over
//! the block's range and six over the range of its values short of 0 and
//! 255 (which that mode holds exactly), refits the better one's endpoints by
//! least squares against the levels its values picked, and with `Thorough`
//! searches the endpoint codes around each fit.

use super::Effort;
use super::alpha::levels;

/// One channel of a block, by texel, as a BC4 block.
pub(super) fn encode(values: &[u8; 16], effort: Effort) -> [u8; 8] {
    let (lo, hi) = values
        .iter()
        .fold((255u8, 0u8), |(l, h), &v| (l.min(v), h.max(v)));
    if lo == hi {
        return [lo, lo, 0, 0, 0, 0, 0, 0];
    }
    let mut best = fit(hi, lo, values);
    let inner = values.iter().filter(|&&v| v != 0 && v != 255);
    let (inner_lo, inner_hi) = inner.fold((255u8, 0u8), |(l, h), &v| (l.min(v), h.max(v)));
    if inner_lo <= inner_hi && (lo == 0 || hi == 255) {
        let six = fit(inner_lo, inner_hi, values);
        if six.error < best.error {
            best = six;
        }
    }
    let (rounds, reach) = match effort {
        Effort::Fast => (1, 1),
        Effort::Thorough => (4, 1),
    };
    for _ in 0..rounds {
        if best.error == 0 {
            break;
        }
        let before = best.error;
        let Some((e0, e1)) = refit(&best, values) else {
            break;
        };
        let eight = best.a0 > best.a1;
        for d0 in -reach..=reach {
            for d1 in -reach..=reach {
                let (p0, p1) = ((e0 + d0).clamp(0, 255) as u8, (e1 + d1).clamp(0, 255) as u8);
                // Keep the refitted mode: eight levels need `a0 > a1`, six
                // `a0 <= a1`.
                let (p0, p1) = if (p0 > p1) == eight {
                    (p0, p1)
                } else {
                    (p1, p0)
                };
                if (p0 > p1) != eight {
                    continue;
                }
                let candidate = fit(p0, p1, values);
                if candidate.error < best.error {
                    best = candidate;
                }
            }
        }
        if best.error >= before {
            break;
        }
    }
    if effort == Effort::Thorough && best.error > 0 {
        // The neighbors of the range's ends, for blocks the fit misjudges.
        let window = |v: u8| v.saturating_sub(3)..=v.saturating_add(3);
        for a0 in window(hi) {
            for a1 in window(lo).filter(|&a1| a1 < a0) {
                let candidate = fit(a0, a1, values);
                if candidate.error < best.error {
                    best = candidate;
                }
            }
        }
    }
    let mut out = [best.a0, best.a1, 0, 0, 0, 0, 0, 0];
    out[2..].copy_from_slice(&best.bits.to_le_bytes()[..6]);
    out
}

/// A block's endpoints, the 3-bit index of each texel from the low bits up,
/// and its squared error.
struct Fit {
    a0: u8,
    a1: u8,
    bits: u64,
    error: u32,
}

/// The block with endpoints `a0` and `a1` whose texels take their nearest
/// level.
fn fit(a0: u8, a1: u8, values: &[u8; 16]) -> Fit {
    let levels = levels(a0, a1);
    let mut bits = 0u64;
    let mut error = 0;
    for (i, &v) in values.iter().enumerate() {
        let mut best = (0, u32::MAX);
        for (k, &l) in levels.iter().enumerate() {
            let e = (i32::from(l) - i32::from(v)).unsigned_abs().pow(2);
            if e < best.1 {
                best = (k, e);
            }
        }
        error += best.1;
        bits |= (best.0 as u64) << (3 * i);
    }
    Fit {
        a0,
        a1,
        bits,
        error,
    }
}

/// The endpoints that fit `values` closest in least squares when each keeps
/// the level `fit` gave it, rounded; `None` when they are not determined.
fn refit(fit: &Fit, values: &[u8; 16]) -> Option<(i32, i32)> {
    let steps = if fit.a0 > fit.a1 { 7.0 } else { 5.0 };
    let (mut aa, mut ab, mut bb, mut av, mut bv) = (0f32, 0f32, 0f32, 0f32, 0f32);
    for (i, &v) in values.iter().enumerate() {
        // The weight of the second endpoint in the texel's level; the six
        // level mode's 0 and 255 lie on neither endpoint.
        let t = match (fit.bits >> (3 * i)) & 7 {
            0 => 0.0,
            1 => 1.0,
            k if fit.a0 <= fit.a1 && k >= 6 => continue,
            k => (k - 1) as f32 / steps,
        };
        let v = f32::from(v);
        aa += (1.0 - t) * (1.0 - t);
        ab += (1.0 - t) * t;
        bb += t * t;
        av += (1.0 - t) * v;
        bv += t * v;
    }
    let det = aa * bb - ab * ab;
    if det.abs() < 1e-6 {
        return None;
    }
    let e0 = ((bb * av - ab * bv) / det).round().clamp(0.0, 255.0) as i32;
    let e1 = ((aa * bv - ab * av) / det).round().clamp(0.0, 255.0) as i32;
    Some((e0, e1))
}

/// `values`, `width × height` texels of `C` channels row by row from the top,
/// as rows of blocks of `C` BC4 blocks each; a partial block at an edge
/// repeats the edge texels. Block rows spread over the machine's threads.
pub(super) fn encode_image<const C: usize>(
    width: u32,
    height: u32,
    values: &[[u8; C]],
    effort: Effort,
) -> Vec<u8> {
    assert_eq!(
        values.len(),
        width as usize * height as usize,
        "texel count"
    );
    let (w, h) = (width as usize, height as usize);
    let blocks_x = w.div_ceil(4);
    let row_bytes = blocks_x * 8 * C;
    let mut out = vec![0u8; row_bytes * h.div_ceil(4)];
    if out.is_empty() {
        return out;
    }
    let encode_row = |by: usize, row: &mut [u8]| {
        for (bx, block) in row.chunks_exact_mut(8 * C).enumerate() {
            for c in 0..C {
                let channel: [u8; 16] = std::array::from_fn(|i| {
                    let x = (bx * 4 + i % 4).min(w - 1);
                    let y = (by * 4 + i / 4).min(h - 1);
                    values[y * w + x][c]
                });
                block[c * 8..c * 8 + 8].copy_from_slice(&encode(&channel, effort));
            }
        }
    };
    let rows = out.len() / row_bytes;
    let threads = std::thread::available_parallelism().map_or(1, usize::from);
    // Thread start-up costs more than a few hundred blocks take.
    if threads <= 1 || rows * blocks_x < 1024 {
        for (by, row) in out.chunks_mut(row_bytes).enumerate() {
            encode_row(by, row);
        }
        return out;
    }
    let per = rows.div_ceil(threads);
    std::thread::scope(|scope| {
        for (band, rows) in out.chunks_mut(per * row_bytes).enumerate() {
            let encode_row = &encode_row;
            scope.spawn(move || {
                for (k, row) in rows.chunks_mut(row_bytes).enumerate() {
                    encode_row(band * per + k, row);
                }
            });
        }
    });
    out
}

/// `data`, rows of blocks of `C` BC4 blocks each as [`encode_image`] lays
/// them out, decoded to `width × height` texels of `C` channels; `None` when
/// it is not the size that takes.
pub(super) fn decode_image<const C: usize>(
    width: u32,
    height: u32,
    data: &[u8],
) -> Option<Vec<[u8; C]>> {
    let (w, h) = (width as usize, height as usize);
    let blocks_x = w.div_ceil(4);
    if data.len() != blocks_x.checked_mul(h.div_ceil(4))?.checked_mul(8 * C)? {
        return None;
    }
    let mut out = vec![[0u8; C]; w * h];
    for (i, block) in data.chunks_exact(8 * C).enumerate() {
        let (x0, y0) = (i % blocks_x * 4, i / blocks_x * 4);
        for c in 0..C {
            let values = super::alpha::decode(block[c * 8..c * 8 + 8].try_into().ok()?);
            for (j, v) in values.into_iter().enumerate() {
                let (x, y) = (x0 + j % 4, y0 + j / 4);
                if x < w && y < h {
                    out[y * w + x][c] = v;
                }
            }
        }
    }
    Some(out)
}
