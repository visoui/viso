//! The UASTC reader and transcoders against the format's tables and against
//! this crate's independent ASTC, BC7 and ETC2 decoders, on random blocks of
//! every mode and on images a small test encoder makes.

use super::tables::{PARTITIONS2, PARTITIONS2_OF_3, PARTITIONS3};
use super::*;
use crate::codec::astc::{decode_astc, select_partition};
use crate::codec::bc::decode_bc7;
use crate::codec::etc::{decode_etc2_rgb, decode_etc2_rgba8};
use crate::codec::{fixtures, psnr};

/// Each mode's code and its length, the code's first bit lowest.
const CODES: [(u32, u32); 19] = [
    (0x1, 4),
    (0x35, 6),
    (0x1d, 5),
    (0x3, 5),
    (0x13, 5),
    (0xb, 5),
    (0x1b, 5),
    (0x7, 5),
    (0x17, 5),
    (0xf, 5),
    (0x2, 3),
    (0x0, 2),
    (0x6, 3),
    (0x1f, 5),
    (0xd, 5),
    (0x5, 7),
    (0x15, 6),
    (0x25, 6),
    (0x9, 4),
];

/// Writes fields into a block.
struct Bits(u128);

impl Bits {
    fn put(&mut self, at: u32, n: u32, v: u32) {
        assert!(n == 32 || v < 1 << n, "{v} in {n} bits");
        self.0 |= u128::from(v) << at;
    }
}

/// `b`'s fields as a block: the inverse of [`unpack`].
pub(super) fn pack(b: &Block) -> [u8; 16] {
    let mut bits = Bits(0);
    let (code, len) = CODES[b.mode];
    bits.put(0, len, code);
    if b.mode == SOLID {
        for (c, &v) in b.solid.iter().enumerate() {
            bits.put(5 + 8 * c as u32, 8, u32::from(v));
        }
        let (diff, table, selector, rgb) = b.solid_etc1;
        bits.put(37, 1, u32::from(diff));
        bits.put(38, 3, u32::from(table));
        bits.put(41, 2, u32::from(selector));
        for (c, &v) in rgb.iter().enumerate() {
            bits.put(43 + 5 * c as u32, 5, u32::from(v));
        }
        return bits.0.to_le_bytes();
    }
    let m = &MODES[b.mode];
    let l = &LAYOUTS[b.mode];
    let h = b.etc1;
    bits.put(
        l.etc1,
        8,
        u32::from(h.flip)
            | u32::from(h.diff) << 1
            | u32::from(h.tables[0]) << 2
            | u32::from(h.tables[1]) << 5,
    );
    if let Some(at) = l.bias {
        bits.put(at, 5, u32::from(h.bias));
    }
    if let Some(at) = l.eac {
        bits.put(at, 8, u32::from(b.eac.0) | u32::from(b.eac.1) << 4);
    }
    if let Some((at, n)) = l.pattern {
        bits.put(at, n, b.pattern as u32);
    }
    if let Some(at) = l.compsel {
        bits.put(at, 2, b.compsel as u32);
    }
    let (base, low) = range_shape(m.endpoint_range);
    let n = m.endpoint_count();
    if base > 1 {
        let (group, full, tail): (usize, u32, &[u32]) = if base == 3 {
            (5, 8, &[0, 2, 4, 5, 7])
        } else {
            (3, 7, &[0, 3, 5])
        };
        let mut at = l.groups;
        for chunk in b.endpoints[..n].chunks(group) {
            let len = if chunk.len() == group {
                full
            } else {
                tail[chunk.len()]
            };
            let code = chunk
                .iter()
                .rev()
                .fold(0, |acc, &v| acc * base + (u32::from(v) >> low));
            bits.put(at, len, code);
            at += len;
        }
    }
    for (i, &v) in b.endpoints[..n].iter().enumerate() {
        bits.put(
            l.endpoints + low * i as u32,
            low,
            u32::from(v) & ((1 << low) - 1),
        );
    }
    let planes = usize::from(m.planes);
    let mut at = l.weights;
    for i in 0..16 {
        let len = u32::from(m.weight_bits) - u32::from(is_anchor(b.mode, b.pattern, i));
        for p in 0..planes {
            bits.put(at, len, u32::from(b.weights[i * planes + p]));
            at += len;
        }
    }
    assert!(at <= 128, "mode {} takes {at} bits", b.mode);
    bits.0.to_le_bytes()
}

/// A deterministic generator.
struct Rng(u64);

impl Rng {
    fn below(&mut self, n: u32) -> u32 {
        self.0 ^= self.0 << 13;
        self.0 ^= self.0 >> 7;
        self.0 ^= self.0 << 17;
        ((self.0 >> 16) % u64::from(n.max(1))) as u32
    }
}

/// `count` random readable blocks of `mode`, anchors' top bits clear.
fn random_blocks(mode: usize, count: usize, rng: &mut Rng) -> Vec<Block> {
    let m = MODES[mode];
    (0..count)
        .map(|_| {
            let mut b = Block {
                mode,
                ..Block::default()
            };
            if mode == SOLID {
                b.solid = std::array::from_fn(|_| rng.below(256) as u8);
                return b;
            }
            b.pattern = rng.below(pattern_count(mode) as u32) as usize;
            b.compsel = match LAYOUTS[mode].compsel {
                Some(_) => rng.below(4) as usize,
                None if mode == 17 => 3,
                None => 0,
            };
            let (base, low) = range_shape(m.endpoint_range);
            for e in &mut b.endpoints[..m.endpoint_count()] {
                *e = rng.below(base << low) as u8;
            }
            let planes = usize::from(m.planes);
            for i in 0..16 {
                let bits = u32::from(m.weight_bits) - u32::from(is_anchor(mode, b.pattern, i));
                for p in 0..planes {
                    b.weights[i * planes + p] = rng.below(1 << bits) as u8;
                }
            }
            b.etc1 = Etc1Hints {
                flip: rng.below(2) == 1,
                diff: rng.below(2) == 1,
                tables: [rng.below(8) as u8, rng.below(8) as u8],
                bias: if m.etc1_bias { rng.below(32) as u8 } else { 0 },
            };
            if LAYOUTS[mode].eac.is_some() {
                b.eac = (rng.below(16) as u8, 1 + rng.below(15) as u8);
            }
            b
        })
        .collect()
}

#[test]
fn the_mode_code_table_agrees_with_the_codes() {
    for (low, &mode) in MODE_OF_CODE.iter().enumerate() {
        let matching: Vec<usize> = (0..19)
            .filter(|&m| (low as u32) & ((1 << CODES[m].1) - 1) == CODES[m].0)
            .collect();
        match mode {
            19 => assert!(matching.is_empty(), "{low:#x}"),
            m => assert_eq!(matching, [usize::from(m)], "{low:#x}"),
        }
    }
    for (m, &(_, len)) in CODES.iter().enumerate() {
        assert_eq!(u32::from(CODE_BITS[m]), len, "mode {m}");
    }
}

#[test]
fn every_layout_matches_the_format() {
    // Per mode: the ETC1 hints, the bias, the EAC hints, the partition, the
    // second plane's channel, the endpoint groups, their bits and the
    // weights, as the format lists them.
    type Row = (
        usize,
        u32,
        Option<u32>,
        Option<u32>,
        Option<(u32, u32)>,
        Option<u32>,
        u32,
        u32,
        u32,
    );
    let rows: [Row; 18] = [
        (0, 6, Some(14), None, None, None, 19, 29, 65),
        (1, 8, Some(16), None, None, None, 21, 21, 69),
        (2, 7, Some(15), None, Some((20, 5)), None, 25, 25, 73),
        (3, 7, Some(15), None, Some((20, 4)), None, 24, 53, 89),
        (4, 7, Some(15), None, Some((20, 5)), None, 25, 53, 89),
        (5, 7, Some(15), None, None, None, 20, 20, 68),
        (6, 7, Some(15), None, None, Some(20), 22, 36, 66),
        (7, 7, Some(15), None, Some((20, 5)), None, 25, 53, 89),
        (9, 7, Some(15), Some(20), Some((28, 5)), None, 33, 33, 97),
        (10, 4, None, Some(12), None, None, 20, 33, 65),
        (11, 3, None, Some(11), None, Some(19), 21, 34, 66),
        (12, 4, None, Some(12), None, None, 20, 33, 81),
        (13, 7, Some(15), Some(20), None, Some(28), 30, 30, 94),
        (14, 7, Some(15), Some(20), None, None, 28, 28, 92),
        (15, 9, Some(17), Some(22), None, None, 30, 30, 62),
        (16, 8, Some(16), Some(21), Some((29, 5)), None, 34, 34, 98),
        (17, 8, Some(16), Some(21), None, None, 29, 29, 61),
        (18, 6, Some(14), None, None, None, 19, 19, 49),
    ];
    for (mode, etc1, bias, eac, pattern, compsel, groups, endpoints, weights) in rows {
        let expect = Layout {
            etc1,
            bias,
            eac,
            pattern,
            compsel,
            groups,
            endpoints,
            weights,
        };
        assert_eq!(LAYOUTS[mode], expect, "mode {mode}");
        let m = &MODES[mode];
        let planes = u32::from(m.planes);
        let weight_bits = (16 * u32::from(m.weight_bits) - u32::from(m.subsets)) * planes;
        assert!(weights + weight_bits <= 128, "mode {mode}");
    }
}

#[test]
fn the_partitions_are_astc_partitions() {
    let check = |pattern: &[u8; 16], seed: u16, count: u32| {
        for (i, &s) in pattern.iter().enumerate() {
            let p = select_partition(u32::from(seed), (i % 4) as u32, (i / 4) as u32, count, true);
            assert_eq!(p, usize::from(s), "seed {seed} texel {i}");
        }
    };
    for (pattern, &(_, seed, _)) in PATTERNS2.iter().zip(&PARTITIONS2) {
        check(pattern, seed, 2);
    }
    for (pattern, &(_, seed, _)) in PATTERNS3.iter().zip(&PARTITIONS3) {
        check(pattern, seed, 3);
    }
    for (pattern, &(_, seed, _)) in PATTERNS2_OF_3.iter().zip(&PARTITIONS2_OF_3) {
        check(pattern, seed, 2);
    }
}

#[test]
fn random_blocks_of_every_mode_read_back() {
    let mut rng = Rng(0x1234_5678_9abc_def1);
    for mode in 0..19 {
        for b in random_blocks(mode, 50, &mut rng) {
            let back = unpack(&pack(&b)).expect("readable");
            assert_eq!(back, b, "mode {mode}");
        }
    }
}

#[test]
fn every_mode_turns_into_astc_losslessly() {
    let mut rng = Rng(0xc0ff_ee00_1234_5678);
    for mode in 0..19 {
        for b in random_blocks(mode, 200, &mut rng) {
            let block = pack(&b);
            let mut astc = [[0u8; 4]; 16];
            decode_astc(&uastc_to_astc(&block), (4, 4), &mut astc);
            assert_eq!(astc, decode_uastc(&block), "mode {mode}: {b:?}");
        }
    }
}

#[test]
fn every_mode_turns_into_bc7_closely() {
    let mut rng = Rng(0x0bad_cafe_f00d_1234);
    for (mode, layout) in MODES.iter().enumerate() {
        let (mut worst, mut sum, mut n) = (0, 0u64, 0u64);
        for b in random_blocks(mode, 200, &mut rng) {
            let block = pack(&b);
            let (want, got) = (decode_uastc(&block), decode_bc7(&uastc_to_bc7(&block)));
            for (w, g) in want.iter().zip(&got) {
                for c in 0..4 {
                    let d = w[c].abs_diff(g[c]);
                    worst = worst.max(d);
                    sum += u64::from(d);
                    n += 1;
                }
            }
            if layout.channels == 3 || mode == SOLID && b.solid[3] == 255 {
                assert!(got.iter().all(|t| t[3] == 255), "mode {mode} stays opaque");
            }
        }
        // Endpoints lose precision to BC7's 5 to 8 bits, and weights remap
        // within a step.
        assert!(worst <= 24, "mode {mode}: worst channel error {worst}");
        assert!(
            sum * 10 < n * 30,
            "mode {mode}: mean error {}",
            sum as f64 / n as f64
        );
    }
}

#[test]
fn solid_blocks_turn_into_exact_or_near_bc7() {
    for color in [
        [0, 0, 0, 255],
        [255; 4],
        [1, 2, 3, 4],
        [200, 100, 50, 25],
        [127, 128, 129, 130],
    ] {
        let b = Block {
            mode: SOLID,
            solid: color,
            ..Block::default()
        };
        let got = decode_bc7(&uastc_to_bc7(&pack(&b)));
        for t in got {
            for c in 0..4 {
                assert!(t[c].abs_diff(color[c]) <= 1, "{color:?} -> {t:?}");
            }
        }
    }
}

#[test]
fn any_bytes_read_and_transcode_without_panicking() {
    let mut rng = Rng(0x5eed_5eed_5eed_5eed);
    for _ in 0..20_000 {
        let block: [u8; 16] = std::array::from_fn(|_| rng.below(256) as u8);
        decode_uastc(&block);
        uastc_to_astc(&block);
        uastc_to_bc7(&block);
        uastc_to_etc2_rgb(&block);
        uastc_to_etc2_rgba(&block);
    }
    // The reserved mode is the error color in every target.
    let reserved = [0x45 | 0x80, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0];
    assert_eq!(MODE_OF_CODE[0x45], 19);
    assert_eq!(decode_uastc(&reserved), [ERROR_COLOR; 16]);
    let mut astc = [[0u8; 4]; 16];
    decode_astc(&uastc_to_astc(&reserved), (4, 4), &mut astc);
    assert_eq!(astc, [ERROR_COLOR; 16]);
    assert_eq!(decode_bc7(&uastc_to_bc7(&reserved)), [ERROR_COLOR; 16]);
}

/// The endpoint value of `range` nearest 8-bit `v`.
fn quantize(range: u8, v: u8) -> u8 {
    let (base, low) = range_shape(range);
    let colors = &COLORS[usize::from(range)];
    (0..(base << low) as usize)
        .min_by_key(|&q| colors[q].abs_diff(v))
        .expect("levels") as u8
}

/// The ETC1 hints of `b` that bring its ETC1 word closest to `texels`, as an
/// encoder chooses them.
fn choose_etc1_hints(b: &mut Block, texels: &[[u8; 4]; 16]) {
    let error = |b: &Block, subblock: Option<bool>| -> u64 {
        let got = decode_etc2_rgb(&etc::color(b, texels));
        (0..16)
            .filter(|&i| subblock.is_none_or(|s| etc::second(b.etc1.flip, i) == s))
            .map(|i| {
                (0..3)
                    .map(|c| u64::from(got[i][c].abs_diff(texels[i][c])).pow(2))
                    .sum::<u64>()
            })
            .sum()
    };
    let biases = if MODES[b.mode].etc1_bias { 0..32 } else { 0..1 };
    let mut best = (u64::MAX, b.etc1);
    for flip in [false, true] {
        for diff in [false, true] {
            for bias in biases.clone() {
                let mut c = *b;
                c.etc1 = Etc1Hints {
                    flip,
                    diff,
                    tables: [0, 0],
                    bias,
                };
                for s in 0..2 {
                    let t = (0..8u8)
                        .min_by_key(|&t| {
                            c.etc1.tables[s] = t;
                            error(&c, Some(s == 1))
                        })
                        .expect("tables");
                    c.etc1.tables[s] = t;
                }
                let e = error(&c, None);
                if e < best.0 {
                    best = (e, c.etc1);
                }
            }
        }
    }
    b.etc1 = best.1;
}

/// A UASTC block of `texels` as a small encoder makes one: mode 8 when they
/// are one color, else mode 0 (opaque) or 10, endpoints at the corners of
/// their bounding box, weights by projection onto it, and the transcoding
/// hints that suit them best.
pub(crate) fn encode_test_block(texels: &[[u8; 4]; 16]) -> [u8; 16] {
    if texels.iter().all(|t| t == &texels[0]) {
        let c = texels[0];
        let rgb = [c[0], c[1], c[2]].map(|v| ((u32::from(v) * 31 + 127) / 255) as u8);
        let b = Block {
            mode: SOLID,
            solid: c,
            solid_etc1: (true, 0, 2, rgb),
            ..Block::default()
        };
        return pack(&b);
    }
    let opaque = texels.iter().all(|t| t[3] == 255);
    let mode = if opaque { 0 } else { 10 };
    let m = MODES[mode];
    let n = usize::from(m.channels);
    let lo: [u8; 4] = std::array::from_fn(|c| texels.iter().map(|t| t[c]).min().expect("16"));
    let hi: [u8; 4] = std::array::from_fn(|c| texels.iter().map(|t| t[c]).max().expect("16"));
    let mut b = Block {
        mode,
        ..Block::default()
    };
    for c in 0..n {
        b.endpoints[c * 2] = quantize(m.endpoint_range, lo[c]);
        b.endpoints[c * 2 + 1] = quantize(m.endpoint_range, hi[c]);
    }
    let ends = endpoint_colors(&b)[0].map(|e| e.map(f32::from));
    let axis: [f32; 4] = std::array::from_fn(|c| ends[1][c] - ends[0][c]);
    let len2: f32 = axis[..n].iter().map(|a| a * a).sum::<f32>().max(1e-6);
    let weights = &WEIGHTS[usize::from(m.weight_range)];
    let top = (1u8 << m.weight_bits) - 1;
    for (i, t) in texels.iter().enumerate() {
        let along: f32 = (0..n)
            .map(|c| (f32::from(t[c]) - ends[0][c]) * axis[c])
            .sum::<f32>()
            / len2;
        let w = (along * 64.0).clamp(0.0, 64.0);
        b.weights[i] = (0..=top)
            .min_by_key(|&k| (f32::from(weights[usize::from(k)]) - w).abs() as u32)
            .expect("weights");
    }
    // The anchor stores its weight without the top bit.
    if b.weights[0] > top >> 1 {
        for c in 0..n {
            b.endpoints.swap(c * 2, c * 2 + 1);
        }
        for w in &mut b.weights[..16] {
            *w = top - *w;
        }
    }
    let decoded = texels_of(&b);
    choose_etc1_hints(&mut b, &decoded);
    if mode == 10 {
        let error = |b: &Block| -> u32 {
            let got = decode_etc2_rgba8(&uastc_to_etc2_rgba(&pack(b)));
            (0..16)
                .map(|i| u32::from(got[i][3].abs_diff(decoded[i][3])).pow(2))
                .sum()
        };
        let mut best = (u32::MAX, (0, 1));
        for table in 0..16 {
            for multiplier in 1..16 {
                b.eac = (table, multiplier);
                let e = error(&b);
                if e < best.0 {
                    best = (e, b.eac);
                }
            }
        }
        b.eac = best.1;
    }
    pack(&b)
}

fn texels_of(b: &Block) -> [[u8; 4]; 16] {
    texels(b)
}

/// `image`, `w × h` texels with both sides multiples of 4, as UASTC blocks
/// by [`encode_test_block`].
pub(crate) fn encode_test_image(w: usize, h: usize, image: &[[u8; 4]]) -> Vec<u8> {
    let mut out = Vec::with_capacity(w * h);
    for by in 0..h / 4 {
        for bx in 0..w / 4 {
            let texels = std::array::from_fn(|i| image[(by * 4 + i / 4) * w + bx * 4 + i % 4]);
            out.extend_from_slice(&encode_test_block(&texels));
        }
    }
    out
}

/// `data` decoded block by block by `decode` into a `w × h` image.
fn decoded<const N: usize>(
    w: usize,
    h: usize,
    data: &[u8],
    decode: impl Fn(&[u8; N]) -> [[u8; 4]; 16],
) -> Vec<[u8; 4]> {
    let mut out = vec![[0u8; 4]; w * h];
    for (k, block) in data.as_chunks::<N>().0.iter().enumerate() {
        let texels = decode(block);
        let (bx, by) = (k % (w / 4), k / (w / 4));
        for (i, t) in texels.into_iter().enumerate() {
            out[(by * 4 + i / 4) * w + bx * 4 + i % 4] = t;
        }
    }
    out
}

#[test]
fn hinted_etc2_holds_a_photo_and_an_icon() {
    let (w, h) = (32, 32);
    let photo = fixtures::photo(w as u32, h as u32);
    let icon = fixtures::icon(w as u32, h as u32);
    // ETC1 words alone: the hard transparent edges of the icon cost most.
    for (name, image, floor) in [("photo", &photo, 38.5), ("icon", &icon, 27.5)] {
        let blocks = encode_test_image(w, h, image);
        let reference = decoded::<16>(w, h, &blocks, decode_uastc);
        let rgba = transcode_uastc(TextureFormat::Etc2Rgba8Unorm, w as u32, h as u32, &blocks)
            .expect("transcodes");
        let etc = decoded::<16>(w, h, &rgba, decode_etc2_rgba8);
        let db = psnr(&reference, &etc);
        assert!(db > floor, "{name}: {db:.2} dB");
        let rgb = transcode_uastc(TextureFormat::Etc2Rgb8Unorm, w as u32, h as u32, &blocks)
            .expect("transcodes");
        let rgb = decoded::<8>(w, h, &rgb, decode_etc2_rgb);
        for (a, b) in rgb.iter().zip(&etc) {
            assert_eq!(a[..3], b[..3], "{name}: the color blocks agree");
        }
        // The whole level's other targets agree with the block functions.
        let astc = transcode_uastc(TextureFormat::Astc4x4UnormSrgb, w as u32, h as u32, &blocks)
            .expect("transcodes");
        let astc = decoded::<16>(w, h, &astc, |b| {
            let mut out = [[0u8; 4]; 16];
            decode_astc(b, (4, 4), &mut out);
            out
        });
        assert_eq!(astc, reference, "{name}");
        let texels = transcode_uastc(TextureFormat::Rgba8Unorm, w as u32, h as u32, &blocks)
            .expect("transcodes");
        assert_eq!(texels.as_chunks::<4>().0, reference.as_slice(), "{name}");
        let bc7 = transcode_uastc(TextureFormat::Bc7RgbaUnorm, w as u32, h as u32, &blocks)
            .expect("transcodes");
        let bc7 = decoded::<16>(w, h, &bc7, decode_bc7);
        assert!(psnr(&reference, &bc7) > 40.0, "{name}: BC7");
    }
}

#[test]
fn whole_levels_check_their_size_and_crop_partial_blocks() {
    let (w, h) = (16, 8);
    let photo = fixtures::photo(w as u32, h as u32);
    let blocks = encode_test_image(w, h, &photo);
    assert!(transcode_uastc(TextureFormat::Bc7RgbaUnorm, 16, 8, &blocks[1..]).is_none());
    assert!(transcode_uastc(TextureFormat::Bc1RgbaUnorm, 16, 8, &blocks).is_none());
    assert!(transcode_uastc(TextureFormat::Bc7RgbaUnorm, u32::MAX, u32::MAX, &blocks).is_none());
    // A 14 × 7 image is the same blocks; its texels crop them.
    let texels = transcode_uastc(TextureFormat::Rgba8Unorm, 14, 7, &blocks).expect("transcodes");
    assert_eq!(texels.len(), 14 * 7 * 4);
    let full = decoded::<16>(w, h, &blocks, decode_uastc);
    for y in 0..7 {
        for x in 0..14 {
            assert_eq!(
                texels[(y * 14 + x) * 4..][..4],
                full[y * 16 + x],
                "{x}, {y}"
            );
        }
    }
    assert_eq!(
        transcode_uastc(TextureFormat::Etc2Rgb8Unorm, 14, 7, &blocks).map(|v| v.len()),
        Some(8 * 8)
    );
}

/// Release-mode throughput of each target on a 2048² level of random blocks
/// of every mode: `cargo test --release -p viso-image --lib uastc_speed --
/// --ignored --nocapture`.
#[test]
#[ignore = "a release-mode measurement"]
fn uastc_speed() {
    let mut rng = Rng(0xfeed_beef_dead_cafe);
    let side = 2048u32;
    let count = (side as usize / 4).pow(2);
    let mut data = Vec::with_capacity(count * 16);
    'fill: loop {
        for mode in 0..19 {
            for b in random_blocks(mode, 64, &mut rng) {
                data.extend_from_slice(&pack(&b));
                if data.len() == count * 16 {
                    break 'fill;
                }
            }
        }
    }
    for format in [
        TextureFormat::Astc4x4Unorm,
        TextureFormat::Bc7RgbaUnorm,
        TextureFormat::Etc2Rgba8Unorm,
        TextureFormat::Etc2Rgb8Unorm,
        TextureFormat::Rgba8Unorm,
    ] {
        let start = std::time::Instant::now();
        let out = transcode_uastc(format, side, side, &data).expect("transcodes");
        let took = start.elapsed().as_secs_f64();
        // One block on one thread, for the per-core figure.
        let start = std::time::Instant::now();
        let mut sink = 0u8;
        for block in data.as_chunks::<16>().0.iter().take(65_536) {
            sink ^= match format {
                TextureFormat::Astc4x4Unorm => uastc_to_astc(block)[0],
                TextureFormat::Bc7RgbaUnorm => uastc_to_bc7(block)[0],
                TextureFormat::Etc2Rgba8Unorm => uastc_to_etc2_rgba(block)[0],
                TextureFormat::Etc2Rgb8Unorm => uastc_to_etc2_rgb(block)[0],
                _ => decode_uastc(block)[0][0],
            };
        }
        let one = start.elapsed().as_secs_f64();
        let mtexel = f64::from(side * side) / 1e6;
        println!(
            "UASTC -> {format:?}: {:.0} Mtexel/s over all threads ({:.0} MB/s of UASTC), \
             {:.0} Mtexel/s on one ({sink}, {} bytes)",
            mtexel / took,
            data.len() as f64 / 1e6 / took,
            65_536.0 * 16.0 / 1e6 / one,
            out.len()
        );
    }
}
