//! The entropy-coded scan: pixel rows converted to YCbCr planes one MCU row
//! at a time, each block transformed, quantized and Huffman coded.
//!
//! A band is a run of MCU rows coded on its own: its DC predictions start
//! from zero and its bits end padded to a byte, so bands coded apart join
//! with a restart marker between them.

use super::dct::{Block, Quantizer};
use super::huffman::Codes;

/// How a frame's samples are laid out: the input's pixels, the MCU and the
/// blocks in it.
pub(super) struct Frame<'a> {
    pub(super) pixels: &'a [u8],
    pub(super) width: usize,
    pub(super) height: usize,
    /// Bytes per input pixel: 1 gray, 3 RGB, 4 RGBA.
    pub(super) channels: usize,
    /// Whether the frame codes luminance alone.
    pub(super) gray: bool,
    /// Luminance blocks per MCU across and down; chrominance has one each.
    pub(super) h: usize,
    pub(super) v: usize,
    pub(super) mcu_cols: usize,
    pub(super) mcu_rows: usize,
}

impl Frame<'_> {
    /// Pixels across an MCU.
    pub(super) fn mcu_width(&self) -> usize {
        8 * self.h
    }

    /// Pixel rows down an MCU.
    pub(super) fn mcu_height(&self) -> usize {
        8 * self.v
    }
}

/// Where a scan's symbols go: written with their codes, or counted to build
/// tables that code them best.
pub(super) trait Symbols {
    /// The DC difference of a block of table `table` (0 luminance, 1
    /// chrominance): its magnitude category and that many extra bits.
    fn dc(&mut self, table: usize, size: u32, bits: u32);
    /// An AC symbol (zero run in the high nibble, category in the low) and
    /// its extra bits.
    fn ac(&mut self, table: usize, symbol: u32, size: u32, bits: u32);
}

/// Symbol counts per table: `dc[t]` and `ac[t]` for table `t`.
#[derive(Clone)]
pub(super) struct Counts {
    pub(super) dc: [[u64; 256]; 2],
    pub(super) ac: [[u64; 256]; 2],
}

impl Default for Counts {
    fn default() -> Self {
        Counts {
            dc: [[0; 256]; 2],
            ac: [[0; 256]; 2],
        }
    }
}

impl Counts {
    /// Adds `other`'s counts to these.
    pub(super) fn add(&mut self, other: &Counts) {
        for (a, b) in self.dc.iter_mut().zip(&other.dc) {
            a.iter_mut().zip(b).for_each(|(a, b)| *a += b);
        }
        for (a, b) in self.ac.iter_mut().zip(&other.ac) {
            a.iter_mut().zip(b).for_each(|(a, b)| *a += b);
        }
    }
}

impl Symbols for Counts {
    #[inline(always)]
    fn dc(&mut self, table: usize, size: u32, _bits: u32) {
        self.dc[table][size as usize] += 1;
    }

    #[inline(always)]
    fn ac(&mut self, table: usize, symbol: u32, _size: u32, _bits: u32) {
        self.ac[table][symbol as usize & 0xff] += 1;
    }
}

/// The codes a scan writes with, per table.
pub(super) struct Coding {
    pub(super) dc: [Codes; 2],
    pub(super) ac: [Codes; 2],
}

/// Bits written MSB first into bytes, a `0x00` stuffed after each `0xFF`.
pub(super) struct Writer<'a> {
    coding: &'a Coding,
    out: Vec<u8>,
    /// The pending bits, the last `filled` of them valid.
    acc: u64,
    filled: u32,
}

impl<'a> Writer<'a> {
    pub(super) fn new(coding: &'a Coding, capacity: usize) -> Writer<'a> {
        Writer {
            coding,
            out: Vec::with_capacity(capacity),
            acc: 0,
            filled: 0,
        }
    }

    /// Appends the low `len` bits of `value` (`len` at most 32, the bits
    /// above it clear).
    #[inline(always)]
    fn put(&mut self, value: u32, len: u32) {
        self.acc = (self.acc << len) | u64::from(value);
        self.filled += len;
        if self.filled >= 32 {
            self.filled -= 32;
            self.word((self.acc >> self.filled) as u32);
        }
    }

    /// Writes 32 bits, stuffing any `0xFF` byte.
    #[inline(always)]
    fn word(&mut self, w: u32) {
        // A byte of `w` is 0xFF where one of `!w` is zero.
        let n = !w;
        if n.wrapping_sub(0x0101_0101) & !n & 0x8080_8080 == 0 {
            self.out.extend_from_slice(&w.to_be_bytes());
        } else {
            for b in w.to_be_bytes() {
                self.byte(b);
            }
        }
    }

    fn byte(&mut self, b: u8) {
        self.out.push(b);
        if b == 0xff {
            self.out.push(0);
        }
    }

    /// The bytes written, the last padded with one bits.
    pub(super) fn finish(mut self) -> Vec<u8> {
        let pad = (8 - self.filled % 8) % 8;
        self.put((1 << pad) - 1, pad);
        while self.filled > 0 {
            self.filled -= 8;
            self.byte((self.acc >> self.filled) as u8);
        }
        self.out
    }
}

impl Symbols for Writer<'_> {
    #[inline(always)]
    fn dc(&mut self, table: usize, size: u32, bits: u32) {
        let c = self.coding.dc[table].0[size as usize];
        self.put((c & 0xffff) << size | bits, (c >> 16) + size);
    }

    #[inline(always)]
    fn ac(&mut self, table: usize, symbol: u32, size: u32, bits: u32) {
        let c = self.coding.ac[table].0[symbol as usize & 0xff];
        self.put((c & 0xffff) << size | bits, (c >> 16) + size);
    }
}

/// A value's magnitude category and its extra bits: the category's low
/// bits of the value, or of the value minus one when it is negative.
#[inline(always)]
fn category(v: i32) -> (u32, u32) {
    let size = 32 - v.unsigned_abs().leading_zeros();
    let bits = (v + (v >> 31)) as u32 & ((1u32 << size) - 1);
    (size, bits)
}

/// One quantized block, zigzag order, its nonzero coefficients marked in
/// `mask`: the DC difference from `pred`, then each nonzero AC coefficient
/// with the run of zeros before it, and an end of block unless the last
/// coefficient is nonzero.
#[inline(always)]
fn code_block<S: Symbols>(s: &mut S, table: usize, zz: &[i16; 64], mask: u64, pred: &mut i32) {
    let dc = i32::from(zz[0]);
    let (size, bits) = category(dc - *pred);
    *pred = dc;
    s.dc(table, size, bits);
    let mut rest = mask & !1;
    let mut last = 0u32;
    while rest != 0 {
        let k = rest.trailing_zeros();
        rest &= rest - 1;
        let mut run = k - last - 1;
        last = k;
        while run >= 16 {
            s.ac(table, 0xf0, 0, 0);
            run -= 16;
        }
        let (size, bits) = category(i32::from(zz[k as usize]));
        s.ac(table, run << 4 | size, size, bits);
    }
    if last != 63 {
        s.ac(table, 0x00, 0, 0);
    }
}

/// The planes of one MCU row, the edges replicated out to whole MCUs.
struct Planes {
    /// Plane width: whole MCUs.
    stride: usize,
    y: Vec<u8>,
    /// Chrominance at full resolution.
    cb: Vec<u8>,
    cr: Vec<u8>,
    /// Chrominance subsampled to one block per MCU; empty when it is not
    /// subsampled.
    sub_cb: Vec<u8>,
    sub_cr: Vec<u8>,
}

/// Codes the MCU rows `rows` of `frame` into `s`.
pub(super) fn code_band<S: Symbols>(
    frame: &Frame,
    quant: &[Quantizer; 2],
    rows: std::ops::Range<usize>,
    s: &mut S,
) {
    let stride = frame.mcu_cols * frame.mcu_width();
    let full = stride * frame.mcu_height();
    let chroma = if frame.gray { 0 } else { full };
    let sub = if frame.gray || (frame.h, frame.v) == (1, 1) {
        0
    } else {
        frame.mcu_cols * 64
    };
    let mut p = Planes {
        stride,
        y: vec![0; full],
        cb: vec![0; chroma],
        cr: vec![0; chroma],
        sub_cb: vec![0; sub],
        sub_cr: vec![0; sub],
    };
    let mut pred = [0i32; 3];
    let mut zz = [0i16; 64];
    for row in rows {
        fill(frame, row, &mut p);
        for mx in 0..frame.mcu_cols {
            for by in 0..frame.v {
                for bx in 0..frame.h {
                    let mut b = load(&p.y, stride, by * 8, (mx * frame.h + bx) * 8);
                    let mask = quant[0].quantize(&mut b, &mut zz);
                    code_block(s, 0, &zz, mask, &mut pred[0]);
                }
            }
            if frame.gray {
                continue;
            }
            let (cb, cr, cs) = if sub == 0 {
                (&p.cb, &p.cr, stride)
            } else {
                (&p.sub_cb, &p.sub_cr, frame.mcu_cols * 8)
            };
            for (c, plane) in [cb, cr].into_iter().enumerate() {
                let mut b = load(plane, cs, 0, mx * 8);
                let mask = quant[1].quantize(&mut b, &mut zz);
                code_block(s, 1, &zz, mask, &mut pred[1 + c]);
            }
        }
    }
}

/// The 8×8 block at row `y0`, column `x0` of a plane, level-shifted.
#[inline(always)]
fn load(plane: &[u8], stride: usize, y0: usize, x0: usize) -> Block {
    let mut b = [[0.0f32; 8]; 8];
    for (y, row) in b.iter_mut().enumerate() {
        let start = (y0 + y) * stride + x0;
        let src: &[u8; 8] = plane[start..start + 8].try_into().expect("8 samples");
        for (o, &s) in row.iter_mut().zip(src) {
            *o = f32::from(s) - 128.0;
        }
    }
    b
}

/// Converts MCU row `row` of `frame` into `p`: rows past the bottom repeat
/// the last, columns past the right repeat the last, and subsampled
/// chrominance is the rounded mean of each 2×1 or 2×2 box.
fn fill(frame: &Frame, row: usize, p: &mut Planes) {
    let stride = p.stride;
    let mcu_h = frame.mcu_height();
    let line = frame.width * frame.channels;
    for r in 0..mcu_h {
        let sy = (row * mcu_h + r).min(frame.height - 1);
        let src = &frame.pixels[sy * line..(sy + 1) * line];
        let y = &mut p.y[r * stride..(r + 1) * stride];
        if frame.gray {
            gray_row(src, frame.channels, y);
            replicate(y, frame.width);
            continue;
        }
        let cb = &mut p.cb[r * stride..(r + 1) * stride];
        let cr = &mut p.cr[r * stride..(r + 1) * stride];
        match frame.channels {
            3 => ycbcr_row::<3>(src, y, cb, cr),
            _ => ycbcr_row::<4>(src, y, cb, cr),
        }
        for plane in [y, cb, cr] {
            replicate(plane, frame.width);
        }
    }
    if p.sub_cb.is_empty() {
        return;
    }
    let half = frame.mcu_cols * 8;
    for (full, sub) in [(&p.cb, &mut p.sub_cb), (&p.cr, &mut p.sub_cr)] {
        for r in 0..8 {
            let out = &mut sub[r * half..(r + 1) * half];
            if frame.v == 2 {
                let a = &full[2 * r * stride..(2 * r + 1) * stride];
                let b = &full[(2 * r + 1) * stride..(2 * r + 2) * stride];
                for ((o, a), b) in out
                    .iter_mut()
                    .zip(a.as_chunks::<2>().0)
                    .zip(b.as_chunks::<2>().0)
                {
                    let sum = u16::from(a[0]) + u16::from(a[1]) + u16::from(b[0]) + u16::from(b[1]);
                    *o = ((sum + 2) >> 2) as u8;
                }
            } else {
                let a = &full[r * stride..(r + 1) * stride];
                for (o, a) in out.iter_mut().zip(a.as_chunks::<2>().0) {
                    *o = ((u16::from(a[0]) + u16::from(a[1]) + 1) >> 1) as u8;
                }
            }
        }
    }
}

/// Repeats the sample at `width - 1` to the end of `row`.
#[inline]
fn replicate(row: &mut [u8], width: usize) {
    let last = row[width - 1];
    row[width..].fill(last);
}

/// The first channel of each pixel of `src`: the gray level.
fn gray_row(src: &[u8], channels: usize, y: &mut [u8]) {
    if channels == 1 {
        y[..src.len()].copy_from_slice(src);
    } else {
        for (o, p) in y.iter_mut().zip(src.chunks_exact(channels)) {
            *o = p[0];
        }
    }
}

/// RGB pixels of `N` bytes (alpha, if any, ignored) as full-range BT.601
/// YCbCr, in 16-bit fixed point.
#[inline(always)]
fn ycbcr_row<const N: usize>(src: &[u8], y: &mut [u8], cb: &mut [u8], cr: &mut [u8]) {
    const HALF: i32 = 1 << 15;
    const CENTER: i32 = (128 << 16) + HALF - 1;
    let px = src.as_chunks::<N>().0;
    for (((p, y), cb), cr) in px
        .iter()
        .zip(y.iter_mut())
        .zip(cb.iter_mut())
        .zip(cr.iter_mut())
    {
        let (r, g, b) = (i32::from(p[0]), i32::from(p[1]), i32::from(p[2]));
        *y = ((19_595 * r + 38_470 * g + 7_471 * b + HALF) >> 16) as u8;
        *cb = ((-11_059 * r - 21_709 * g + 32_768 * b + CENTER) >> 16) as u8;
        *cr = ((32_768 * r - 27_439 * g - 5_329 * b + CENTER) >> 16) as u8;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn categories_code_negatives_as_ones_complement() {
        assert_eq!(category(0), (0, 0));
        assert_eq!(category(1), (1, 1));
        assert_eq!(category(-1), (1, 0));
        assert_eq!(category(-3), (2, 0b00));
        assert_eq!(category(5), (3, 0b101));
        assert_eq!(category(-5), (3, 0b010));
        assert_eq!(category(-2047), (11, 0));
    }

    #[test]
    fn conversion_spans_the_full_range() {
        let src = [0, 0, 0, 255, 255, 255, 255, 0, 0, 0, 0, 255];
        let (mut y, mut cb, mut cr) = ([0; 4], [0; 4], [0; 4]);
        ycbcr_row::<3>(&src, &mut y, &mut cb, &mut cr);
        assert_eq!(y, [0, 255, 76, 29]);
        assert_eq!(cb, [128, 128, 85, 255]);
        assert_eq!(cr, [128, 128, 255, 107]);
    }

    #[test]
    fn writer_stuffs_and_pads() {
        let coding = Coding {
            dc: [Codes([0; 256]), Codes([0; 256])],
            ac: [Codes([0; 256]), Codes([0; 256])],
        };
        let mut w = Writer::new(&coding, 0);
        w.put(0xff, 8);
        w.put(0b101, 3);
        assert_eq!(w.finish(), [0xff, 0x00, 0b1011_1111]);
        let mut w = Writer::new(&coding, 0);
        w.put(0x12ff_34ff, 32);
        w.put(0xff, 8);
        assert_eq!(w.finish(), [0x12, 0xff, 0, 0x34, 0xff, 0, 0xff, 0]);
    }
}
