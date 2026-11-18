//! QR codes: an encoder of text into a QR symbol, and its drawing.
//!
//! [`QrCode::encode`] makes the smallest symbol (versions 1 to 40) that holds
//! the text at the error correction asked for, raising the correction while
//! the text still fits that version. The text is one segment in the
//! narrowest mode that holds it: numeric (digits, three to ten bits),
//! alphanumeric (digits, capitals and ` $%*+-./:`, two to eleven bits), or
//! bytes of its UTF-8. The codewords are split into blocks, each with its
//! Reed–Solomon check bytes over GF(256), interleaved, laid round the
//! function patterns (finders, separators, timing, alignment patterns, the
//! dark module, format and version information) and masked by whichever of
//! the eight masks scores the least penalty.
//!
//! [`QrCode::drawing`] draws the symbol as one quad batch: each row's runs of
//! dark modules a quad, over a light square that keeps the quiet zone. The
//! drawing's space is in modules, so it maps onto any square box.

// The mask conditions read as the standard writes them, remainders and all.
#![allow(clippy::manual_is_multiple_of)]

use std::sync::Arc;

use viso_render::{Border, Primitive, Quad, QuadBatch, Rect, Rgba};

use crate::drawing::Drawing;
use crate::layout::Vec2;

/// How much of a symbol can be lost and still read.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Default)]
pub enum QrEcc {
    /// About 7%.
    Low,
    /// About 15%.
    #[default]
    Medium,
    /// About 25%.
    Quartile,
    /// About 30%.
    High,
}

impl QrEcc {
    /// Every level, least first.
    pub const ALL: [QrEcc; 4] = [QrEcc::Low, QrEcc::Medium, QrEcc::Quartile, QrEcc::High];

    /// Its two bits in the format information.
    fn format_bits(self) -> u32 {
        match self {
            QrEcc::Low => 1,
            QrEcc::Medium => 0,
            QrEcc::Quartile => 3,
            QrEcc::High => 2,
        }
    }

    fn index(self) -> usize {
        self as usize
    }
}

/// How a segment's characters are packed.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum QrMode {
    /// Digits, three to ten bits.
    Numeric,
    /// Digits, capitals and ` $%*+-./:`, two to eleven bits.
    Alphanumeric,
    /// Bytes, eight bits each.
    Byte,
}

impl QrMode {
    fn indicator(self) -> u32 {
        match self {
            QrMode::Numeric => 0b0001,
            QrMode::Alphanumeric => 0b0010,
            QrMode::Byte => 0b0100,
        }
    }

    /// How many bits the character count takes in `version`.
    fn count_bits(self, version: u8) -> usize {
        let band = match version {
            1..=9 => 0,
            10..=26 => 1,
            _ => 2,
        };
        match self {
            QrMode::Numeric => [10, 12, 14][band],
            QrMode::Alphanumeric => [9, 11, 13][band],
            QrMode::Byte => [8, 16, 16][band],
        }
    }

    /// The narrowest mode that holds `text`.
    pub fn of(text: &str) -> QrMode {
        if text.bytes().all(|b| b.is_ascii_digit()) {
            QrMode::Numeric
        } else if text.bytes().all(|b| alphanumeric(b).is_some()) {
            QrMode::Alphanumeric
        } else {
            QrMode::Byte
        }
    }
}

/// The value of `b` in the alphanumeric set.
fn alphanumeric(b: u8) -> Option<u32> {
    const SET: &[u8; 45] = b"0123456789ABCDEFGHIJKLMNOPQRSTUVWXYZ $%*+-./:";
    SET.iter().position(|&c| c == b).map(|i| i as u32)
}

/// Why a text could not be encoded.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum QrError {
    /// It is longer than a version-40 symbol holds at that correction.
    TooLong,
}

impl core::fmt::Display for QrError {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        match self {
            QrError::TooLong => f.write_str("the text is too long for a QR code"),
        }
    }
}

impl std::error::Error for QrError {}

/// A QR symbol: `size` by `size` modules, dark or light.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct QrCode {
    version: u8,
    size: usize,
    ecc: QrEcc,
    mask: u8,
    mode: QrMode,
    /// Row by row, dark `true`.
    modules: Box<[bool]>,
}

/// The check codewords of each block, by correction level and version.
const ECC_PER_BLOCK: [[u8; 41]; 4] = [
    [
        0, 7, 10, 15, 20, 26, 18, 20, 24, 30, 18, 20, 24, 26, 30, 22, 24, 28, 30, 28, 28, 28, 28,
        30, 30, 26, 28, 30, 30, 30, 30, 30, 30, 30, 30, 30, 30, 30, 30, 30, 30,
    ],
    [
        0, 10, 16, 26, 18, 24, 16, 18, 22, 22, 26, 30, 22, 22, 24, 24, 28, 28, 26, 26, 26, 26, 28,
        28, 28, 28, 28, 28, 28, 28, 28, 28, 28, 28, 28, 28, 28, 28, 28, 28, 28,
    ],
    [
        0, 13, 22, 18, 26, 18, 24, 18, 22, 20, 24, 28, 26, 24, 20, 30, 24, 28, 28, 26, 30, 28, 30,
        30, 30, 30, 28, 30, 30, 30, 30, 30, 30, 30, 30, 30, 30, 30, 30, 30, 30,
    ],
    [
        0, 17, 28, 22, 16, 22, 28, 26, 26, 24, 28, 24, 28, 22, 24, 24, 30, 28, 28, 26, 28, 30, 24,
        30, 30, 30, 30, 30, 30, 30, 30, 30, 30, 30, 30, 30, 30, 30, 30, 30, 30,
    ],
];

/// How many blocks the codewords split into, by correction level and
/// version.
const BLOCKS: [[u8; 41]; 4] = [
    [
        0, 1, 1, 1, 1, 1, 2, 2, 2, 2, 4, 4, 4, 4, 4, 6, 6, 6, 6, 7, 8, 8, 9, 9, 10, 12, 12, 12, 13,
        14, 15, 16, 17, 18, 19, 19, 20, 21, 22, 24, 25,
    ],
    [
        0, 1, 1, 1, 2, 2, 4, 4, 4, 5, 5, 5, 8, 9, 9, 10, 10, 11, 13, 14, 16, 17, 17, 18, 20, 21,
        23, 25, 26, 28, 29, 31, 33, 35, 37, 38, 40, 43, 45, 47, 49,
    ],
    [
        0, 1, 1, 2, 2, 4, 4, 6, 6, 8, 8, 8, 10, 12, 16, 12, 17, 16, 18, 21, 20, 23, 23, 25, 27, 29,
        34, 34, 35, 38, 40, 43, 45, 48, 51, 53, 56, 59, 62, 65, 68,
    ],
    [
        0, 1, 1, 2, 4, 4, 4, 5, 6, 8, 8, 11, 11, 16, 16, 18, 16, 19, 21, 25, 25, 25, 34, 30, 32,
        35, 37, 40, 42, 45, 48, 51, 54, 57, 60, 63, 66, 70, 74, 77, 81,
    ],
];

/// How many modules of `version` carry codewords and remainder bits.
fn raw_modules(version: u8) -> usize {
    let v = usize::from(version);
    let mut n = (16 * v + 128) * v + 64;
    if v >= 2 {
        let align = v / 7 + 2;
        n -= (25 * align - 10) * align - 55;
        if v >= 7 {
            n -= 36;
        }
    }
    n
}

/// How many data codewords `version` holds at `ecc`.
fn data_codewords(version: u8, ecc: QrEcc) -> usize {
    let v = usize::from(version);
    let e = ecc.index();
    raw_modules(version) / 8 - usize::from(ECC_PER_BLOCK[e][v]) * usize::from(BLOCKS[e][v])
}

/// The centres of `version`'s alignment patterns along each axis.
fn alignment_positions(version: u8, out: &mut Vec<usize>) {
    out.clear();
    if version == 1 {
        return;
    }
    let v = usize::from(version);
    let count = v / 7 + 2;
    let size = v * 4 + 17;
    let step = if v == 32 {
        26
    } else {
        (v * 4 + count * 2 + 1) / (count * 2 - 2) * 2
    };
    out.push(6);
    let at = out.len();
    for i in 0..count - 1 {
        out.insert(at, size - 7 - i * step);
    }
}

/// Bits appended most significant first.
struct Bits {
    bytes: Vec<u8>,
    len: usize,
}

impl Bits {
    fn with_capacity(bytes: usize) -> Bits {
        Bits {
            bytes: Vec::with_capacity(bytes),
            len: 0,
        }
    }

    fn push(&mut self, value: u32, bits: usize) {
        for i in (0..bits).rev() {
            if self.len.is_multiple_of(8) {
                self.bytes.push(0);
            }
            if (value >> i) & 1 == 1 {
                let last = self.bytes.len() - 1;
                self.bytes[last] |= 0x80 >> (self.len % 8);
            }
            self.len += 1;
        }
    }
}

/// How many bits `text`'s data takes in `mode`, its header aside.
fn data_bits(mode: QrMode, len: usize) -> usize {
    match mode {
        QrMode::Numeric => len / 3 * 10 + [0, 4, 7][len % 3],
        QrMode::Alphanumeric => len / 2 * 11 + (len % 2) * 6,
        QrMode::Byte => len * 8,
    }
}

/// Powers of 2 in GF(2^8) modulo `x^8 + x^4 + x^3 + x^2 + 1`, twice over
/// so a sum of two logarithms indexes it directly, and their logarithms.
const GF: ([u8; 512], [u8; 256]) = {
    let mut exp = [0u8; 512];
    let mut log = [0u8; 256];
    let mut x: u32 = 1;
    let mut i = 0;
    while i < 255 {
        exp[i] = x as u8;
        exp[i + 255] = x as u8;
        log[x as usize] = i as u8;
        x <<= 1;
        if x & 0x100 != 0 {
            x ^= 0x11D;
        }
        i += 1;
    }
    (exp, log)
};

/// The product of two elements of GF(2^8).
#[inline]
fn gf_mul(x: u8, y: u8) -> u8 {
    if x == 0 || y == 0 {
        0
    } else {
        GF.0[usize::from(GF.1[usize::from(x)]) + usize::from(GF.1[usize::from(y)])]
    }
}

/// The coefficients of the Reed–Solomon divisor of `degree`, highest
/// first, the leading one left out.
fn rs_divisor(degree: usize) -> Vec<u8> {
    let mut result = vec![0u8; degree];
    result[degree - 1] = 1;
    let mut root = 1u8;
    for _ in 0..degree {
        for j in 0..degree {
            result[j] = gf_mul(result[j], root);
            if j + 1 < degree {
                result[j] ^= result[j + 1];
            }
        }
        root = gf_mul(root, 0x02);
    }
    result
}

/// The check codewords of `data` for `divisor`, into `out`.
fn rs_remainder(data: &[u8], divisor: &[u8], out: &mut Vec<u8>) {
    out.clear();
    out.resize(divisor.len(), 0);
    let (exp, log) = (&GF.0, &GF.1);
    for &b in data {
        let factor = b ^ out[0];
        out.copy_within(1.., 0);
        let last = out.len() - 1;
        out[last] = 0;
        if factor == 0 {
            continue;
        }
        let lf = usize::from(log[usize::from(factor)]);
        for (r, &d) in out.iter_mut().zip(divisor) {
            if d != 0 {
                *r ^= exp[usize::from(log[usize::from(d)]) + lf];
            }
        }
    }
}

/// The 15 format bits for `ecc` and `mask`, masked as the standard says.
pub fn format_bits(ecc: QrEcc, mask: u8) -> u32 {
    let data = (ecc.format_bits() << 3) | u32::from(mask);
    let mut rem = data;
    for _ in 0..10 {
        rem = (rem << 1) ^ ((rem >> 9) * 0x537);
    }
    ((data << 10) | rem) ^ 0x5412
}

/// The 18 version bits of `version` (7 or more).
pub fn version_bits(version: u8) -> u32 {
    let v = u32::from(version);
    let mut rem = v;
    for _ in 0..12 {
        rem = (rem << 1) ^ ((rem >> 11) * 0x1F25);
    }
    (v << 12) | rem
}

/// Where each of the 15 format bits sits, both copies: column, row, bit.
fn format_places(size: usize) -> impl Iterator<Item = (usize, usize, u32)> {
    let first = (0..=5)
        .map(|i| (8, i, i as u32))
        .chain([(8, 7, 6), (8, 8, 7), (7, 8, 8)])
        .chain((9..15).map(|i| (14 - i, 8, i as u32)));
    let second = (0..8)
        .map(move |i| (size - 1 - i, 8, i as u32))
        .chain((8..15).map(move |i| (8, size - 15 + i, i as u32)));
    first.chain(second)
}

/// A symbol's modules as bits, row by row (or column by column), a whole
/// number of words a line.
struct Lines {
    words: usize,
    bits: Vec<u64>,
}

impl Lines {
    fn new(n: usize) -> Lines {
        let words = n.div_ceil(64);
        Lines {
            words,
            bits: vec![0; words * n],
        }
    }

    #[inline]
    fn set(&mut self, line: usize, i: usize, on: bool) {
        let w = &mut self.bits[line * self.words + i / 64];
        let bit = 1u64 << (i % 64);
        if on {
            *w |= bit;
        } else {
            *w &= !bit;
        }
    }

    fn line(&self, line: usize) -> &[u64] {
        &self.bits[line * self.words..(line + 1) * self.words]
    }
}

/// Scores the eight masks of a symbol whose data modules are placed, and
/// keeps the scratch the scoring reuses: the symbol and each mask's flips as
/// bits, by row and by column, so a mask is scored by words.
struct MaskScorer {
    n: usize,
    /// The symbol unmasked, format bits light, by row and by column.
    base: [Lines; 2],
    /// Each mask's flips over the data modules alone, by row and by column.
    flips: Vec<[Lines; 2]>,
    rows: Lines,
    cols: Lines,
}

/// The eight masks' verdicts on column `x`, row `y`, a bit each.
#[inline]
fn mask_byte(x: usize, y: usize) -> u8 {
    let (x2, x3, y2, y3) = (x % 2, x % 3, y % 2, y % 3);
    let (xy2, xy3) = (x2 * y2, (x3 * y3) % 3);
    let verdicts = [
        x2 == y2,
        y2 == 0,
        x3 == 0,
        (x3 + y3) % 3 == 0,
        (x / 3) % 2 == (y / 2) % 2,
        xy2 + xy3 == 0,
        (xy2 + xy3) % 2 == 0,
        ((x2 + y2) % 2 + xy3) % 2 == 0,
    ];
    verdicts
        .iter()
        .enumerate()
        .fold(0, |b, (m, &v)| b | (u8::from(v) << m))
}

impl MaskScorer {
    fn new(grid: &Grid) -> MaskScorer {
        let n = grid.size;
        let mut base = [Lines::new(n), Lines::new(n)];
        let mut flips: Vec<[Lines; 2]> = (0..8).map(|_| [Lines::new(n), Lines::new(n)]).collect();
        for y in 0..n {
            for x in 0..n {
                let at = grid.at(x, y);
                if grid.dark[at] {
                    base[0].set(y, x, true);
                    base[1].set(x, y, true);
                }
                if !grid.function[at] {
                    let byte = mask_byte(x, y);
                    for (m, f) in flips.iter_mut().enumerate() {
                        if (byte >> m) & 1 == 1 {
                            f[0].set(y, x, true);
                            f[1].set(x, y, true);
                        }
                    }
                }
            }
        }
        for (x, y, _) in format_places(n) {
            base[0].set(y, x, false);
            base[1].set(x, y, false);
        }
        MaskScorer {
            n,
            base,
            flips,
            rows: Lines::new(n),
            cols: Lines::new(n),
        }
    }

    /// The penalty the standard scores the symbol at under `mask`, its
    /// format bits `format`.
    fn score(&mut self, mask: u8, format: u32) -> u32 {
        let n = self.n;
        let flips = &self.flips[usize::from(mask)];
        for (out, (base, flip)) in [&mut self.rows, &mut self.cols]
            .into_iter()
            .zip(self.base.iter().zip(flips.iter()))
        {
            for (o, (b, f)) in out.bits.iter_mut().zip(base.bits.iter().zip(&flip.bits)) {
                *o = b ^ f;
            }
        }
        for (x, y, i) in format_places(n) {
            let on = (format >> i) & 1 == 1;
            self.rows.set(y, x, on);
            self.cols.set(x, y, on);
        }
        let mut score = 0;
        for line in 0..n {
            score += line_penalty(self.rows.line(line), n);
            score += line_penalty(self.cols.line(line), n);
        }
        // Blocks of two by two alike: a module equal to the one right of it
        // and both equal to the two under them.
        let words = self.rows.words;
        for y in 0..n - 1 {
            let (a, b) = (self.rows.line(y), self.rows.line(y + 1));
            for w in 0..words {
                let next = |l: &[u64]| (l[w] >> 1) | l.get(w + 1).map_or(0, |v| v << 63);
                let down = !(a[w] ^ b[w]);
                let across = !(a[w] ^ next(a));
                let both = down & across & !(next(a) ^ next(b));
                // Only blocks whose left column is below n - 1.
                let valid = if (w + 1) * 64 < n {
                    u64::MAX
                } else {
                    let left = (n - 1).saturating_sub(w * 64);
                    if left >= 64 {
                        u64::MAX
                    } else {
                        (1u64 << left) - 1
                    }
                };
                score += 3 * (both & valid).count_ones();
            }
        }
        let dark: u32 = self.rows.bits.iter().map(|w| w.count_ones()).sum();
        let (dark, total) = (i64::from(dark), (n * n) as i64);
        let k = ((dark * 20 - total * 10).abs() + total - 1) / total - 1;
        score + 10 * k.max(0) as u32
    }
}

/// The penalties of one line of `n` modules: its runs of five or more alike,
/// and its finder-like stretches (dark-light 1:1:3:1:1 with four light on
/// one side, the symbol's outside light).
fn line_penalty(line: &[u64], n: usize) -> u32 {
    const AFTER: u32 = 0b101_1101_0000;
    const BEFORE: u32 = 0b000_0101_1101;
    let mut score = 0;
    let mut run = 0u32;
    let mut prev = false;
    let mut window = 0u32;
    for i in 0..n + 4 {
        let on = i < n && (line[i / 64] >> (i % 64)) & 1 == 1;
        if i < n {
            if i > 0 && on == prev {
                run += 1;
            } else {
                if run >= 5 {
                    score += 3 + (run - 5);
                }
                run = 1;
            }
            prev = on;
        }
        window = ((window << 1) | u32::from(on)) & 0x7FF;
        if window == AFTER {
            score += 40;
        }
        if i < n && window == BEFORE {
            score += 40;
        }
    }
    if run >= 5 {
        score += 3 + (run - 5);
    }
    score
}

/// Whether mask `mask` flips the module at column `x`, row `y`.
fn masks(mask: u8, x: usize, y: usize) -> bool {
    match mask {
        0 => (x + y) % 2 == 0,
        1 => y % 2 == 0,
        2 => x % 3 == 0,
        3 => (x + y) % 3 == 0,
        4 => (x / 3 + y / 2) % 2 == 0,
        5 => x * y % 2 + x * y % 3 == 0,
        6 => (x * y % 2 + x * y % 3) % 2 == 0,
        _ => ((x + y) % 2 + x * y % 3) % 2 == 0,
    }
}

/// A symbol under construction: its modules and which are function
/// modules.
struct Grid {
    size: usize,
    dark: Vec<bool>,
    function: Vec<bool>,
}

impl Grid {
    fn new(size: usize) -> Grid {
        Grid {
            size,
            dark: vec![false; size * size],
            function: vec![false; size * size],
        }
    }

    #[inline]
    fn at(&self, x: usize, y: usize) -> usize {
        y * self.size + x
    }

    fn set_function(&mut self, x: usize, y: usize, dark: bool) {
        let i = self.at(x, y);
        self.dark[i] = dark;
        self.function[i] = true;
    }

    /// A finder centred on `(cx, cy)` and its separator, clipped to the
    /// symbol.
    fn finder(&mut self, cx: isize, cy: isize) {
        for dy in -4isize..=4 {
            for dx in -4isize..=4 {
                let (x, y) = (cx + dx, cy + dy);
                let n = self.size as isize;
                if (0..n).contains(&x) && (0..n).contains(&y) {
                    let d = dx.abs().max(dy.abs());
                    self.set_function(x as usize, y as usize, d != 2 && d != 4);
                }
            }
        }
    }

    fn alignment(&mut self, cx: usize, cy: usize) {
        for dy in -2isize..=2 {
            for dx in -2isize..=2 {
                let d = dx.abs().max(dy.abs());
                let (x, y) = (cx as isize + dx, cy as isize + dy);
                self.set_function(x as usize, y as usize, d != 1);
            }
        }
    }

    /// Lays out every function pattern of `version`, format bits left
    /// light for now.
    fn functions(&mut self, version: u8, scratch: &mut Vec<usize>) {
        let size = self.size;
        for i in 0..size {
            self.set_function(6, i, i % 2 == 0);
            self.set_function(i, 6, i % 2 == 0);
        }
        let last = size as isize - 4;
        self.finder(3, 3);
        self.finder(last, 3);
        self.finder(3, last);
        alignment_positions(version, scratch);
        let n = scratch.len();
        for i in 0..n {
            for j in 0..n {
                let corner = (i == 0 && j == 0) || (i == 0 && j == n - 1) || (i == n - 1 && j == 0);
                if !corner {
                    self.alignment(scratch[i], scratch[j]);
                }
            }
        }
        self.format(0);
        self.version(version);
    }

    /// Writes the format bits `bits` in both their places, and the dark
    /// module.
    fn format(&mut self, bits: u32) {
        for (x, y, i) in format_places(self.size) {
            self.set_function(x, y, (bits >> i) & 1 == 1);
        }
        self.set_function(8, self.size - 8, true);
    }

    fn version(&mut self, version: u8) {
        if version < 7 {
            return;
        }
        let bits = version_bits(version);
        for i in 0..18 {
            let dark = (bits >> i) & 1 == 1;
            let a = self.size - 11 + i % 3;
            let b = i / 3;
            self.set_function(a, b, dark);
            self.set_function(b, a, dark);
        }
    }

    /// Lays `codewords` along the zigzag, skipping function modules.
    fn place(&mut self, codewords: &[u8]) {
        let size = self.size;
        let total = codewords.len() * 8;
        let mut i = 0;
        let mut right = size as isize - 1;
        while right >= 1 {
            if right == 6 {
                right = 5;
            }
            for vert in 0..size {
                for j in 0..2 {
                    let x = (right - j) as usize;
                    let upward = (right + 1) & 2 == 0;
                    let y = if upward { size - 1 - vert } else { vert };
                    let at = self.at(x, y);
                    if !self.function[at] && i < total {
                        self.dark[at] = (codewords[i >> 3] >> (7 - (i & 7))) & 1 == 1;
                        i += 1;
                    }
                }
            }
            right -= 2;
        }
    }

    /// Flips the data modules mask `mask` covers.
    fn apply_mask(&mut self, mask: u8) {
        for y in 0..self.size {
            for x in 0..self.size {
                let at = self.at(x, y);
                if !self.function[at] && masks(mask, x, y) {
                    self.dark[at] = !self.dark[at];
                }
            }
        }
    }

    /// The penalty the standard scores the symbol at, module by module: what
    /// [`MaskScorer`] computes a word at a time.
    #[cfg(test)]
    fn penalty(&self) -> u32 {
        let n = self.size;
        let mut score = 0u32;
        let get = |x: usize, y: usize| self.dark[y * n + x];
        // Runs of five or more alike, and finder-like stretches, along rows
        // and columns.
        for transpose in [false, true] {
            for a in 0..n {
                let module = |b: usize| if transpose { get(a, b) } else { get(b, a) };
                let mut run = 1;
                for b in 1..n {
                    if module(b) == module(b - 1) {
                        run += 1;
                    } else {
                        if run >= 5 {
                            score += 3 + (run - 5);
                        }
                        run = 1;
                    }
                }
                if run >= 5 {
                    score += 3 + (run - 5);
                }
                // 1:1:3:1:1 dark-light, with four light on either side.
                const FINDER: [bool; 7] = [true, false, true, true, true, false, true];
                for b in 0..n.saturating_sub(6) {
                    if (0..7).all(|k| module(b + k) == FINDER[k]) {
                        let light = |from: isize, to: isize| {
                            (from..to).all(|k| k < 0 || k >= n as isize || !module(k as usize))
                        };
                        let b = b as isize;
                        if light(b - 4, b) {
                            score += 40;
                        }
                        if light(b + 7, b + 11) {
                            score += 40;
                        }
                    }
                }
            }
        }
        // Blocks of two by two alike.
        for y in 0..n - 1 {
            for x in 0..n - 1 {
                let c = get(x, y);
                if c == get(x + 1, y) && c == get(x, y + 1) && c == get(x + 1, y + 1) {
                    score += 3;
                }
            }
        }
        // How far the dark share strays from half.
        let dark = self.dark.iter().filter(|&&d| d).count() as i64;
        let total = (n * n) as i64;
        let k = ((dark * 20 - total * 10).abs() + total - 1) / total - 1;
        score + 10 * k.max(0) as u32
    }
}

impl QrCode {
    /// The smallest symbol holding `text` at `ecc` or more: the correction
    /// is raised while the text still fits the version it needs.
    pub fn encode(text: &str, ecc: QrEcc) -> Result<QrCode, QrError> {
        let mode = QrMode::of(text);
        let len = match mode {
            QrMode::Byte => text.len(),
            _ => text.chars().count(),
        };
        let needs = |version: u8| 4 + mode.count_bits(version) + data_bits(mode, len);
        let version = (1..=40u8)
            .find(|&v| needs(v) <= data_codewords(v, ecc) * 8 && len < (1 << mode.count_bits(v)))
            .ok_or(QrError::TooLong)?;
        let mut ecc = ecc;
        for higher in QrEcc::ALL {
            if higher > ecc && needs(version) <= data_codewords(version, higher) * 8 {
                ecc = higher;
            }
        }
        let capacity = data_codewords(version, ecc);
        let mut bits = Bits::with_capacity(capacity);
        bits.push(mode.indicator(), 4);
        bits.push(len as u32, mode.count_bits(version));
        let bytes = text.as_bytes();
        match mode {
            QrMode::Numeric => {
                for chunk in bytes.chunks(3) {
                    let v = chunk
                        .iter()
                        .fold(0u32, |v, &d| v * 10 + u32::from(d - b'0'));
                    bits.push(v, [0, 4, 7, 10][chunk.len()]);
                }
            }
            QrMode::Alphanumeric => {
                for pair in bytes.chunks(2) {
                    let a = alphanumeric(pair[0]).unwrap_or(0);
                    match pair.get(1) {
                        Some(&b) => bits.push(a * 45 + alphanumeric(b).unwrap_or(0), 11),
                        None => bits.push(a, 6),
                    }
                }
            }
            QrMode::Byte => {
                for &b in bytes {
                    bits.push(u32::from(b), 8);
                }
            }
        }
        // The terminator, up to four zeros; zeros to a byte; then the pad
        // bytes in turn.
        let room = capacity * 8;
        bits.push(0, (room - bits.len).min(4));
        bits.push(0, (8 - bits.len % 8) % 8);
        let mut pad = 0xEC;
        while bits.bytes.len() < capacity {
            bits.push(pad, 8);
            pad ^= 0xEC ^ 0x11;
        }
        let codewords = interleave(&bits.bytes, version, ecc);

        let size = usize::from(version) * 4 + 17;
        let mut grid = Grid::new(size);
        let mut scratch = Vec::new();
        grid.functions(version, &mut scratch);
        grid.place(&codewords);
        let mut scorer = MaskScorer::new(&grid);
        let mut best = (u32::MAX, 0u8);
        for mask in 0..8u8 {
            let score = scorer.score(mask, format_bits(ecc, mask));
            if score < best.0 {
                best = (score, mask);
            }
        }
        let mask = best.1;
        grid.apply_mask(mask);
        grid.format(format_bits(ecc, mask));
        Ok(QrCode {
            version,
            size,
            ecc,
            mask,
            mode,
            modules: grid.dark.into_boxed_slice(),
        })
    }

    /// Its version, 1 to 40.
    pub fn version(&self) -> u8 {
        self.version
    }

    /// How many modules it is across and down.
    pub fn size(&self) -> usize {
        self.size
    }

    /// The correction it was made at: the one asked for, or higher.
    pub fn ecc(&self) -> QrEcc {
        self.ecc
    }

    /// The mask it was made with, 0 to 7.
    pub fn mask(&self) -> u8 {
        self.mask
    }

    /// The mode its text was packed in.
    pub fn mode(&self) -> QrMode {
        self.mode
    }

    /// Whether the module at column `x`, row `y` is dark; outside, light.
    pub fn dark(&self, x: usize, y: usize) -> bool {
        x < self.size && y < self.size && self.modules[y * self.size + x]
    }

    /// The symbol drawn as one quad batch, `dark` modules over a `light`
    /// square with `quiet` modules of quiet zone round it, in a drawing
    /// space a module a unit.
    pub fn drawing(&self, dark: Rgba, light: Rgba, quiet: usize) -> Drawing {
        let side = (self.size + 2 * quiet) as f32;
        let q = quiet as f32;
        let mut quads = Vec::with_capacity(self.size * 4 + 1);
        quads.push(Quad {
            rect: Rect::new(0.0, 0.0, side, side),
            color: light,
            radius: 0.0,
            border: Border::NONE,
        });
        for y in 0..self.size {
            let row = &self.modules[y * self.size..(y + 1) * self.size];
            let mut x = 0;
            while x < self.size {
                if !row[x] {
                    x += 1;
                    continue;
                }
                let start = x;
                while x < self.size && row[x] {
                    x += 1;
                }
                quads.push(Quad {
                    rect: Rect::new(q + start as f32, q + y as f32, (x - start) as f32, 1.0),
                    color: dark,
                    radius: 0.0,
                    border: Border::NONE,
                });
            }
        }
        let batch = Primitive::Quads(QuadBatch::new(Arc::<[Quad]>::from(quads)));
        Drawing::new(vec![batch], Vec2::new(side, side))
    }
}

/// The drawing of no symbol: the `light` square alone, a unit across.
pub fn blank_drawing(light: Rgba) -> Drawing {
    let square = Primitive::Quad(Quad {
        rect: Rect::new(0.0, 0.0, 1.0, 1.0),
        color: light,
        radius: 0.0,
        border: Border::NONE,
    });
    Drawing::new(vec![square], Vec2::new(1.0, 1.0))
}

/// `data` split into `version`'s blocks at `ecc`, each followed by its check
/// codewords, interleaved as the symbol carries them.
fn interleave(data: &[u8], version: u8, ecc: QrEcc) -> Vec<u8> {
    let (v, e) = (usize::from(version), ecc.index());
    let blocks = usize::from(BLOCKS[e][v]);
    let check = usize::from(ECC_PER_BLOCK[e][v]);
    let raw = raw_modules(version) / 8;
    let short_blocks = blocks - raw % blocks;
    let short_len = raw / blocks;
    let divisor = rs_divisor(check);
    let mut split: Vec<(Vec<u8>, Vec<u8>)> = Vec::with_capacity(blocks);
    let mut at = 0;
    let mut rem = Vec::with_capacity(check);
    for i in 0..blocks {
        let len = short_len - check + usize::from(i >= short_blocks);
        let block = data[at..at + len].to_vec();
        at += len;
        rs_remainder(&block, &divisor, &mut rem);
        split.push((block, rem.clone()));
    }
    let mut out = Vec::with_capacity(raw);
    let longest = short_len - check + 1;
    for i in 0..longest {
        for (block, _) in &split {
            if let Some(&b) = block.get(i) {
                out.push(b);
            }
        }
    }
    for i in 0..check {
        for (_, check) in &split {
            out.push(check[i]);
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Reads `code` back: its format bits, its codewords unmasked off the
    /// zigzag, each block checked by its syndromes, and its text.
    fn decode(code: &QrCode) -> (QrEcc, u8, String) {
        let n = code.size;
        // Format bits, from the copy round the top-left finder.
        let mut bits = 0u32;
        let read = |x, y| u32::from(code.dark(x, y));
        for i in 0..=5 {
            bits |= read(8, i) << i;
        }
        bits |= read(8, 7) << 6 | read(8, 8) << 7 | read(7, 8) << 8;
        for i in 9..15 {
            bits |= read(14 - i, 8) << i;
        }
        let mut second = 0u32;
        for i in 0..8 {
            second |= read(n - 1 - i, 8) << i;
        }
        for i in 8..15 {
            second |= read(8, n - 15 + i) << i;
        }
        assert_eq!(bits, second, "both copies agree");
        let (ecc, mask) = QrEcc::ALL
            .iter()
            .flat_map(|&e| (0..8).map(move |m| (e, m)))
            .find(|&(e, m)| format_bits(e, m) == bits)
            .expect("the format bits decode");
        assert!(code.dark(8, n - 8), "the dark module");
        if code.version >= 7 {
            let mut v = 0u32;
            let mut w = 0u32;
            for i in 0..18 {
                v |= read(n - 11 + i % 3, i / 3) << i;
                w |= read(i / 3, n - 11 + i % 3) << i;
            }
            assert_eq!(v, version_bits(code.version));
            assert_eq!(w, v);
        }
        // Rebuild the function map and read the zigzag.
        let mut grid = Grid::new(n);
        grid.functions(code.version, &mut Vec::new());
        let raw = raw_modules(code.version) / 8;
        let mut codewords = vec![0u8; raw];
        let mut i = 0;
        let mut right = n as isize - 1;
        while right >= 1 {
            if right == 6 {
                right = 5;
            }
            for vert in 0..n {
                for j in 0..2 {
                    let x = (right - j) as usize;
                    let upward = (right + 1) & 2 == 0;
                    let y = if upward { n - 1 - vert } else { vert };
                    if !grid.function[grid.at(x, y)] && i < raw * 8 {
                        let bit = code.dark(x, y) ^ masks(mask, x, y);
                        codewords[i >> 3] |= u8::from(bit) << (7 - (i & 7));
                        i += 1;
                    }
                }
            }
            right -= 2;
        }
        // Undo the interleaving and check each block.
        let (v, e) = (usize::from(code.version), ecc.index());
        let blocks = usize::from(BLOCKS[e][v]);
        let check = usize::from(ECC_PER_BLOCK[e][v]);
        let short_blocks = blocks - raw % blocks;
        let short_len = raw / blocks;
        let mut split: Vec<Vec<u8>> = (0..blocks)
            .map(|_| Vec::with_capacity(short_len + 1))
            .collect();
        let mut at = 0;
        for i in 0..short_len - check + 1 {
            for (b, block) in split.iter_mut().enumerate() {
                if i < short_len - check || b >= short_blocks {
                    block.push(codewords[at]);
                    at += 1;
                }
            }
        }
        let data_lens: Vec<usize> = split.iter().map(Vec::len).collect();
        for _ in 0..check {
            for block in split.iter_mut() {
                block.push(codewords[at]);
                at += 1;
            }
        }
        let mut data = Vec::new();
        for (block, &len) in split.iter().zip(&data_lens) {
            // Every syndrome of a whole codeword is zero.
            let mut root = 1u8;
            for _ in 0..check {
                let s = block.iter().fold(0u8, |acc, &c| gf_mul(acc, root) ^ c);
                assert_eq!(s, 0, "a block's syndrome");
                root = gf_mul(root, 2);
            }
            data.extend_from_slice(&block[..len]);
        }
        // Parse the one segment.
        let mut pos = 0usize;
        let mut take = |bits: usize| -> u32 {
            let mut v = 0;
            for _ in 0..bits {
                v = (v << 1) | u32::from((data[pos >> 3] >> (7 - (pos & 7))) & 1);
                pos += 1;
            }
            v
        };
        let mode = match take(4) {
            1 => QrMode::Numeric,
            2 => QrMode::Alphanumeric,
            4 => QrMode::Byte,
            m => panic!("mode {m}"),
        };
        let count = take(mode.count_bits(code.version)) as usize;
        let mut out = Vec::new();
        match mode {
            QrMode::Numeric => {
                let mut left = count;
                while left > 0 {
                    let digits = left.min(3);
                    let v = take([0, 4, 7, 10][digits]);
                    out.extend(format!("{v:0digits$}").bytes());
                    left -= digits;
                }
            }
            QrMode::Alphanumeric => {
                const SET: &[u8] = b"0123456789ABCDEFGHIJKLMNOPQRSTUVWXYZ $%*+-./:";
                let mut left = count;
                while left >= 2 {
                    let v = take(11) as usize;
                    out.push(SET[v / 45]);
                    out.push(SET[v % 45]);
                    left -= 2;
                }
                if left == 1 {
                    out.push(SET[take(6) as usize]);
                }
            }
            QrMode::Byte => {
                for _ in 0..count {
                    out.push(take(8) as u8);
                }
            }
        }
        (ecc, mask, String::from_utf8(out).expect("utf-8"))
    }

    #[test]
    fn format_and_version_bits_match_the_standard() {
        assert_eq!(format_bits(QrEcc::Low, 0), 0b111011111000100);
        assert_eq!(format_bits(QrEcc::Medium, 0), 0b101010000010010);
        assert_eq!(format_bits(QrEcc::Quartile, 0), 0b011010101011111);
        assert_eq!(format_bits(QrEcc::High, 0), 0b001011010001001);
        assert_eq!(format_bits(QrEcc::Low, 4), 0b110011000101111);
        assert_eq!(version_bits(7), 0b000111110010010100);
        assert_eq!(version_bits(40), 0b101000110001101001);
    }

    #[test]
    fn capacities_match_the_standard() {
        assert_eq!(data_codewords(1, QrEcc::Low), 19);
        assert_eq!(data_codewords(1, QrEcc::High), 9);
        assert_eq!(data_codewords(10, QrEcc::Medium), 216);
        assert_eq!(data_codewords(40, QrEcc::Low), 2956);
        assert_eq!(data_codewords(40, QrEcc::High), 1276);
        let mut at = Vec::new();
        alignment_positions(7, &mut at);
        assert_eq!(at, [6, 22, 38]);
        alignment_positions(32, &mut at);
        assert_eq!(at, [6, 34, 60, 86, 112, 138]);
        alignment_positions(40, &mut at);
        assert_eq!(at, [6, 30, 58, 86, 114, 142, 170]);
    }

    #[test]
    fn hello_world_packs_and_checks_as_the_standard_shows() {
        // "HELLO WORLD" at 1-Q: its data codewords and their check bytes.
        let mut bits = Bits::with_capacity(13);
        bits.push(0b0010, 4);
        bits.push(11, 9);
        for pair in b"HELLO WORLD".chunks(2) {
            let a = alphanumeric(pair[0]).unwrap();
            match pair.get(1) {
                Some(&b) => bits.push(a * 45 + alphanumeric(b).unwrap(), 11),
                None => bits.push(a, 6),
            }
        }
        bits.push(0, 4);
        bits.push(0, (8 - bits.len % 8) % 8);
        let mut pad = 0xEC;
        while bits.bytes.len() < 13 {
            bits.push(pad, 8);
            pad ^= 0xEC ^ 0x11;
        }
        assert_eq!(
            bits.bytes,
            [
                0x20, 0x5B, 0x0B, 0x78, 0xD1, 0x72, 0xDC, 0x4D, 0x43, 0x40, 0xEC, 0x11, 0xEC
            ]
        );
        let mut check = Vec::new();
        rs_remainder(&bits.bytes, &rs_divisor(13), &mut check);
        assert_eq!(
            check,
            [168, 72, 22, 82, 217, 54, 156, 0, 46, 15, 180, 122, 16]
        );
        let code = QrCode::encode("HELLO WORLD", QrEcc::Quartile).unwrap();
        assert_eq!(
            (code.version(), code.size(), code.mode()),
            (1, 21, QrMode::Alphanumeric)
        );
        assert_eq!(
            decode(&code),
            (QrEcc::Quartile, code.mask(), "HELLO WORLD".into())
        );
    }

    #[test]
    fn every_mode_and_level_reads_back() {
        let texts = [
            "01234567",
            "3141592653589793238462643383279502884197169399375105820974944592",
            "HTTPS://VISO.DEV/QR?A=1",
            "https://viso.dev/docs/widgets#qr-code — 二维码 ✓",
            "",
        ];
        for text in texts {
            for ecc in QrEcc::ALL {
                let code = QrCode::encode(text, ecc).unwrap();
                let (read_ecc, mask, read) = decode(&code);
                assert_eq!(read, text);
                assert!(read_ecc >= ecc);
                assert_eq!((read_ecc, mask), (code.ecc(), code.mask()));
            }
        }
        assert_eq!(QrMode::of("0123"), QrMode::Numeric);
        assert_eq!(QrMode::of("AB-12"), QrMode::Alphanumeric);
        assert_eq!(QrMode::of("ab"), QrMode::Byte);
    }

    #[test]
    fn long_texts_climb_versions_and_carry_version_information() {
        let text: String = (0..1200)
            .map(|i| char::from(b'a' + (i % 26) as u8))
            .collect();
        let code = QrCode::encode(&text, QrEcc::Medium).unwrap();
        assert!(code.version() >= 7);
        assert_eq!(decode(&code).2, text);
        let most: String = "7".repeat(7089);
        let code = QrCode::encode(&most, QrEcc::Low).unwrap();
        assert_eq!(code.version(), 40);
        assert_eq!(decode(&code).2, most);
        assert_eq!(
            QrCode::encode(&"7".repeat(7090), QrEcc::Low),
            Err(QrError::TooLong)
        );
    }

    #[test]
    fn the_word_scorer_scores_as_the_module_scorer_does() {
        for (text, ecc) in [
            ("HELLO WORLD", QrEcc::Quartile),
            ("https://viso.dev/x/42", QrEcc::Medium),
            (&"q".repeat(300) as &str, QrEcc::Low),
            (&"9".repeat(1500) as &str, QrEcc::High),
        ] {
            let code = QrCode::encode(text, ecc).unwrap();
            let mut grid = Grid::new(code.size);
            grid.functions(code.version, &mut Vec::new());
            grid.dark.copy_from_slice(&code.modules);
            grid.apply_mask(code.mask);
            for (x, y, _) in format_places(code.size) {
                let at = grid.at(x, y);
                grid.dark[at] = false;
            }
            let mut scorer = MaskScorer::new(&grid);
            for mask in 0..8 {
                let format = format_bits(code.ecc, mask);
                let fast = scorer.score(mask, format);
                grid.apply_mask(mask);
                grid.format(format);
                assert_eq!(fast, grid.penalty(), "{text:.12} mask {mask}");
                grid.apply_mask(mask);
                for (x, y, _) in format_places(code.size) {
                    let at = grid.at(x, y);
                    grid.dark[at] = false;
                }
            }
        }
    }

    #[test]
    fn a_short_text_is_raised_to_the_highest_correction_it_fits() {
        let code = QrCode::encode("1", QrEcc::Low).unwrap();
        assert_eq!((code.version(), code.ecc()), (1, QrEcc::High));
    }

    #[test]
    fn finders_and_timing_sit_where_readers_look() {
        let code = QrCode::encode("finder", QrEcc::Medium).unwrap();
        let n = code.size();
        for (ox, oy) in [(0, 0), (n - 7, 0), (0, n - 7)] {
            for d in 0..7 {
                assert!(code.dark(ox + d, oy) && code.dark(ox, oy + d));
                assert!(code.dark(ox + 3, oy + 3));
            }
            assert!(!code.dark(ox + 1, oy + 1) && code.dark(ox + 2, oy + 2));
        }
        for i in 8..n - 8 {
            assert_eq!(code.dark(i, 6), i % 2 == 0);
            assert_eq!(code.dark(6, i), i % 2 == 0);
        }
    }

    #[test]
    fn its_drawing_is_one_batch_of_runs_over_its_quiet_zone() {
        let code = QrCode::encode("viso", QrEcc::Medium).unwrap();
        let drawing = code.drawing(
            Rgba::new(0.0, 0.0, 0.0, 1.0),
            Rgba::new(1.0, 1.0, 1.0, 1.0),
            4,
        );
        assert_eq!(drawing.extent(), Vec2::new(29.0, 29.0));
        let [Primitive::Quads(batch)] = &drawing.primitives()[..] else {
            panic!("one batch");
        };
        let dark: f32 = batch.quads[1..].iter().map(|q| q.rect.w).sum();
        let modules = (0..21)
            .flat_map(|y| (0..21).map(move |x| (x, y)))
            .filter(|&(x, y)| code.dark(x, y))
            .count();
        assert_eq!(dark as usize, modules);
        assert!(batch.quads.len() < modules, "runs merge");
    }
}
