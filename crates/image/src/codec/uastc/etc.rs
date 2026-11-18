//! UASTC to ETC2 by the hints its encoder stored: which way the ETC1
//! sub-blocks split, whether their colors are differential, each one's
//! modifier table and a bias on its color, and for alpha the EAC table and
//! multiplier. The colors are each sub-block's mean, quantized and biased;
//! the texels then pick the nearest of their sub-block's four shades, so the
//! work per block is a mean and a nearest search, no search over modes. The
//! word is always an individual or a differential one whose second color
//! stays in range, which ETC2 decodes as ETC1 does.

use super::{Block, MODES, SOLID};

/// The small and large modifier of each ETC1 table.
const MODIFIERS: [[i32; 2]; 8] = [
    [2, 8],
    [5, 17],
    [9, 29],
    [13, 42],
    [18, 60],
    [24, 80],
    [33, 106],
    [47, 183],
];

/// The EAC modifier tables.
const ALPHA_MODIFIERS: [[i32; 8]; 16] = [
    [-3, -6, -9, -15, 2, 5, 8, 14],
    [-3, -7, -10, -13, 2, 6, 9, 12],
    [-2, -5, -8, -13, 1, 4, 7, 12],
    [-2, -4, -6, -13, 1, 3, 5, 12],
    [-3, -6, -8, -12, 2, 5, 7, 11],
    [-3, -7, -9, -11, 2, 6, 8, 10],
    [-4, -7, -8, -11, 3, 6, 7, 10],
    [-3, -5, -8, -11, 2, 4, 7, 10],
    [-2, -6, -8, -10, 1, 5, 7, 9],
    [-2, -5, -8, -10, 1, 4, 7, 9],
    [-2, -4, -8, -10, 1, 3, 7, 9],
    [-2, -5, -7, -10, 1, 4, 6, 9],
    [-3, -4, -7, -10, 2, 3, 6, 9],
    [-1, -2, -3, -10, 0, 1, 2, 9],
    [-4, -6, -8, -9, 3, 5, 7, 8],
    [-3, -5, -7, -9, 2, 4, 6, 8],
];

/// The bias a mode without the field takes: none on any channel.
const NO_BIAS: u8 = 13;

/// The 5-bit or 4-bit sub-block color `color` (each channel at most `limit`)
/// moved by `bias` for sub-block `subblock`, as the encoder chose it.
fn apply_bias(color: [i32; 3], bias: u8, limit: i32, subblock: usize) -> [i32; 3] {
    let first = subblock == 0;
    std::array::from_fn(|c| {
        let only = |channel: usize, delta: i32| if c == channel { delta } else { 0 };
        let delta = match bias {
            2 if first => only(0, -1),
            5 if first => only(1, -1),
            6 if first => only(2, -1),
            7 if first => only(0, 1),
            11 if first => only(1, 1),
            15 if first => only(2, 1),
            2 | 5 | 6 | 7 | 11 | 15 => 0,
            18 if !first => only(0, -1),
            19 if !first => only(1, -1),
            20 if !first => only(2, -1),
            21 if !first => only(0, 1),
            24 if !first => only(1, 1),
            8 if !first => only(2, 1),
            18 | 19 | 20 | 21 | 24 | 8 => 0,
            10 => -2,
            27 => i32::from(!first) - 1,
            28 if first => 1,
            28 => -1,
            29 => i32::from(!first),
            30 => -i32::from(!first),
            31 => i32::from(first),
            _ => (i32::from(bias) / [1, 3, 9][c]) % 3 - 1,
        };
        let v = color[c];
        if v == 0 {
            if delta == -2 { 3 } else { delta + 1 }
        } else if v == limit {
            v + delta - 1
        } else {
            let moved = v + delta;
            if (0..=limit).contains(&moved) {
                moved
            } else {
                v - 2 * delta
            }
        }
        .clamp(0, limit)
    })
}

/// Whether texel `i` (row by row) lies in the second sub-block.
pub(super) fn second(flip: bool, i: usize) -> bool {
    if flip { i >= 8 } else { i % 4 >= 2 }
}

/// A `bits`-bit color channel widened to 8 bits.
fn widen(v: i32, bits: u32) -> i32 {
    (v << (8 - bits)) | (v >> (2 * bits - 8))
}

/// The ETC1 word of `head` — its colors, tables, differential and flip
/// bits — and the 2-bit index of each texel, row by row; big-endian.
fn word(head: u32, index: &[u8; 16]) -> [u8; 8] {
    let (mut msb, mut lsb) = (0u32, 0u32);
    for (i, &k) in index.iter().enumerate() {
        // Texels run down each column inside the word.
        let at = (i % 4) * 4 + i / 4;
        msb |= u32::from(k >> 1) << at;
        lsb |= u32::from(k & 1) << at;
    }
    let mut out = [0u8; 8];
    out[..4].copy_from_slice(&head.to_be_bytes());
    out[4..].copy_from_slice(&((msb << 16) | lsb).to_be_bytes());
    out
}

/// A solid block's color as a differential ETC1 word: every texel the same
/// shade of the base color nearest it.
pub(super) fn solid_color(rgb: [u8; 3]) -> [u8; 8] {
    let base = rgb.map(|c| (i32::from(c) * 31 + 127) / 255);
    let mut head = 0b10u32;
    for (c, &v) in base.iter().enumerate() {
        head |= (v as u32) << (27 - 8 * c);
    }
    let shade = base.map(|v| widen(v, 5));
    // Table 0 at its small step toward the color.
    let up = (0..3).map(|c| i32::from(rgb[c]) - shade[c]).sum::<i32>() >= 0;
    let k = if up { 0 } else { 2 };
    word(head, &[k; 16])
}

/// A block's color as an ETC1 word, by its hints; `texels` its decoded
/// texels.
pub(super) fn color(b: &Block, texels: &[[u8; 4]; 16]) -> [u8; 8] {
    if b.mode == SOLID {
        let (diff, table, selector, rgb) = b.solid_etc1;
        let mut head = u32::from(table) << 5 | u32::from(table) << 2 | u32::from(diff) << 1;
        for (c, &v) in rgb.iter().enumerate() {
            let v = u32::from(v);
            head |= if diff {
                v << 3
            } else {
                (v & 15) << 4 | (v & 15)
            } << (24 - 8 * c);
        }
        // The hinted selector counts the shades from the darkest.
        let k = [3, 2, 0, 1][usize::from(selector & 3)];
        return word(head, &[k; 16]);
    }
    let hints = b.etc1;
    let (flip, diff) = (hints.flip, hints.diff);
    let limit = if diff { 31 } else { 15 };
    let bias = if MODES[b.mode].etc1_bias {
        hints.bias
    } else {
        NO_BIAS
    };
    let mut sums = [[0u32; 3]; 2];
    for (i, t) in texels.iter().enumerate() {
        let s = usize::from(second(flip, i));
        for c in 0..3 {
            sums[s][c] += u32::from(t[c]);
        }
    }
    let mut colors = [[0i32; 3]; 2];
    for s in 0..2 {
        let q = sums[s].map(|v| ((v * limit as u32 + 1020) / (8 * 255)) as i32);
        colors[s] = apply_bias(q, bias, limit, s);
    }
    let mut head = u32::from(hints.tables[0]) << 5
        | u32::from(hints.tables[1]) << 2
        | u32::from(diff) << 1
        | u32::from(flip);
    let bits = if diff { 5 } else { 4 };
    if diff {
        let [base, other] = &mut colors;
        for (c, (&a, b)) in base.iter().zip(other.iter_mut()).enumerate() {
            let d = (*b - a).clamp(-4, 3);
            *b = a + d;
            head |= ((a as u32) << 3 | (d & 7) as u32) << (24 - 8 * c);
        }
    } else {
        for (c, (&a, &b)) in colors[0].iter().zip(&colors[1]).enumerate() {
            head |= ((a as u32) << 4 | b as u32) << (24 - 8 * c);
        }
    }
    let shades: [[[i32; 3]; 4]; 2] = std::array::from_fn(|s| {
        let base = colors[s].map(|v| widen(v, bits));
        let [small, large] = MODIFIERS[usize::from(hints.tables[s])];
        [small, large, -small, -large].map(|m| base.map(|v| (v + m).clamp(0, 255)))
    });
    let index: [u8; 16] = std::array::from_fn(|i| {
        let t = texels[i];
        let shades = &shades[usize::from(second(flip, i))];
        let mut best = (0, i32::MAX);
        for (k, shade) in shades.iter().enumerate() {
            let e: i32 = (0..3).map(|c| (shade[c] - i32::from(t[c])).pow(2)).sum();
            if e < best.1 {
                best = (k as u8, e);
            }
        }
        best.0
    });
    word(head, &index)
}

/// A block's alpha as an EAC block, by its hints: the hinted table and
/// multiplier, the base centring them on the block's range, each texel the
/// nearest level. A flat alpha — an opaque mode's, a solid block's — is
/// exact.
pub(super) fn alpha(b: &Block, texels: &[[u8; 4]; 16]) -> [u8; 8] {
    let (lo, hi) = texels
        .iter()
        .fold((255u8, 0u8), |(l, h), t| (l.min(t[3]), h.max(t[3])));
    if lo == hi {
        // Table 13's index 4 adds nothing: every texel the base.
        let mut out = [lo, 1 << 4 | 13, 0, 0, 0, 0, 0, 0];
        let index = (0..16).fold(0u64, |acc, _| acc << 3 | 4);
        out[2..].copy_from_slice(&index.to_be_bytes()[2..]);
        return out;
    }
    let (table, multiplier) = b.eac;
    let multiplier = i32::from(multiplier.max(1));
    let row = &ALPHA_MODIFIERS[usize::from(table)];
    let (least, most) = (row[3], row[7]);
    let t = -least as f32 / (most - least) as f32;
    let base = (f32::from(lo) + (f32::from(hi) - f32::from(lo)) * t).round() as i32;
    let base = base.clamp(0, 255);
    let levels = row.map(|m| (base + m * multiplier).clamp(0, 255));
    let mut index = 0u64;
    // Texels run down each column, the first in the top bits.
    for x in 0..4 {
        for y in 0..4 {
            let a = i32::from(texels[y * 4 + x][3]);
            let mut best = (0u64, i32::MAX);
            for (k, &l) in levels.iter().enumerate() {
                let e = (l - a).abs();
                if e < best.1 {
                    best = (k as u64, e);
                }
            }
            index = index << 3 | best.0;
        }
    }
    let mut out = [
        base as u8,
        (multiplier as u8) << 4 | table,
        0,
        0,
        0,
        0,
        0,
        0,
    ];
    out[2..].copy_from_slice(&index.to_be_bytes()[2..]);
    out
}
