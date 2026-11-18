//! PIZ chunks: the 16-bit words of every channel, mapped through a table to
//! the dense range of the values in use (a bitmap says which), Haar wavelet
//! transformed per channel, then Huffman coded.
//!
//! The block: the bitmap's first and last non-zero byte and the bytes
//! between, the Huffman block's length, then the Huffman block. A 32-bit
//! sample is two words, each transformed as its own interleaved plane.

use super::{Layout, Scratch, bad, huffman};
use crate::raster::AssetError;

/// Bytes in the bitmap of 16-bit values.
const BITMAP_BYTES: usize = (1 << 16) / 8;

/// A PIZ chunk into `out`, laid out as `layout` says.
pub(super) fn decode(
    packed: &[u8],
    layout: &Layout<'_>,
    out: &mut [u8],
    scratch: &mut Scratch,
) -> Result<(), AssetError> {
    let u16_at = |i: usize| -> Result<u16, AssetError> {
        packed
            .get(i..i + 2)
            .map(|b| u16::from_le_bytes([b[0], b[1]]))
            .ok_or_else(|| bad("has a PIZ chunk cut short"))
    };
    let (min, max) = (usize::from(u16_at(0)?), usize::from(u16_at(2)?));
    let mut at = 4;
    if max >= BITMAP_BYTES {
        return Err(bad("has a PIZ bitmap past its range"));
    }
    let mut bitmap = [0u8; BITMAP_BYTES];
    if min <= max {
        let bytes = packed
            .get(at..at + max - min + 1)
            .ok_or_else(|| bad("has a PIZ chunk cut short"))?;
        bitmap[min..=max].copy_from_slice(bytes);
        at += max - min + 1;
    }
    // The values in use, in order: index `k` decodes to the `k`-th; zero is
    // always in use.
    let mut lut = vec![0u16; 1 << 16];
    let mut n = 0usize;
    for v in 0..1usize << 16 {
        if v == 0 || bitmap[v >> 3] & (1 << (v & 7)) != 0 {
            lut[n] = v as u16;
            n += 1;
        }
    }
    let max_value = (n - 1) as u16;

    let length = packed
        .get(at..at + 4)
        .map(|b| u32::from_le_bytes([b[0], b[1], b[2], b[3]]) as usize)
        .ok_or_else(|| bad("has a PIZ chunk cut short"))?;
    at += 4;
    let block = at
        .checked_add(length)
        .and_then(|end| packed.get(at..end))
        .ok_or_else(|| bad("has a PIZ Huffman block past its chunk"))?;
    if !out.len().is_multiple_of(2) {
        return Err(bad("has a PIZ chunk of odd size"));
    }
    let mut words = std::mem::take(&mut scratch.words);
    words.clear();
    words.resize(out.len() / 2, 0);
    let done = huffman::decode(block, &mut words, &mut scratch.huffman).and_then(|()| {
        // Each channel's plane, its 32-bit samples as two interleaved word
        // planes.
        let mut start = 0;
        for ch in &layout.channels {
            let per = ch.sample.size() / 2;
            let len = ch.width * ch.height * per;
            let plane = &mut words[start..start + len];
            for j in 0..per {
                wavelet_decode(
                    plane,
                    j,
                    ch.width,
                    per,
                    ch.height,
                    ch.width * per,
                    max_value,
                );
            }
            start += len;
        }
        for w in words.iter_mut() {
            *w = lut[usize::from(*w)];
        }
        let mut planar = std::mem::take(&mut scratch.work);
        let bytes = Scratch::sized(&mut planar, out.len());
        for (b, w) in bytes.as_chunks_mut::<2>().0.iter_mut().zip(words.iter()) {
            *b = w.to_le_bytes();
        }
        let done = layout.interleave(bytes, out);
        scratch.work = planar;
        done
    });
    scratch.words = words;
    done
}

/// The inverse of the 14-bit wavelet step: `l`, `h` back to `a`, `b`,
/// without wrapping, for values that fit 14 bits.
#[inline(always)]
fn decode14(l: u16, h: u16) -> (u16, u16) {
    let (l, h) = (i32::from(l as i16), i32::from(h as i16));
    let a = l + (h & 1) + (h >> 1);
    let b = a - h;
    (a as i16 as u16, b as i16 as u16)
}

/// The inverse of the 16-bit wavelet step, arithmetic modulo 2^16.
#[inline(always)]
fn decode16(l: u16, h: u16) -> (u16, u16) {
    const OFFSET: i32 = 1 << 15;
    let (m, d) = (i32::from(l), i32::from(h));
    let b = (m - (d >> 1)) & 0xffff;
    let a = (d + b - OFFSET) & 0xffff;
    (a as u16, b as u16)
}

/// The inverse 2D Haar wavelet transform, in place, of the `nx × ny`
/// plane starting at `data[base]` whose neighbours across are `ox` words
/// apart and down `oy` words apart: the coarsest level first, each level
/// undoing four-sample squares, then the odd column and row left over.
fn wavelet_decode(
    data: &mut [u16],
    base: usize,
    nx: usize,
    ox: usize,
    ny: usize,
    oy: usize,
    max: u16,
) {
    let w14 = max < 1 << 14;
    let pair = |l: u16, h: u16| if w14 { decode14(l, h) } else { decode16(l, h) };
    let n = nx.min(ny);
    if n == 0 {
        return;
    }
    let mut p = 1usize;
    while p <= n {
        p <<= 1;
    }
    p >>= 1;
    let mut p2 = p;
    p >>= 1;
    while p >= 1 {
        let (ox1, oy1) = (ox * p, oy * p);
        // Rows of squares: `py` steps by two levels' rows while a whole
        // square fits.
        let mut y = 0;
        while y + p2 <= ny {
            let py = base + y * oy;
            let mut x = 0;
            while x + p2 <= nx {
                let px = py + x * ox;
                let (p01, p10, p11) = (px + ox1, px + oy1, px + oy1 + ox1);
                let (i00, i10) = pair(data[px], data[p10]);
                let (i01, i11) = pair(data[p01], data[p11]);
                let (a, b) = pair(i00, i01);
                let (c, d) = pair(i10, i11);
                data[px] = a;
                data[p01] = b;
                data[p10] = c;
                data[p11] = d;
                x += p2;
            }
            // The odd column at the end of the row.
            if nx & p != 0 {
                let px = py + x * ox;
                let p10 = px + oy1;
                let (a, b) = pair(data[px], data[p10]);
                data[px] = a;
                data[p10] = b;
            }
            y += p2;
        }
        // The odd row at the bottom.
        if ny & p != 0 {
            let py = base + y * oy;
            let mut x = 0;
            while x + p2 <= nx {
                let px = py + x * ox;
                let p01 = px + ox1;
                let (a, b) = pair(data[px], data[p01]);
                data[px] = a;
                data[p01] = b;
                x += p2;
            }
        }
        p2 = p;
        p >>= 1;
    }
}

/// A test-only PIZ encoder: the forward transform and the block.
#[cfg(test)]
pub(super) mod encode {
    use super::super::Layout;
    use super::super::huffman::encode::encode as huffman;

    fn encode14(a: u16, b: u16) -> (u16, u16) {
        let (a, b) = (i32::from(a as i16), i32::from(b as i16));
        let m = (a + b) >> 1;
        let d = a - b;
        (m as i16 as u16, d as i16 as u16)
    }

    fn encode16(a: u16, b: u16) -> (u16, u16) {
        const OFFSET: i32 = 1 << 15;
        let ao = (i32::from(a) + OFFSET) & 0xffff;
        let mut m = (ao + i32::from(b)) >> 1;
        let d = ao - i32::from(b);
        if d < 0 {
            m = (m + OFFSET) & 0xffff;
        }
        (m as u16, (d & 0xffff) as u16)
    }

    /// The forward transform, finest level first.
    fn wavelet_encode(
        data: &mut [u16],
        base: usize,
        nx: usize,
        ox: usize,
        ny: usize,
        oy: usize,
        max: u16,
    ) {
        let w14 = max < 1 << 14;
        let pair = |a: u16, b: u16| if w14 { encode14(a, b) } else { encode16(a, b) };
        let n = nx.min(ny);
        let (mut p, mut p2) = (1usize, 2usize);
        while p2 <= n {
            let (ox1, oy1) = (ox * p, oy * p);
            let mut y = 0;
            while y + p2 <= ny {
                let py = base + y * oy;
                let mut x = 0;
                while x + p2 <= nx {
                    let px = py + x * ox;
                    let (p01, p10, p11) = (px + ox1, px + oy1, px + oy1 + ox1);
                    let (i00, i01) = pair(data[px], data[p01]);
                    let (i10, i11) = pair(data[p10], data[p11]);
                    let (a, c) = pair(i00, i10);
                    let (b, d) = pair(i01, i11);
                    data[px] = a;
                    data[p01] = b;
                    data[p10] = c;
                    data[p11] = d;
                    x += p2;
                }
                if nx & p != 0 {
                    let px = py + x * ox;
                    let p10 = px + oy1;
                    let (a, b) = pair(data[px], data[p10]);
                    data[px] = a;
                    data[p10] = b;
                }
                y += p2;
            }
            if ny & p != 0 {
                let py = base + y * oy;
                let mut x = 0;
                while x + p2 <= nx {
                    let px = py + x * ox;
                    let p01 = px + ox1;
                    let (a, b) = pair(data[px], data[p01]);
                    data[px] = a;
                    data[p01] = b;
                    x += p2;
                }
            }
            p = p2;
            p2 <<= 1;
        }
    }

    /// A PIZ chunk of `raw`, laid out as `layout` says.
    pub(in crate::hdr::exr) fn piz(raw: &[u8], layout: &Layout<'_>) -> Vec<u8> {
        // Planar words, channel by channel.
        let mut words = Vec::with_capacity(raw.len() / 2);
        let mut rows: Vec<Vec<u16>> = vec![Vec::new(); layout.channels.len()];
        let mut at = 0;
        for (c, _) in layout.rows() {
            let n = layout.channels[c].line_bytes();
            rows[c].extend(
                raw[at..at + n]
                    .as_chunks::<2>()
                    .0
                    .iter()
                    .map(|b| u16::from_le_bytes(*b)),
            );
            at += n;
        }
        for r in &rows {
            words.extend_from_slice(r);
        }
        let mut bitmap = vec![0u8; 8192];
        for &w in &words {
            bitmap[usize::from(w) >> 3] |= 1 << (w & 7);
        }
        bitmap[0] &= !1;
        let mut forward = vec![0u16; 1 << 16];
        let mut k = 0u16;
        for v in 0..1usize << 16 {
            if v == 0 || bitmap[v >> 3] & (1 << (v & 7)) != 0 {
                forward[v] = k;
                k += 1;
            }
        }
        let max = k - 1;
        for w in &mut words {
            *w = forward[usize::from(*w)];
        }
        let mut start = 0;
        for ch in &layout.channels {
            let per = ch.sample.size() / 2;
            let len = ch.width * ch.height * per;
            for j in 0..per {
                wavelet_encode(
                    &mut words[start..start + len],
                    j,
                    ch.width,
                    per,
                    ch.height,
                    ch.width * per,
                    max,
                );
            }
            start += len;
        }
        let (min_nz, max_nz) = match bitmap.iter().position(|&b| b != 0) {
            Some(lo) => (lo, bitmap.iter().rposition(|&b| b != 0).unwrap_or(lo)),
            None => (8191, 0),
        };
        let mut out = Vec::new();
        out.extend_from_slice(&(min_nz as u16).to_le_bytes());
        out.extend_from_slice(&(max_nz as u16).to_le_bytes());
        if min_nz <= max_nz {
            out.extend_from_slice(&bitmap[min_nz..=max_nz]);
        }
        let block = huffman(&words);
        out.extend_from_slice(&(block.len() as u32).to_le_bytes());
        out.extend_from_slice(&block);
        out
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_wavelet_steps_invert() {
        for (a, b) in [(0u16, 0u16), (100, 3), (16383, 0), (0, 16383), (8000, 9000)] {
            let (l, h) = encode_pair14(a, b);
            assert_eq!(decode14(l, h), (a, b));
        }
        for (a, b) in [
            (0u16, 0u16),
            (65535, 0),
            (0, 65535),
            (40000, 1234),
            (65535, 65535),
        ] {
            let (l, h) = encode_pair16(a, b);
            assert_eq!(decode16(l, h), (a, b));
        }
    }

    fn encode_pair14(a: u16, b: u16) -> (u16, u16) {
        let (a, b) = (i32::from(a as i16), i32::from(b as i16));
        (((a + b) >> 1) as i16 as u16, (a - b) as i16 as u16)
    }

    fn encode_pair16(a: u16, b: u16) -> (u16, u16) {
        let ao = (i32::from(a) + 32768) & 0xffff;
        let mut m = (ao + i32::from(b)) >> 1;
        let d = ao - i32::from(b);
        if d < 0 {
            m = (m + 32768) & 0xffff;
        }
        (m as u16, (d & 0xffff) as u16)
    }
}
