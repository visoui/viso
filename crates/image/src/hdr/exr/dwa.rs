//! DWAA and DWAB chunks: lossy DCT coding of color channels, run-length
//! coding of alpha, deflate for the rest.
//!
//! A chunk starts with eleven little-endian 64-bit counts — version, the
//! sizes of its four parts and their element counts, how the AC part is
//! coded — then, from version 2, the rules that sorted its channels into
//! schemes by name suffix and type. Its parts follow: the deflated
//! channels the rules left alone, the Huffman-coded or deflated AC
//! coefficients, the deflated and predicted DC coefficients, the deflated
//! run-length coded bytes.
//!
//! A lossy channel is 8 × 8 blocks of half-float DCT coefficients in
//! zig-zag order, zero runs packed; three of one layer named R, G and B
//! were transformed to Y'CbCr first. Its values were stored through a
//! perceptual curve and read back through its inverse, unless it is marked
//! perceptually linear.

use std::sync::OnceLock;

use super::header::Sample;
use super::{Layout, Scratch, bad, huffman, rle, zip};
use crate::hdr::{f16_to_f32, f32_to_f16, fused};
use crate::raster::AssetError;

/// How a channel is stored.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Scheme {
    Deflate,
    Lossy,
    Rle,
}

/// A rule sorting channels: those whose name ends in `suffix` (after the
/// last dot) and whose type is `sample` are stored with `scheme`; a lossy
/// one with a `csc` slot joins the R, G or B of a color transform.
#[derive(Clone, Debug)]
struct Rule {
    suffix: String,
    scheme: Scheme,
    sample: Sample,
    csc: Option<usize>,
    any_case: bool,
}

impl Rule {
    fn matches(&self, suffix: &str, sample: Sample) -> bool {
        sample == self.sample
            && if self.any_case {
                suffix.eq_ignore_ascii_case(&self.suffix)
            } else {
                suffix == self.suffix
            }
    }
}

/// The rules a chunk before version 2 was written with: by names alone,
/// in either case.
fn legacy_rules() -> Vec<Rule> {
    let mut rules = Vec::new();
    let color = [
        ("r", Some(0)),
        ("red", Some(0)),
        ("g", Some(1)),
        ("grn", Some(1)),
        ("green", Some(1)),
        ("b", Some(2)),
        ("blu", Some(2)),
        ("blue", Some(2)),
        ("y", None),
        ("by", None),
        ("ry", None),
    ];
    for (suffix, csc) in color {
        for sample in [Sample::Half, Sample::Float] {
            rules.push(Rule {
                suffix: suffix.to_owned(),
                scheme: Scheme::Lossy,
                sample,
                csc,
                any_case: true,
            });
        }
    }
    for sample in [Sample::Uint, Sample::Half, Sample::Float] {
        rules.push(Rule {
            suffix: "a".to_owned(),
            scheme: Scheme::Rle,
            sample,
            csc: None,
            any_case: true,
        });
    }
    rules
}

/// The rules stored in a chunk: each a NUL-terminated suffix, a byte of
/// slot, scheme and case, and a byte of type.
fn read_rules(mut data: &[u8]) -> Result<Vec<Rule>, AssetError> {
    let broken = || bad("has broken DWA channel rules");
    let mut rules = Vec::new();
    while !data.is_empty() {
        if data.len() <= 3 {
            return Err(broken());
        }
        let len = data
            .iter()
            .take(129)
            .position(|&b| b == 0)
            .filter(|&len| len <= data.len() - 3)
            .ok_or_else(broken)?;
        let suffix = String::from_utf8_lossy(&data[..len]).into_owned();
        let (value, kind) = (data[len + 1], data[len + 2]);
        data = &data[len + 3..];
        let csc = match value >> 4 {
            0 => None,
            n @ 1..=3 => Some(usize::from(n - 1)),
            _ => return Err(broken()),
        };
        let scheme = match (value >> 2) & 3 {
            0 => Scheme::Deflate,
            1 => Scheme::Lossy,
            2 => Scheme::Rle,
            _ => return Err(broken()),
        };
        let sample = match kind {
            0 => Sample::Uint,
            1 => Sample::Half,
            2 => Sample::Float,
            _ => return Err(broken()),
        };
        rules.push(Rule {
            suffix,
            scheme,
            sample,
            csc,
            any_case: value & 1 != 0,
        });
    }
    Ok(rules)
}

/// The inverse of the perceptual curve lossy values are stored through: a
/// power of 2.2 up to 1, an exponential above; 0 for infinities and NaNs.
fn to_linear() -> &'static [u16] {
    static TABLE: OnceLock<Vec<u16>> = OnceLock::new();
    TABLE.get_or_init(|| {
        // The curve is defined with this rounding of e, not e itself.
        #[expect(clippy::approx_constant, reason = "the curve's base is this literal")]
        let base = 2.718_281_8f64.powf(2.2) as f32;
        (0..=u16::MAX)
            .map(|h| {
                if h == 0 || h & 0x7c00 == 0x7c00 {
                    return 0;
                }
                let v = f16_to_f32(h);
                let sign = if v < 0.0 { -1.0 } else { 1.0 };
                let a = v.abs();
                let linear = if a <= 1.0 {
                    sign * a.powf(2.2)
                } else {
                    sign * base.powf(a - 1.0)
                };
                f32_to_f16(linear)
            })
            .collect()
    })
}

/// Zig-zag position of each coefficient in row order.
const ZIGZAG: [usize; 64] = [
    0, 1, 5, 6, 14, 15, 27, 28, 2, 4, 7, 13, 16, 26, 29, 42, 3, 8, 12, 17, 25, 30, 41, 43, 9, 11,
    18, 24, 31, 40, 44, 53, 10, 19, 23, 32, 39, 45, 52, 54, 20, 22, 33, 38, 46, 51, 55, 60, 21, 34,
    37, 47, 50, 56, 59, 61, 35, 36, 48, 49, 57, 58, 62, 63,
];

/// The inverse DCT's cosines: `cos(k π / 16) / 2` as the format computes
/// them in single precision.
const A: f32 = f32::from_bits(0x3eb5_04fb);
const B: f32 = f32::from_bits(0x3efb_14bf);
const C: f32 = f32::from_bits(0x3eec_8361);
const D: f32 = f32::from_bits(0x3ed4_db36);
const E: f32 = f32::from_bits(0x3e8e_39e5);
const F: f32 = f32::from_bits(0x3e43_ef33);
const G: f32 = f32::from_bits(0x3dc7_c60b);
/// `1 / √8`, the scale of a block's DC alone.
const DC_SCALE: f32 = f32::from_bits(0x3eb5_04fa);

/// The 1D inverse DCT of eight coefficients.
#[inline(always)]
fn idct8(y: [f32; 8]) -> [f32; 8] {
    let alpha = [C * y[2], F * y[2], C * y[6], F * y[6]];
    let beta = [
        fused(G, y[7], fused(E, y[5], fused(B, y[1], D * y[3]))),
        fused(-E, y[7], fused(-B, y[5], fused(D, y[1], -(G * y[3])))),
        fused(D, y[7], fused(G, y[5], fused(E, y[1], -(B * y[3])))),
        fused(-B, y[7], fused(D, y[5], fused(G, y[1], -(E * y[3])))),
    ];
    let theta = [
        A * (y[0] + y[4]),
        alpha[0] + alpha[3],
        alpha[1] - alpha[2],
        A * (y[0] - y[4]),
    ];
    let gamma = [
        theta[0] + theta[1],
        theta[3] + theta[2],
        theta[3] - theta[2],
        theta[0] - theta[1],
    ];
    [
        gamma[0] + beta[0],
        gamma[1] + beta[1],
        gamma[2] + beta[2],
        gamma[3] + beta[3],
        gamma[3] - beta[3],
        gamma[2] - beta[2],
        gamma[1] - beta[1],
        gamma[0] - beta[0],
    ]
}

/// The 2D inverse DCT of a block in place: rows, then columns. The last
/// `zero_rows` rows are known to be zero and stay so.
fn idct(block: &mut [f32; 64], zero_rows: usize) {
    for row in block.as_chunks_mut::<8>().0.iter_mut().take(8 - zero_rows) {
        *row = idct8(*row);
    }
    for x in 0..8 {
        let column = std::array::from_fn(|k| block[k * 8 + x]);
        for (k, v) in idct8(column).into_iter().enumerate() {
            block[k * 8 + x] = v;
        }
    }
}

/// Y'CbCr back to R'G'B' with Rec. 709's weights.
#[inline(always)]
fn csc_inverse(y: f32, cb: f32, cr: f32) -> [f32; 3] {
    [
        fused(1.5747, cr, y),
        fused(-0.4682, cr, fused(-0.1873, cb, y)),
        fused(1.8556, cb, y),
    ]
}

/// The counts a chunk starts with, in order.
const VERSION: usize = 0;
const UNKNOWN_UNCOMPRESSED: usize = 1;
const UNKNOWN_COMPRESSED: usize = 2;
const AC_COMPRESSED: usize = 3;
const DC_COMPRESSED: usize = 4;
const RLE_COMPRESSED: usize = 5;
const RLE_UNCOMPRESSED: usize = 6;
const RLE_RAW: usize = 7;
const AC_COUNT: usize = 8;
const DC_COUNT: usize = 9;
const AC_CODING: usize = 10;
const COUNTS: usize = 11;

/// The lossy channels decoded together: one, or the three of a color
/// transform, each with its plane.
struct LossySet {
    channels: Vec<usize>,
    /// Its values were coded as they are, not through the perceptual
    /// curve: a lone channel marked linear. A color set never is.
    linear: bool,
}

/// A DWAA or DWAB chunk into `out`, laid out as `layout` says.
pub(super) fn decode(
    packed: &[u8],
    layout: &Layout<'_>,
    out: &mut [u8],
    scratch: &mut Scratch,
) -> Result<(), AssetError> {
    let broken = |what: &str| bad(&format!("has a DWA chunk with {what}"));
    if packed.len() < COUNTS * 8 {
        return Err(broken("no header"));
    }
    let mut counts = [0usize; COUNTS];
    for (c, b) in counts.iter_mut().zip(packed.as_chunks::<8>().0) {
        // A count past the chunk is refused below; past usize, now.
        *c = usize::try_from(u64::from_le_bytes(*b))
            .ok()
            .filter(|&n| n <= isize::MAX as usize)
            .ok_or_else(|| broken("a size that cannot be"))?;
    }
    let version = counts[VERSION];
    if version > 2 {
        return Err(broken(&format!("version {version}")));
    }
    let mut at = COUNTS * 8;
    let rules = if version < 2 {
        legacy_rules()
    } else {
        let size = packed
            .get(at..at + 2)
            .map(|b| usize::from(u16::from_le_bytes([b[0], b[1]])))
            .filter(|&n| n >= 2)
            .ok_or_else(|| broken("no channel rules"))?;
        let data = packed
            .get(at + 2..at + size)
            .ok_or_else(|| broken("channel rules past its end"))?;
        at += size;
        read_rules(data)?
    };
    let mut part = |n: usize| -> Result<&[u8], AssetError> {
        let p = at
            .checked_add(n)
            .and_then(|end| packed.get(at..end))
            .ok_or_else(|| broken("a part past its end"))?;
        at += n;
        Ok(p)
    };
    let unknown_packed = part(counts[UNKNOWN_COMPRESSED])?;
    let ac_packed = part(counts[AC_COMPRESSED])?;
    let dc_packed = part(counts[DC_COMPRESSED])?;
    let rle_packed = part(counts[RLE_COMPRESSED])?;

    // Each channel's scheme, and the color transform sets by layer.
    let channels = &layout.channels;
    let mut schemes = vec![Scheme::Deflate; channels.len()];
    let mut prefixes: Vec<(&str, [Option<usize>; 3])> = Vec::new();
    // Each layer's place by its prefix: a file may list many channels.
    let mut by_prefix = std::collections::HashMap::<&str, usize>::new();
    for (c, ch) in channels.iter().enumerate() {
        let split = ch.name.rfind('.').map_or(0, |i| i + 1);
        let (prefix, suffix) = ch.name.split_at(split);
        let slot = *by_prefix.entry(prefix).or_insert_with(|| {
            prefixes.push((prefix, [None; 3]));
            prefixes.len() - 1
        });
        for rule in rules.iter().filter(|r| r.matches(suffix, ch.sample)) {
            schemes[c] = rule.scheme;
            if let Some(k) = rule.csc {
                prefixes[slot].1[k] = Some(c);
            }
        }
    }
    let mut sets = Vec::new();
    let mut in_set = vec![false; channels.len()];
    for (_, slots) in &prefixes {
        let [Some(r), Some(g), Some(b)] = *slots else {
            continue;
        };
        let same = |a: usize, b: usize| {
            channels[a].x_sampling == channels[b].x_sampling
                && channels[a].y_sampling == channels[b].y_sampling
        };
        if !same(r, g) || !same(r, b) {
            continue;
        }
        if [r, g, b].iter().any(|&c| schemes[c] != Scheme::Lossy) {
            return Err(broken("a color set not all lossy"));
        }
        sets.push(LossySet {
            channels: vec![r, g, b],
            linear: false,
        });
        in_set[r] = true;
        in_set[g] = true;
        in_set[b] = true;
    }
    for (c, ch) in channels.iter().enumerate() {
        if schemes[c] == Scheme::Lossy && !in_set[c] && ch.width > 0 && ch.height > 0 {
            sets.push(LossySet {
                channels: vec![c],
                linear: ch.linear,
            });
        }
    }
    for &c in sets.iter().flat_map(|s| &s.channels) {
        if channels[c].sample == Sample::Uint {
            return Err(broken("a lossy integer channel"));
        }
    }

    // The coefficient counts are bounded by the blocks of the chunk.
    let blocks = (layout.lines as usize).div_ceil(8)
        * channels
            .iter()
            .map(|c| c.width)
            .max()
            .unwrap_or(0)
            .div_ceil(8);
    let lossy_channels = schemes.iter().filter(|&&s| s == Scheme::Lossy).count();
    let (ac_count, dc_count) = (counts[AC_COUNT], counts[DC_COUNT]);
    if ac_count > blocks * 63 * lossy_channels || dc_count > blocks * lossy_channels {
        return Err(broken("more coefficients than blocks"));
    }
    let mut ac = vec![0u16; ac_count];
    if !ac_packed.is_empty() {
        match counts[AC_CODING] {
            0 => huffman::decode(ac_packed, &mut ac, &mut scratch.huffman)?,
            1 => {
                let mut bytes = vec![0u8; ac_count * 2];
                zip::inflate(ac_packed, &mut bytes, &mut scratch.inflater)?;
                for (w, b) in ac.iter_mut().zip(bytes.as_chunks::<2>().0) {
                    *w = u16::from_le_bytes(*b);
                }
            }
            _ => return Err(broken("an unknown AC coding")),
        }
    }
    let mut dc = vec![0u16; dc_count];
    if !dc_packed.is_empty() {
        let mut split = vec![0u8; dc_count * 2];
        zip::inflate(dc_packed, &mut split, &mut scratch.inflater)?;
        zip::unpredict(&mut split);
        let mut bytes = vec![0u8; dc_count * 2];
        zip::interleave(&split, &mut bytes);
        for (w, b) in dc.iter_mut().zip(bytes.as_chunks::<2>().0) {
            *w = u16::from_le_bytes(*b);
        }
    } else if dc_count != 0 {
        return Err(broken("DC coefficients but no DC part"));
    }

    // The run-length coded channels' bytes, each channel's byte planes in
    // turn.
    let bytes_of = |s: Scheme| -> usize {
        channels
            .iter()
            .zip(&schemes)
            .filter(|(_, k)| **k == s)
            .map(|(ch, _)| ch.bytes())
            .sum()
    };
    let (rle_needed, unknown_needed) = (bytes_of(Scheme::Rle), bytes_of(Scheme::Deflate));
    let mut rle_raw = Vec::new();
    if rle_needed > 0 {
        let (coded, raw) = (counts[RLE_UNCOMPRESSED], counts[RLE_RAW]);
        if raw < rle_needed || raw > rle_needed * 2 || coded > rle_needed * 2 + 64 {
            return Err(broken("run-length sizes that do not fit its channels"));
        }
        let mut runs = vec![0u8; coded];
        zip::inflate(rle_packed, &mut runs, &mut scratch.inflater)?;
        rle_raw = vec![0u8; raw];
        rle::expand(&runs, &mut rle_raw)?;
    }
    let mut unknown = Vec::new();
    if unknown_needed > 0 {
        let size = counts[UNKNOWN_UNCOMPRESSED];
        if size < unknown_needed || size > unknown_needed + unknown_needed / 1000 + 64 {
            return Err(broken("deflated sizes that do not fit its channels"));
        }
        unknown = vec![0u8; size];
        zip::inflate(unknown_packed, &mut unknown, &mut scratch.inflater)?;
    }

    // Each channel's plane, then interleaved into lines.
    let mut planar = std::mem::take(&mut scratch.work);
    let planes = Scratch::sized(&mut planar, out.len());
    let mut starts = Vec::with_capacity(channels.len());
    let mut start = 0;
    for ch in channels {
        starts.push(start);
        start += ch.bytes();
    }
    let result = (|| {
        let (mut rle_at, mut unknown_at) = (0usize, 0usize);
        for (c, ch) in channels.iter().enumerate() {
            let plane = &mut planes[starts[c]..starts[c] + ch.bytes()];
            match schemes[c] {
                Scheme::Lossy => {}
                Scheme::Deflate => {
                    plane.copy_from_slice(&unknown[unknown_at..unknown_at + plane.len()]);
                    unknown_at += plane.len();
                }
                Scheme::Rle => {
                    // Byte planes: every sample's first byte, then every
                    // second byte, and so on.
                    let (n, size) = (ch.width * ch.height, ch.sample.size());
                    let bytes = &rle_raw[rle_at..rle_at + n * size];
                    rle_at += n * size;
                    for (i, sample) in plane.chunks_exact_mut(size).enumerate() {
                        for (k, b) in sample.iter_mut().enumerate() {
                            *b = bytes[k * n + i];
                        }
                    }
                }
            }
        }
        let (mut ac, mut dc): (&[u16], &[u16]) = (&ac, &dc);
        for set in &sets {
            lossy(set, layout, planes, &starts, &mut ac, &mut dc)?;
        }
        layout.interleave(planes, out)
    })();
    scratch.work = planar;
    result
}

/// Decodes a set of lossy channels into their planes, taking their
/// coefficients from the front of `ac` and `dc`.
fn lossy(
    set: &LossySet,
    layout: &Layout<'_>,
    planes: &mut [u8],
    starts: &[usize],
    ac: &mut &[u16],
    dc: &mut &[u16],
) -> Result<(), AssetError> {
    let broken = |what: &str| bad(&format!("has a DWA chunk with {what}"));
    let first = &layout.channels[set.channels[0]];
    let (w, h) = (first.width, first.height);
    let n = set.channels.len();
    let (across, down) = (w.div_ceil(8), h.div_ceil(8));
    let block_count = across * down;
    if dc.len() < n * block_count {
        return Err(broken("too few DC coefficients"));
    }
    let to_linear = (!set.linear).then(to_linear);
    let mut row_blocks = vec![0u16; n * across * 64];
    let mut data = vec![[0.0f32; 64]; n];
    for by in 0..down {
        for bx in 0..across {
            let mut constant = true;
            for (k, block) in data.iter_mut().enumerate() {
                let mut zig = [0u16; 64];
                zig[0] = dc[k * block_count + by * across + bx];
                // AC coefficients in zig-zag order, `0xff nn` skipping `nn`
                // zeros (`0xff00` the rest of the block).
                let mut i = 1usize;
                let mut last = 0usize;
                let mut used = 0usize;
                while i < 64 {
                    let v = *ac
                        .get(used)
                        .ok_or_else(|| broken("too few AC coefficients"))?;
                    used += 1;
                    if v & 0xff00 == 0xff00 {
                        let run = usize::from(v & 0xff);
                        i += if run == 0 { 64 } else { run };
                    } else {
                        zig[i] = v;
                        last = i;
                        i += 1;
                    }
                }
                *ac = &ac[used..];
                if last == 0 {
                    block.fill(f16_to_f32(zig[0]) * DC_SCALE * DC_SCALE);
                } else {
                    constant = false;
                    for (v, &z) in block.iter_mut().zip(&ZIGZAG) {
                        *v = f16_to_f32(zig[z]);
                    }
                    let zero_rows = match last {
                        0..2 => 7,
                        2 => 6,
                        3..9 => 5,
                        9 => 4,
                        10..20 => 3,
                        20 => 2,
                        21..35 => 1,
                        _ => 0,
                    };
                    idct(block, zero_rows);
                }
            }
            if let [r, g, b] = &mut data[..] {
                let count = if constant { 1 } else { 64 };
                for ((r, g), b) in r.iter_mut().zip(g.iter_mut()).zip(b.iter_mut()).take(count) {
                    [*r, *g, *b] = csc_inverse(*r, *g, *b);
                }
            }
            for (k, block) in data.iter().enumerate() {
                let dst = &mut row_blocks[(k * across + bx) * 64..][..64];
                if constant {
                    dst.fill(f32_to_f16(block[0]));
                } else {
                    for (d, &v) in dst.iter_mut().zip(block) {
                        *d = f32_to_f16(v);
                    }
                }
            }
        }
        // The block row's lines into each channel's plane.
        for (k, &c) in set.channels.iter().enumerate() {
            let ch = &layout.channels[c];
            let size = ch.sample.size();
            let plane = &mut planes[starts[c]..starts[c] + ch.bytes()];
            for y in by * 8..(by * 8 + 8).min(h) {
                let line = &mut plane[y * w * size..(y + 1) * w * size];
                for (x, out) in line.chunks_exact_mut(size).enumerate() {
                    let mut v = row_blocks[(k * across + x / 8) * 64 + (y % 8) * 8 + x % 8];
                    if let Some(table) = to_linear {
                        v = table[usize::from(v)];
                    }
                    if size == 2 {
                        out.copy_from_slice(&v.to_le_bytes());
                    } else {
                        out.copy_from_slice(&f16_to_f32(v).to_le_bytes());
                    }
                }
            }
        }
    }
    *dc = &dc[n * block_count..];
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_inverse_dct_of_a_dc_block_is_flat() {
        let mut block = [0.0f32; 64];
        block[0] = 8.0;
        idct(&mut block, 0);
        let want = 8.0 * DC_SCALE * DC_SCALE;
        assert!(block.iter().all(|&v| (v - want).abs() < 1e-5), "{block:?}");
    }

    #[test]
    fn stored_rules_read_back() {
        let data = [b'R', 0, 0x14, 1, b'A', 0, 0x08, 2];
        let rules = read_rules(&data).unwrap();
        assert_eq!(rules.len(), 2);
        assert_eq!(
            (rules[0].scheme, rules[0].csc, rules[0].sample),
            (Scheme::Lossy, Some(0), Sample::Half)
        );
        assert_eq!(
            (rules[1].scheme, rules[1].csc, rules[1].sample),
            (Scheme::Rle, None, Sample::Float)
        );
        assert!(read_rules(&[b'R', 0, 0x44, 1]).is_err());
        assert!(read_rules(&[b'R', 0, 0x14]).is_err());
        assert!(read_rules(b"RRRR").is_err());
    }
}
