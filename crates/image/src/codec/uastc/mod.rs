//! UASTC: Basis Universal's 4×4 block format, 16 bytes a block, made to be
//! turned at load into whatever the device samples. A block is one of 19
//! modes, each a subset of 4×4 ASTC with a simpler bit layout, so it turns
//! into ASTC 4×4 losslessly ([`uastc_to_astc`]), into BC7 by a fixed remap
//! of its endpoints and weights ([`uastc_to_bc7`]), and into ETC2 by hints
//! the encoder stored for the work ([`uastc_to_etc2_rgb`],
//! [`uastc_to_etc2_rgba`]); [`decode_uastc`] gives its texels, the fallback
//! for a device that samples none of those.
//!
//! A block's bits run from bit 0 of byte 0 up. They start with a
//! variable-length code naming the mode, then the hints for other formats,
//! the partition and the channel on the second weight plane where the mode
//! has them, the endpoints as an ASTC integer sequence — every trit or quint
//! group first, then each value's low bits — and last the weights as plain
//! bits, each subset's anchor texel (its first in the partition) one bit
//! short with a zero top bit. Endpoints and weights unquantize and mix as
//! ASTC's do, in UNORM16, rounded to the nearest 8-bit value as this crate's
//! ASTC decoder rounds them; mode 8 is one solid color.
//!
//! Every reader takes any 16 bytes: a reserved mode or a partition past the
//! table decodes to the error color, opaque magenta, as ASTC hardware shows
//! an illegal block.

mod astc;
mod bc7;
mod etc;
mod tables;
#[cfg(test)]
pub(crate) mod tests;

use viso_gpu_abi::TextureFormat;

use super::astc::{COLORS, WEIGHTS, interpolate};
use tables::{CODE_BITS, MODE_OF_CODE, PATTERNS2, PATTERNS2_OF_3, PATTERNS3};

/// The solid-color mode.
const SOLID: usize = 8;

/// What an unreadable block decodes to.
const ERROR_COLOR: [u8; 4] = [255, 0, 255, 255];

/// The shape of a mode.
#[derive(Debug, Clone, Copy)]
struct Mode {
    /// Bits a weight; the ASTC weight range they make is `weight_range`.
    weight_bits: u8,
    weight_range: u8,
    /// The ASTC range the endpoint values are quantized to.
    endpoint_range: u8,
    subsets: u8,
    planes: u8,
    /// Channels an endpoint stores: 2 (luminance, alpha), 3 (RGB) or 4.
    channels: u8,
    /// Whether the ETC1 hints include a color bias; the modes that have one
    /// are those whose BC1 hints have a second bit.
    etc1_bias: bool,
}

/// A [`Mode`] in field order.
const fn mode(
    weight_bits: u8,
    weight_range: u8,
    endpoint_range: u8,
    subsets: u8,
    planes: u8,
    channels: u8,
    etc1_bias: bool,
) -> Mode {
    Mode {
        weight_bits,
        weight_range,
        endpoint_range,
        subsets,
        planes,
        channels,
        etc1_bias,
    }
}

/// The 19 modes; mode 8 is the solid color and has none of these fields.
const MODES: [Mode; 19] = [
    mode(4, 8, 19, 1, 1, 3, true),
    mode(2, 2, 20, 1, 1, 3, true),
    mode(3, 5, 8, 2, 1, 3, true),
    mode(2, 2, 7, 3, 1, 3, true),
    mode(2, 2, 12, 2, 1, 3, true),
    mode(3, 5, 20, 1, 1, 3, true),
    mode(2, 2, 18, 1, 2, 3, true),
    mode(2, 2, 12, 2, 1, 3, true),
    mode(0, 0, 0, 0, 0, 4, false),
    mode(2, 2, 8, 2, 1, 4, true),
    mode(4, 8, 13, 1, 1, 4, false),
    mode(2, 2, 13, 1, 2, 4, false),
    mode(3, 5, 19, 1, 1, 4, false),
    mode(1, 0, 20, 1, 2, 4, true),
    mode(2, 2, 20, 1, 1, 4, true),
    mode(4, 8, 20, 1, 1, 2, true),
    mode(2, 2, 20, 2, 1, 2, true),
    mode(2, 2, 20, 1, 2, 2, true),
    mode(5, 11, 11, 1, 1, 3, true),
];

impl Mode {
    /// The endpoint values it stores: two per channel per subset.
    const fn endpoint_count(&self) -> usize {
        self.channels as usize * 2 * self.subsets as usize
    }
}

/// The partitions a mode of more than one subset chooses from.
const fn pattern_count(mode: usize) -> usize {
    match mode {
        3 => PATTERNS3.len(),
        7 => PATTERNS2_OF_3.len(),
        _ if MODES[mode].subsets == 2 => PATTERNS2.len(),
        _ => 1,
    }
}

/// The subset of texel `i` under `pattern` of `mode`.
fn subset_of(mode: usize, pattern: usize, i: usize) -> usize {
    usize::from(match mode {
        3 => PATTERNS3[pattern][i],
        7 => PATTERNS2_OF_3[pattern][i],
        _ if MODES[mode].subsets == 2 => PATTERNS2[pattern][i],
        _ => 0,
    })
}

/// Whether texel `i` is its subset's anchor, the first texel of the subset.
fn is_anchor(mode: usize, pattern: usize, i: usize) -> bool {
    let s = subset_of(mode, pattern, i);
    (0..i).all(|j| subset_of(mode, pattern, j) != s)
}

/// Where a mode's fields lie, in bits from the block's start.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct Layout {
    /// The ETC1 flip, differential and two table fields, 8 bits.
    etc1: u32,
    /// The ETC1 color bias, 5 bits.
    bias: Option<u32>,
    /// The EAC alpha table and multiplier, 8 bits.
    eac: Option<u32>,
    /// The partition and its width.
    pattern: Option<(u32, u32)>,
    /// The channel on the second plane, 2 bits.
    compsel: Option<u32>,
    /// The trit or quint groups of the endpoint values.
    groups: u32,
    /// The endpoint values' low bits.
    endpoints: u32,
    weights: u32,
}

/// The field layout of every mode, computed once.
const LAYOUTS: [Layout; 19] = {
    let mut out = [Layout {
        etc1: 0,
        bias: None,
        eac: None,
        pattern: None,
        compsel: None,
        groups: 0,
        endpoints: 0,
        weights: 0,
    }; 19];
    let mut m = 0;
    while m < 19 {
        if m != SOLID {
            out[m] = layout(m);
        }
        m += 1;
    }
    out
};

/// The field layout of `mode`, a mode other than the solid one.
const fn layout(mode: usize) -> Layout {
    let m = &MODES[mode];
    // The code, then one or two BC1 hint bits.
    let mut at = CODE_BITS[mode] as u32 + 1 + m.etc1_bias as u32;
    let etc1 = at;
    at += 8;
    let bias = if m.etc1_bias {
        at += 5;
        Some(at - 5)
    } else {
        None
    };
    let eac = if mode >= 9 && mode <= 17 {
        at += 8;
        Some(at - 8)
    } else {
        None
    };
    let pattern = if m.subsets > 1 {
        let bits = if mode == 3 { 4 } else { 5 };
        at += bits;
        Some((at - bits, bits))
    } else {
        None
    };
    // The luminance-alpha dual-plane mode always puts alpha on the second
    // plane.
    let compsel = if m.planes == 2 && mode != 17 {
        at += 2;
        Some(at - 2)
    } else {
        None
    };
    let groups = at;
    let (base, bits) = range_shape(m.endpoint_range);
    let n = m.endpoint_count() as u32;
    at += match base {
        3 => n / 5 * 8 + [0, 2, 4, 5, 7][(n % 5) as usize],
        5 => n / 3 * 7 + [0, 3, 5][(n % 3) as usize],
        _ => 0,
    };
    let endpoints = at;
    at += bits * n;
    Layout {
        etc1,
        bias,
        eac,
        pattern,
        compsel,
        groups,
        endpoints,
        weights: at,
    }
}

/// The base of an ASTC range's high digit (1 for none, 3 or 5) and its low
/// bits.
const fn range_shape(range: u8) -> (u32, u32) {
    match range {
        0 => (1, 1),
        1 => (3, 0),
        2 => (1, 2),
        3 => (5, 0),
        4 => (3, 1),
        5 => (1, 3),
        6 => (5, 1),
        7 => (3, 2),
        8 => (1, 4),
        9 => (5, 2),
        10 => (3, 3),
        11 => (1, 5),
        12 => (5, 3),
        13 => (3, 4),
        14 => (1, 6),
        15 => (5, 4),
        16 => (3, 5),
        17 => (1, 7),
        18 => (5, 5),
        19 => (3, 6),
        _ => (1, 8),
    }
}

/// The ETC1 hints of a block: whether its sub-blocks lie side by side
/// (`flip` clear) or one above the other, whether its colors are
/// differential, each sub-block's modifier table and the bias of its
/// colors.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
struct Etc1Hints {
    flip: bool,
    diff: bool,
    tables: [u8; 2],
    bias: u8,
}

/// A block's fields.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
struct Block {
    mode: usize,
    pattern: usize,
    /// The channel the second plane's weights mix.
    compsel: usize,
    /// The endpoint values as ASTC stores them, by subset, channel and end.
    endpoints: [u8; 18],
    /// The weights by texel, a dual-plane mode's two planes interleaved.
    weights: [u8; 32],
    /// The solid mode's color.
    solid: [u8; 4],
    etc1: Etc1Hints,
    /// The EAC alpha table and multiplier.
    eac: (u8, u8),
    /// The solid mode's ETC1 block: differential, table, selector and color.
    solid_etc1: (bool, u8, u8, [u8; 3]),
}

/// The `n` bits of `bits` from bit `at`.
#[inline]
fn field(bits: u128, at: u32, n: u32) -> u32 {
    ((bits >> at) as u32) & ((1u32 << n) - 1)
}

/// `block`'s fields; `None` for the reserved mode or a partition past the
/// table.
fn unpack(block: &[u8; 16]) -> Option<Block> {
    let mode = usize::from(MODE_OF_CODE[usize::from(block[0] & 0x7f)]);
    if mode >= 19 {
        return None;
    }
    let bits = u128::from_le_bytes(*block);
    let mut out = Block {
        mode,
        ..Block::default()
    };
    if mode == SOLID {
        out.solid = std::array::from_fn(|c| field(bits, 5 + 8 * c as u32, 8) as u8);
        out.solid_etc1 = (
            field(bits, 37, 1) == 1,
            field(bits, 38, 3) as u8,
            field(bits, 41, 2) as u8,
            std::array::from_fn(|c| field(bits, 43 + 5 * c as u32, 5) as u8),
        );
        return Some(out);
    }
    let m = &MODES[mode];
    let l = &LAYOUTS[mode];
    let etc1 = field(bits, l.etc1, 8);
    out.etc1 = Etc1Hints {
        flip: etc1 & 1 == 1,
        diff: etc1 >> 1 & 1 == 1,
        tables: [(etc1 >> 2 & 7) as u8, (etc1 >> 5 & 7) as u8],
        bias: l.bias.map_or(0, |at| field(bits, at, 5) as u8),
    };
    if let Some(at) = l.eac {
        let v = field(bits, at, 8);
        out.eac = ((v & 15) as u8, (v >> 4) as u8);
    }
    if let Some((at, n)) = l.pattern {
        out.pattern = field(bits, at, n) as usize;
        if out.pattern >= pattern_count(mode) {
            return None;
        }
    }
    out.compsel = match l.compsel {
        Some(at) => field(bits, at, 2) as usize,
        None if mode == 17 => 3,
        None => 0,
    };
    let (base, low) = range_shape(m.endpoint_range);
    let n = m.endpoint_count();
    let mut digits = [0u32; 18];
    if base > 1 {
        let (group, full, tail): (usize, u32, &[u32]) = if base == 3 {
            (5, 8, &[0, 2, 4, 5, 7])
        } else {
            (3, 7, &[0, 3, 5])
        };
        let mut at = l.groups;
        for chunk in digits[..n].chunks_mut(group) {
            let len = if chunk.len() == group {
                full
            } else {
                tail[chunk.len()]
            };
            let mut code = field(bits, at, len);
            at += len;
            for d in chunk.iter_mut() {
                *d = code % base;
                code /= base;
            }
        }
    }
    for (i, e) in out.endpoints[..n].iter_mut().enumerate() {
        *e = (digits[i] << low | field(bits, l.endpoints + low * i as u32, low)) as u8;
    }
    let planes = usize::from(m.planes);
    let wb = u32::from(m.weight_bits);
    let mut at = l.weights;
    for i in 0..16 {
        let len = wb - u32::from(is_anchor(mode, out.pattern, i));
        for p in 0..planes {
            out.weights[i * planes + p] = field(bits, at, len) as u8;
            at += len;
        }
    }
    Some(out)
}

/// The endpoints of every subset, unquantized, as RGBA: luminance spread to
/// red, green and blue, alpha opaque where the mode has none.
fn endpoint_colors(b: &Block) -> [[[u8; 4]; 2]; 3] {
    let m = &MODES[b.mode];
    let colors = &COLORS[usize::from(m.endpoint_range)];
    let n = usize::from(m.channels);
    let mut out = [[[0u8; 4]; 2]; 3];
    for (s, ends) in out.iter_mut().take(usize::from(m.subsets)).enumerate() {
        for (e, end) in ends.iter_mut().enumerate() {
            let v = |c: usize| colors[usize::from(b.endpoints[(s * n + c) * 2 + e])];
            *end = match n {
                2 => [v(0), v(0), v(0), v(1)],
                3 => [v(0), v(1), v(2), 255],
                _ => [v(0), v(1), v(2), v(3)],
            };
        }
    }
    out
}

/// A block's texels from its fields.
fn texels(b: &Block) -> [[u8; 4]; 16] {
    if b.mode == SOLID {
        return [b.solid; 16];
    }
    let m = &MODES[b.mode];
    let ends = endpoint_colors(b);
    let weights = &WEIGHTS[usize::from(m.weight_range)];
    let planes = usize::from(m.planes);
    // A luminance-alpha mode's second plane mixes alpha; its first mixes the
    // luminance all three color channels share.
    let second = if m.channels == 2 { 3 } else { b.compsel };
    std::array::from_fn(|i| {
        let [e0, e1] = ends[subset_of(b.mode, b.pattern, i)];
        let w0 = u32::from(weights[usize::from(b.weights[i * planes])]);
        let w1 = if planes == 2 {
            u32::from(weights[usize::from(b.weights[i * planes + 1])])
        } else {
            w0
        };
        std::array::from_fn(|c| interpolate(e0[c], e1[c], if c == second { w1 } else { w0 }))
    })
}

/// A UASTC block decoded, row by row; an unreadable one is opaque magenta.
pub fn decode_uastc(block: &[u8; 16]) -> [[u8; 4]; 16] {
    unpack(block).map_or([ERROR_COLOR; 16], |b| texels(&b))
}

/// A UASTC block as the ASTC 4×4 block that decodes to the same texels.
pub fn uastc_to_astc(block: &[u8; 16]) -> [u8; 16] {
    match unpack(block) {
        Some(b) => astc::transcode(&b),
        None => astc::solid(ERROR_COLOR),
    }
}

/// A UASTC block as a BC7 block, its endpoints requantized to the BC7 mode
/// its mode maps to: within a few levels of [`decode_uastc`] per channel.
pub fn uastc_to_bc7(block: &[u8; 16]) -> [u8; 16] {
    match unpack(block) {
        Some(b) => bc7::transcode(&b),
        None => bc7::solid(ERROR_COLOR),
    }
}

/// A UASTC block's color as an ETC1 block, which ETC2 RGB decodes alike:
/// each sub-block's mean color, quantized and biased as the block's hints
/// say, its texels picking the nearest of the hinted table's four shades.
pub fn uastc_to_etc2_rgb(block: &[u8; 16]) -> [u8; 8] {
    match unpack(block) {
        Some(b) => etc::color(&b, &texels(&b)),
        None => etc::solid_color([ERROR_COLOR[0], ERROR_COLOR[1], ERROR_COLOR[2]]),
    }
}

/// A UASTC block as ETC2 RGBA: an EAC alpha block on the hinted table and
/// multiplier, then [`uastc_to_etc2_rgb`]'s color block.
pub fn uastc_to_etc2_rgba(block: &[u8; 16]) -> [u8; 16] {
    let (b, texels) = match unpack(block) {
        Some(b) => {
            let t = texels(&b);
            (b, t)
        }
        None => {
            let b = Block {
                mode: SOLID,
                solid: ERROR_COLOR,
                ..Block::default()
            };
            (b, [ERROR_COLOR; 16])
        }
    };
    let mut out = [0; 16];
    out[..8].copy_from_slice(&etc::alpha(&b, &texels));
    out[8..].copy_from_slice(&etc::color(&b, &texels));
    out
}

/// Whether [`transcode_uastc`] turns UASTC into `format`.
pub const fn transcodes_to(format: TextureFormat) -> bool {
    matches!(
        format.linear(),
        TextureFormat::Astc4x4Unorm
            | TextureFormat::Bc7RgbaUnorm
            | TextureFormat::Etc2Rgb8Unorm
            | TextureFormat::Etc2Rgba8Unorm
            | TextureFormat::Rgba8Unorm
    )
}

/// `data`, the UASTC blocks of a `width × height` image in rows top first,
/// turned into `format`: its blocks, or for `Rgba8Unorm` its texels row by
/// row. `None` when `data` is not that image's blocks or the format is not
/// one [`transcodes_to`] names. A large image spreads over the machine's
/// threads.
pub fn transcode_uastc(
    format: TextureFormat,
    width: u32,
    height: u32,
    data: &[u8],
) -> Option<Vec<u8>> {
    let (w, h) = (width as usize, height as usize);
    let (bx, by) = (w.div_ceil(4), h.div_ceil(4));
    if !transcodes_to(format) || data.len() != bx.checked_mul(by)?.checked_mul(16)? {
        return None;
    }
    let format = format.linear();
    let out_block = match format {
        TextureFormat::Etc2Rgb8Unorm => 8,
        TextureFormat::Rgba8Unorm => 0,
        _ => 16,
    };
    let rgba = format == TextureFormat::Rgba8Unorm;
    // Output bytes per row of blocks.
    let row_bytes = if rgba { w * 4 * 4 } else { bx * out_block };
    let total = if rgba { w * h * 4 } else { bx * by * out_block };
    let mut out = vec![0u8; total];
    if total == 0 {
        return Some(out);
    }
    let work = |row: usize, dst: &mut [u8]| {
        let src = &data[row * bx * 16..(row + 1) * bx * 16];
        for (x, block) in src.as_chunks::<16>().0.iter().enumerate() {
            match format {
                TextureFormat::Astc4x4Unorm => {
                    dst[x * 16..x * 16 + 16].copy_from_slice(&uastc_to_astc(block));
                }
                TextureFormat::Bc7RgbaUnorm => {
                    dst[x * 16..x * 16 + 16].copy_from_slice(&uastc_to_bc7(block));
                }
                TextureFormat::Etc2Rgb8Unorm => {
                    dst[x * 8..x * 8 + 8].copy_from_slice(&uastc_to_etc2_rgb(block));
                }
                TextureFormat::Etc2Rgba8Unorm => {
                    dst[x * 16..x * 16 + 16].copy_from_slice(&uastc_to_etc2_rgba(block));
                }
                _ => {
                    let texels = decode_uastc(block);
                    let rows = dst.len() / (w * 4);
                    for ty in 0..rows.min(4) {
                        for tx in 0..4 {
                            let px = x * 4 + tx;
                            if px < w {
                                let at = (ty * w + px) * 4;
                                dst[at..at + 4].copy_from_slice(&texels[ty * 4 + tx]);
                            }
                        }
                    }
                }
            }
        }
    };
    let threads = std::thread::available_parallelism().map_or(1, usize::from);
    // Spawning costs more than a few thousand blocks take.
    if threads <= 1 || bx * by < 4096 {
        for (row, dst) in out.chunks_mut(row_bytes).enumerate() {
            work(row, dst);
        }
        return Some(out);
    }
    let per = by.div_ceil(threads);
    std::thread::scope(|scope| {
        for (band, dst) in out.chunks_mut(per * row_bytes).enumerate() {
            let work = &work;
            scope.spawn(move || {
                for (k, dst) in dst.chunks_mut(row_bytes).enumerate() {
                    work(band * per + k, dst);
                }
            });
        }
    });
    Some(out)
}
