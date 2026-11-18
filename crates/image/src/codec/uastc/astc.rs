//! UASTC to ASTC 4×4, losslessly: every mode is an ASTC block with direct
//! endpoints (luminance-alpha, RGB or RGBA) on a 4×4 weight grid, its
//! partition named by the ASTC seed of the shared pattern. The one rewrite
//! is ASTC's blue contraction, which an RGB or RGBA endpoint pair takes when
//! its second color sums lower than its first: such a subset swaps its
//! endpoints and inverts its weights, which mixes the same texels.

use super::tables::{PARTITIONS2, PARTITIONS2_OF_3, PARTITIONS3};
use super::{Block, MODES, SOLID, subset_of};
use crate::codec::astc::{COLORS, encode_sequence};

/// A void-extent block of `color`, extent unbounded.
pub(super) fn solid(color: [u8; 4]) -> [u8; 16] {
    // The void-extent marker, LDR, then the extent's four coordinates all
    // ones.
    let mut bits: u128 = 0x1fc | 0b11 << 10 | ((1u128 << 52) - 1) << 12;
    for (c, &v) in color.iter().enumerate() {
        bits |= u128::from(u16::from(v) * 257) << (64 + 16 * c);
    }
    bits.to_le_bytes()
}

/// `b`, a readable UASTC block, as ASTC.
pub(super) fn transcode(b: &Block) -> [u8; 16] {
    if b.mode == SOLID {
        return solid(b.solid);
    }
    let m = &MODES[b.mode];
    let channels = usize::from(m.channels);
    let subsets = usize::from(m.subsets);
    let planes = usize::from(m.planes);
    let n = m.endpoint_count();
    let mut endpoints = b.endpoints;
    let mut weights = b.weights;
    if channels >= 3 {
        let colors = &COLORS[usize::from(m.endpoint_range)];
        let top = (1u8 << m.weight_bits) - 1;
        for s in 0..subsets {
            let e = &mut endpoints[s * channels * 2..(s + 1) * channels * 2];
            let sum = |end: usize| -> u32 {
                (0..3)
                    .map(|c| u32::from(colors[usize::from(e[c * 2 + end])]))
                    .sum()
            };
            if sum(1) < sum(0) {
                for c in 0..channels {
                    e.swap(c * 2, c * 2 + 1);
                }
                for i in (0..16).filter(|&i| subset_of(b.mode, b.pattern, i) == s) {
                    for p in 0..planes {
                        weights[i * planes + p] = top - weights[i * planes + p];
                    }
                }
            }
        }
    }
    let seed = match b.mode {
        3 => PARTITIONS3[b.pattern].1,
        7 => PARTITIONS2_OF_3[b.pattern].1,
        _ if subsets == 2 => PARTITIONS2[b.pattern].1,
        _ => 0,
    };
    // Endpoint modes 4, 8 and 12: direct luminance-alpha, RGB and RGBA.
    let cem = match channels {
        2 => 4u32,
        3 => 8,
        _ => 12,
    };
    // The 4×4 grid's block mode: the weight range's precision and its index
    // within it split over bits 4, 1 and 0.
    let range = u32::from(m.weight_range);
    let (high, rho) = if range < 6 {
        (0, range + 2)
    } else {
        (1, range - 4)
    };
    let dual = u32::from(planes == 2);
    let block_mode =
        dual << 10 | high << 9 | 2 << 5 | (rho & 1) << 4 | (rho >> 2 & 1) << 1 | (rho >> 1 & 1);
    let mut bits = u128::from(block_mode) | u128::from(subsets as u32 - 1) << 11;
    let color_start = if subsets == 1 {
        bits |= u128::from(cem) << 13;
        17
    } else {
        // One endpoint mode for every partition.
        bits |= u128::from(seed) << 13 | u128::from(cem << 2) << 23;
        29
    };
    bits |= encode_sequence(&endpoints[..n], usize::from(m.endpoint_range)) << color_start;
    let count = 16 * planes;
    let weight_bits = count as u32 * u32::from(m.weight_bits);
    bits |= encode_sequence(&weights[..count], usize::from(m.weight_range)).reverse_bits();
    if planes == 2 {
        bits |= (b.compsel as u128 & 3) << (128 - weight_bits - 2);
    }
    bits.to_le_bytes()
}
