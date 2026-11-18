//! UASTC to BC7: each UASTC mode has a BC7 mode whose partitions include its
//! own, so a block turns over without touching its texels. The subsets map
//! across by the shared partition, the endpoints are unquantized and
//! requantized to the BC7 mode's precision — choosing p-bits by the least
//! error where the mode has them — and the weights carry over, remapped by a
//! table where the index widths differ. A dual-plane block's second channel
//! rotates into alpha. A solid block takes the mode 6 endpoints that hit its
//! color exactly where some do, else mode 5's nearest.

use std::sync::OnceLock;

use super::tables::{PARTITIONS2, PARTITIONS2_OF_3, PARTITIONS3, SUBSET_ORDERS};
use super::{Block, MODES, SOLID, endpoint_colors};
use crate::codec::bc::{Bc7Block, pack_bc7, settle_anchors};

/// The BC7 mode of each UASTC mode; the solid mode chooses 5 or 6.
const BC7_MODE: [usize; 19] = [6, 3, 1, 2, 3, 6, 5, 2, 6, 7, 6, 5, 6, 5, 6, 6, 7, 5, 6];

/// Color bits per endpoint channel of the BC7 modes, without p-bits.
const COLOR_BITS: [u32; 8] = [4, 6, 5, 7, 5, 7, 7, 5];

/// `e0` and `e1` mixed at weight `w` of 64, as BC7 mixes.
fn mix(e0: u32, e1: u32, w: u32) -> u32 {
    (e0 * (64 - w) + e1 * w + 32) >> 6
}

/// A `bits`-bit value widened to 8 by replicating its top bits.
fn widen(v: u32, bits: u32) -> u32 {
    let v = v << (8 - bits);
    v | v >> bits
}

/// For each 8-bit value, the endpoint codes a solid block takes: mode 6's
/// (7 bits, a texel at weight 21 of 64) under each p-bit with the squared
/// error left, and mode 5's (7 bits widened, the same weight).
struct SolidCodes {
    mode6: [[(u8, u8, u16); 2]; 256],
    mode5: [(u8, u8); 256],
}

fn solid_codes() -> &'static SolidCodes {
    static CODES: OnceLock<SolidCodes> = OnceLock::new();
    CODES.get_or_init(|| {
        let mut t = SolidCodes {
            mode6: [[(0, 0, u16::MAX); 2]; 256],
            mode5: [(0, 0); 256],
        };
        let mut five = [u16::MAX; 256];
        for lo in 0..128u32 {
            for hi in 0..128u32 {
                for p in 0..2 {
                    let v = mix(lo << 1 | p, hi << 1 | p, 21) as usize;
                    let slot = &mut t.mode6[v][p as usize];
                    if slot.2 != 0 {
                        *slot = (lo as u8, hi as u8, 0);
                    }
                }
                let v = mix(widen(lo, 7), widen(hi, 7), 21) as usize;
                if five[v] != 0 {
                    five[v] = 0;
                    t.mode5[v] = (lo as u8, hi as u8);
                }
            }
        }
        // A value no pair hits takes the nearest pair that hits one.
        for p in 0..2 {
            for v in 0..256usize {
                if t.mode6[v][p].2 == 0 {
                    continue;
                }
                let near = (0..256usize)
                    .filter(|&u| t.mode6[u][p].2 == 0)
                    .min_by_key(|&u| u.abs_diff(v))
                    .expect("some value is hit");
                let d = near.abs_diff(v) as u16;
                t.mode6[v][p] = (t.mode6[near][p].0, t.mode6[near][p].1, d * d);
            }
        }
        for v in 0..256usize {
            if five[v] != 0 {
                let near = (0..256usize)
                    .filter(|&u| five[u] == 0)
                    .min_by_key(|&u| u.abs_diff(v))
                    .expect("some value is hit");
                t.mode5[v] = t.mode5[near];
            }
        }
        t
    })
}

/// A solid block of `color` as BC7.
pub(super) fn solid(color: [u8; 4]) -> [u8; 16] {
    let t = solid_codes();
    let error = |p: usize| -> u32 {
        color
            .iter()
            .map(|&c| u32::from(t.mode6[usize::from(c)][p].2))
            .sum()
    };
    let (e0, e1) = (error(0), error(1));
    let mut b = Bc7Block::default();
    if e0 > 0 && e1 > 0 {
        b.mode = 5;
        for (c, &v) in color.iter().enumerate().take(3) {
            let (lo, hi) = t.mode5[usize::from(v)];
            b.endpoints[0][0][c] = lo;
            b.endpoints[0][1][c] = hi;
        }
        b.endpoints[0][0][3] = color[3];
        b.endpoints[0][1][3] = color[3];
        b.indices[0] = [1; 16];
    } else {
        let p = usize::from(e1 < e0);
        b.mode = 6;
        for (c, &v) in color.iter().enumerate() {
            let (lo, hi, _) = t.mode6[usize::from(v)][p];
            b.endpoints[0][0][c] = lo;
            b.endpoints[0][1][c] = hi;
        }
        b.pbits[0] = [p as u8; 2];
        b.indices[0] = [5; 16];
    }
    settle_anchors(&mut b);
    pack_bc7(&b)
}

/// The endpoint pair `xl`, `xh` (channels in `0..=1`) as codes of
/// `bits` bits and a p-bit each, the p-bit chosen per endpoint for the least
/// error over the first `channels` channels. An endpoint whose alpha is
/// exactly one keeps p-bit 1, so opaque stays 255.
fn unique_pbits(channels: usize, bits: u32, xl: [f32; 4], xh: [f32; 4]) -> ([[u8; 4]; 2], [u8; 2]) {
    let total = bits + 1;
    let scale = ((1 << total) - 1) as f32;
    let top = (1i32 << total) - 1;
    let opaque = [channels == 4 && xl[3] >= 1.0, channels == 4 && xh[3] >= 1.0];
    let mut best = [f32::MAX; 2];
    let mut codes = [[0u8; 4]; 2];
    let mut pbits = [0u8; 2];
    for p in 0..2i32 {
        for (e, x) in [xl, xh].iter().enumerate() {
            let q: [i32; 4] = std::array::from_fn(|c| {
                ((((x[c] * scale - p as f32) / 2.0 + 0.5) as i32) * 2 + p).clamp(p, top - 1 + p)
            });
            let error: f32 = (0..channels)
                .map(|c| (widen(q[c] as u32, total) as f32 - x[c] * 255.0).powi(2))
                .sum();
            if error < best[e] && (p == 1 || !opaque[e]) {
                best[e] = error;
                pbits[e] = p as u8;
                codes[e] = q.map(|v| (v >> 1) as u8);
            }
        }
    }
    (codes, pbits)
}

/// The endpoint pair `xl`, `xh` as codes of `bits` bits under one shared
/// p-bit, chosen for the least error over RGB.
fn shared_pbit(bits: u32, xl: [f32; 4], xh: [f32; 4]) -> ([[u8; 4]; 2], u8) {
    let total = bits + 1;
    let scale = ((1 << total) - 1) as f32;
    let top = (1i32 << total) - 1;
    let mut best = f32::MAX;
    let mut out = ([[0u8; 4]; 2], 0);
    for p in 0..2i32 {
        let quantize = |x: &[f32; 4]| -> [i32; 4] {
            std::array::from_fn(|c| {
                ((((x[c] * scale - p as f32) / 2.0 + 0.5) as i32) * 2 + p).clamp(p, top - 1 + p)
            })
        };
        let (ql, qh) = (quantize(&xl), quantize(&xh));
        let error: f32 = (0..3)
            .map(|c| {
                (widen(ql[c] as u32, total) as f32 / 255.0 - xl[c]).powi(2)
                    + (widen(qh[c] as u32, total) as f32 / 255.0 - xh[c]).powi(2)
            })
            .sum();
        if error < best {
            best = error;
            out = (
                [ql.map(|v| (v >> 1) as u8), qh.map(|v| (v >> 1) as u8)],
                p as u8,
            );
        }
    }
    out
}

/// A UASTC weight as the BC7 index of the mode it maps to.
fn bc7_index(mode: usize, w: u8) -> u8 {
    const ONE_TO_TWO: [u8; 2] = [0, 3];
    const TWO_TO_FOUR: [u8; 4] = [0, 5, 10, 15];
    const THREE_TO_FOUR: [u8; 8] = [0, 2, 4, 6, 9, 11, 13, 15];
    const FIVE_TO_FOUR: [u8; 32] = [
        0, 0, 1, 1, 2, 2, 3, 3, 4, 4, 5, 5, 6, 6, 6, 7, 8, 9, 9, 9, 10, 10, 11, 11, 12, 12, 13, 13,
        14, 14, 15, 15,
    ];
    let w = usize::from(w);
    match mode {
        13 => ONE_TO_TWO[w & 1],
        14 => TWO_TO_FOUR[w & 3],
        5 | 12 => THREE_TO_FOUR[w & 7],
        18 => FIVE_TO_FOUR[w & 31],
        _ => w as u8,
    }
}

/// The UASTC subset of BC7 subset `p` of a mode 7 block, by the merge `k`
/// its partition names.
fn merged_subset(p: usize, k: u8) -> usize {
    let mut s = match k >> 1 {
        0 => usize::from(p > 1),
        1 => usize::from(p != 0),
        _ => usize::from(p == 1),
    };
    if k & 1 == 1 {
        s = 1 - s;
    }
    s
}

/// `b`, a readable UASTC block, as BC7.
pub(super) fn transcode(b: &Block) -> [u8; 16] {
    if b.mode == SOLID {
        return solid(b.solid);
    }
    let m = &MODES[b.mode];
    let bm = BC7_MODE[b.mode];
    let planes = usize::from(m.planes);
    let ends = endpoint_colors(b);
    let mut out = Bc7Block {
        mode: bm,
        ..Bc7Block::default()
    };
    // The UASTC subset of each BC7 subset.
    let mut map = [0usize, 1, 2];
    match b.mode {
        1 => map = [0; 3],
        2 | 4 | 9 | 16 => {
            let (partition, _, invert) = PARTITIONS2[b.pattern];
            out.partition = usize::from(partition);
            if invert {
                map = [1, 0, 0];
            }
        }
        3 => {
            let (partition, _, order) = PARTITIONS3[b.pattern];
            out.partition = usize::from(partition);
            for (astc, &bc7) in SUBSET_ORDERS[usize::from(order)].iter().enumerate() {
                map[usize::from(bc7)] = astc;
            }
        }
        7 => {
            let (partition, _, k) = PARTITIONS2_OF_3[b.pattern];
            out.partition = usize::from(partition);
            for (p, s) in map.iter_mut().enumerate() {
                *s = merged_subset(p, k);
            }
        }
        _ => {}
    }
    let subsets = match bm {
        1 | 3 | 7 => 2,
        2 => 3,
        _ => 1,
    };
    let normalized = |c: [u8; 4]| c.map(|v| f32::from(v) / 255.0);
    let scale = |v: u8, bits: u32| ((u32::from(v) * ((1 << bits) - 1) + 127) / 255) as u8;
    // Modes 1 and 3 store no alpha; elsewhere alpha counts in the p-bits.
    let channels = if bm == 1 || bm == 3 { 3 } else { 4 };
    for k in 0..subsets {
        let [lo, hi] = ends[map[k]];
        match bm {
            6 | 3 | 7 => {
                let (codes, pbits) =
                    unique_pbits(channels, COLOR_BITS[bm], normalized(lo), normalized(hi));
                out.endpoints[k] = codes;
                out.pbits[k] = pbits;
            }
            1 => {
                let (codes, p) = shared_pbit(COLOR_BITS[bm], normalized(lo), normalized(hi));
                out.endpoints[k] = codes;
                out.pbits[k] = [p; 2];
            }
            2 => {
                for (e, end) in [lo, hi].iter().enumerate() {
                    for (c, &v) in end.iter().enumerate().take(3) {
                        out.endpoints[k][e][c] = scale(v, 5);
                    }
                }
            }
            _ => {
                // Mode 5: the second plane's channel rotates into alpha.
                let (mut lo, mut hi) = (lo, hi);
                let rotation = if planes == 2 && b.compsel < 3 {
                    b.compsel + 1
                } else {
                    0
                };
                if rotation > 0 {
                    lo.swap(rotation - 1, 3);
                    hi.swap(rotation - 1, 3);
                }
                out.rotation = rotation as u32;
                for (e, end) in [lo, hi].iter().enumerate() {
                    for (c, &v) in end.iter().enumerate().take(3) {
                        out.endpoints[k][e][c] = scale(v, 7);
                    }
                    out.endpoints[k][e][3] = end[3];
                }
            }
        }
    }
    for i in 0..16 {
        out.indices[0][i] = bc7_index(b.mode, b.weights[i * planes]);
        if bm == 5 {
            out.indices[1][i] = if planes == 2 {
                bc7_index(b.mode, b.weights[i * planes + 1])
            } else {
                out.indices[0][i]
            };
        }
    }
    settle_anchors(&mut out);
    pack_bc7(&out)
}
