//! B44 and B44A chunks: each HALF channel cut into 4 × 4 blocks of 14
//! bytes — the first value, a shift, and fifteen 6-bit differences in an
//! order-preserving integer form — or 3 bytes for a flat block (B44A); the
//! other channels stored as they are. A channel marked perceptually
//! linear was stored through an exponential and reads back through its
//! inverse.

use std::sync::OnceLock;

use super::header::Sample;
use super::{Layout, Scratch, bad};
use crate::hdr::{f16_to_f32, f32_to_f16};
use crate::raster::AssetError;

/// A 14-byte block's sixteen values, row by row.
fn unpack14(b: &[u8; 14]) -> [u16; 16] {
    let mut s = [0u16; 16];
    s[0] = u16::from(b[0]) << 8 | u16::from(b[1]);
    let shift = u32::from(b[2] >> 2);
    let bias = 0x20u32 << shift;
    let b = b.map(u32::from);
    let step = |from: u16, d: u32| (u32::from(from) + (d << shift)).wrapping_sub(bias) as u16;
    s[4] = step(s[0], ((b[2] << 4) | (b[3] >> 4)) & 0x3f);
    s[8] = step(s[4], ((b[3] << 2) | (b[4] >> 6)) & 0x3f);
    s[12] = step(s[8], b[4] & 0x3f);
    s[1] = step(s[0], b[5] >> 2);
    s[5] = step(s[4], ((b[5] << 4) | (b[6] >> 4)) & 0x3f);
    s[9] = step(s[8], ((b[6] << 2) | (b[7] >> 6)) & 0x3f);
    s[13] = step(s[12], b[7] & 0x3f);
    s[2] = step(s[1], b[8] >> 2);
    s[6] = step(s[5], ((b[8] << 4) | (b[9] >> 4)) & 0x3f);
    s[10] = step(s[9], ((b[9] << 2) | (b[10] >> 6)) & 0x3f);
    s[14] = step(s[13], b[10] & 0x3f);
    s[3] = step(s[2], b[11] >> 2);
    s[7] = step(s[6], ((b[11] << 4) | (b[12] >> 4)) & 0x3f);
    s[11] = step(s[10], ((b[12] << 2) | (b[13] >> 6)) & 0x3f);
    s[15] = step(s[14], b[13] & 0x3f);
    s.map(from_ordered)
}

/// A half from the integer form whose order is the values' order.
#[inline]
fn from_ordered(v: u16) -> u16 {
    if v & 0x8000 != 0 { v & 0x7fff } else { !v }
}

/// The table a perceptually linear channel reads back through: `8 ln(h)`
/// of each half, 0 for a negative or non-finite one.
fn log_table() -> &'static [u16] {
    static TABLE: OnceLock<Vec<u16>> = OnceLock::new();
    TABLE.get_or_init(|| {
        (0..=u16::MAX)
            .map(|h| {
                let v = f16_to_f32(h);
                if !v.is_finite() || v < 0.0 {
                    0
                } else {
                    f32_to_f16((8.0 * f64::from(v).ln()) as f32)
                }
            })
            .collect()
    })
}

/// A B44 or B44A chunk into `out`, laid out as `layout` says.
pub(super) fn decode(
    packed: &[u8],
    layout: &Layout<'_>,
    out: &mut [u8],
    scratch: &mut Scratch,
) -> Result<(), AssetError> {
    let short = || bad("has a B44 chunk cut short");
    let mut planar = std::mem::take(&mut scratch.work);
    let planes = Scratch::sized(&mut planar, out.len());
    let mut i = 0usize;
    let mut start = 0usize;
    let result = (|| {
        for ch in &layout.channels {
            let (nx, ny) = (ch.width, ch.height);
            let bytes = ch.bytes();
            let plane = &mut planes[start..start + bytes];
            start += bytes;
            if bytes == 0 {
                continue;
            }
            if ch.sample != Sample::Half {
                plane.copy_from_slice(packed.get(i..i + bytes).ok_or_else(short)?);
                i += bytes;
                continue;
            }
            let table = ch.linear.then(log_table);
            for by in (0..ny).step_by(4) {
                for bx in (0..nx).step_by(4) {
                    let head = packed.get(i..i + 3).ok_or_else(short)?;
                    let mut s = if head[2] >= 13 << 2 {
                        // A flat block: one value.
                        i += 3;
                        [from_ordered(u16::from(head[0]) << 8 | u16::from(head[1])); 16]
                    } else {
                        let block: &[u8; 14] = packed
                            .get(i..i + 14)
                            .and_then(|b| b.try_into().ok())
                            .ok_or_else(short)?;
                        i += 14;
                        unpack14(block)
                    };
                    if let Some(table) = table {
                        s = s.map(|v| table[usize::from(v)]);
                    }
                    for row in 0..4.min(ny - by) {
                        let cols = 4.min(nx - bx);
                        let at = ((by + row) * nx + bx) * 2;
                        for (k, v) in s[row * 4..row * 4 + cols].iter().enumerate() {
                            plane[at + k * 2..at + k * 2 + 2].copy_from_slice(&v.to_le_bytes());
                        }
                    }
                }
            }
        }
        layout.interleave(planes, out)
    })();
    scratch.work = planar;
    result
}

/// A test-only B44 encoder: blocks whose differences all fit store
/// exactly; flat blocks take three bytes when `flat` is set.
#[cfg(test)]
pub(super) mod encode {
    use super::super::Layout;
    use super::super::header::Sample;

    fn to_ordered(h: u16) -> u16 {
        if h & 0x7c00 == 0x7c00 {
            return 0x8000;
        }
        if h & 0x8000 != 0 { !h } else { h | 0x8000 }
    }

    /// Sixteen values as 14 bytes, the smallest shift whose rounded
    /// differences fit.
    fn pack14(s: [u16; 16]) -> [u8; 14] {
        let t = s.map(to_ordered);
        // Each difference rounded from the value the decoder will have
        // reconstructed, so that errors do not add up along the chain.
        let order = [
            (4, 0),
            (8, 4),
            (12, 8),
            (1, 0),
            (5, 4),
            (9, 8),
            (13, 12),
            (2, 1),
            (6, 5),
            (10, 9),
            (14, 13),
            (3, 2),
            (7, 6),
            (11, 10),
            (15, 14),
        ];
        let diffs = |shift: u32| -> Option<[i32; 16]> {
            let mut r = [0i32; 16];
            let mut rec = [0i32; 16];
            rec[0] = i32::from(t[0]);
            for &(i, from) in &order {
                let step = 1i32 << shift;
                let d = (i32::from(t[i]) - rec[from] + step / 2).div_euclid(step);
                if !(-32..32).contains(&d) {
                    return None;
                }
                r[i] = d;
                rec[i] = rec[from] + (d << shift);
            }
            Some(r)
        };
        let (shift, d) = (0..=12u32)
            .find_map(|shift| diffs(shift).map(|d| (shift, d)))
            .unwrap_or((12, [0; 16]));
        let d = d.map(|v| (v + 32) as u32 & 0x3f);
        let mut b = [0u8; 14];
        b[0] = (t[0] >> 8) as u8;
        b[1] = t[0] as u8;
        b[2] = ((shift << 2) | (d[4] >> 4)) as u8;
        b[3] = ((d[4] << 4) | (d[8] >> 2)) as u8;
        b[4] = ((d[8] << 6) | d[12]) as u8;
        b[5] = ((d[1] << 2) | (d[5] >> 4)) as u8;
        b[6] = ((d[5] << 4) | (d[9] >> 2)) as u8;
        b[7] = ((d[9] << 6) | d[13]) as u8;
        b[8] = ((d[2] << 2) | (d[6] >> 4)) as u8;
        b[9] = ((d[6] << 4) | (d[10] >> 2)) as u8;
        b[10] = ((d[10] << 6) | d[14]) as u8;
        b[11] = ((d[3] << 2) | (d[7] >> 4)) as u8;
        b[12] = ((d[7] << 4) | (d[11] >> 2)) as u8;
        b[13] = ((d[11] << 6) | d[15]) as u8;
        b
    }

    /// A B44 chunk of `raw` (B44A when `flat`).
    pub(in crate::hdr::exr) fn b44(raw: &[u8], layout: &Layout<'_>, flat: bool) -> Vec<u8> {
        let mut rows: Vec<Vec<u8>> = vec![Vec::new(); layout.channels.len()];
        let mut at = 0;
        for (c, _) in layout.rows() {
            let n = layout.channels[c].line_bytes();
            rows[c].extend_from_slice(&raw[at..at + n]);
            at += n;
        }
        let mut out = Vec::new();
        for (ch, plane) in layout.channels.iter().zip(&rows) {
            if ch.sample != Sample::Half {
                out.extend_from_slice(plane);
                continue;
            }
            let (nx, ny) = (ch.width, ch.height);
            let at = |x: usize, y: usize| {
                let (x, y) = (x.min(nx - 1), y.min(ny - 1));
                u16::from_le_bytes([plane[(y * nx + x) * 2], plane[(y * nx + x) * 2 + 1]])
            };
            for by in (0..ny).step_by(4) {
                for bx in (0..nx).step_by(4) {
                    let mut s = [0u16; 16];
                    for (i, v) in s.iter_mut().enumerate() {
                        *v = at(bx + i % 4, by + i / 4);
                    }
                    if flat && s.iter().all(|&v| v == s[0]) {
                        let t = to_ordered(s[0]);
                        out.extend_from_slice(&[(t >> 8) as u8, t as u8, 0xfc]);
                    } else {
                        out.extend_from_slice(&pack14(s));
                    }
                }
            }
        }
        out
    }
}
