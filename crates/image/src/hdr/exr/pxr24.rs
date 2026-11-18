//! PXR24 chunks: FLOAT samples cut to 24 bits, each line of each channel
//! stored as differences from the sample before, split into byte planes
//! most significant first, then deflated. HALF and UINT samples keep all
//! their bits; FLOAT ones lose the 8 lowest, read back as zero.

use super::header::Sample;
use super::{Layout, Scratch, bad, zip};
use crate::raster::AssetError;

/// A PXR24 chunk into `out`, laid out as `layout` says.
pub(super) fn decode(
    packed: &[u8],
    layout: &Layout<'_>,
    out: &mut [u8],
    scratch: &mut Scratch,
) -> Result<(), AssetError> {
    // The deflated size: each sample's stored bytes.
    let mut size = 0usize;
    for ch in &layout.channels {
        let stored = match ch.sample {
            Sample::Half => 2,
            Sample::Float => 3,
            Sample::Uint => 4,
        };
        size += ch.width * ch.height * stored;
    }
    let mut work = std::mem::take(&mut scratch.work);
    let planes = Scratch::sized(&mut work, size);
    let done = zip::inflate(packed, planes, &mut scratch.inflater).and_then(|()| {
        let (mut i, mut o) = (0usize, 0usize);
        for (c, _) in layout.rows() {
            let ch = &layout.channels[c];
            let w = ch.width;
            let line = out
                .get_mut(o..o + ch.line_bytes())
                .ok_or_else(|| bad("has a PXR24 chunk of the wrong size"))?;
            match ch.sample {
                Sample::Half => {
                    let [p0, p1] = [&planes[i..i + w], &planes[i + w..i + 2 * w]];
                    let mut v = 0u16;
                    for (x, s) in line.as_chunks_mut::<2>().0.iter_mut().enumerate() {
                        v = v.wrapping_add(u16::from_be_bytes([p0[x], p1[x]]));
                        *s = v.to_le_bytes();
                    }
                    i += 2 * w;
                }
                Sample::Float => {
                    let p = [
                        &planes[i..i + w],
                        &planes[i + w..i + 2 * w],
                        &planes[i + 2 * w..i + 3 * w],
                    ];
                    let mut v = 0u32;
                    for (x, s) in line.as_chunks_mut::<4>().0.iter_mut().enumerate() {
                        v = v.wrapping_add(u32::from_be_bytes([p[0][x], p[1][x], p[2][x], 0]));
                        *s = v.to_le_bytes();
                    }
                    i += 3 * w;
                }
                Sample::Uint => {
                    let p = [
                        &planes[i..i + w],
                        &planes[i + w..i + 2 * w],
                        &planes[i + 2 * w..i + 3 * w],
                        &planes[i + 3 * w..i + 4 * w],
                    ];
                    let mut v = 0u32;
                    for (x, s) in line.as_chunks_mut::<4>().0.iter_mut().enumerate() {
                        v = v
                            .wrapping_add(u32::from_be_bytes([p[0][x], p[1][x], p[2][x], p[3][x]]));
                        *s = v.to_le_bytes();
                    }
                    i += 4 * w;
                }
            }
            o += ch.line_bytes();
        }
        Ok(())
    });
    scratch.work = work;
    done
}

/// A test-only PXR24 encoder.
#[cfg(test)]
pub(super) mod encode {
    use super::super::Layout;
    use super::super::header::Sample;

    /// A FLOAT's 24 most significant bits, rounded as the format rounds.
    pub(in crate::hdr::exr) fn f24(bits: u32) -> u32 {
        let (sign, exp, mantissa) = (bits & 0x8000_0000, bits & 0x7f80_0000, bits & 0x007f_ffff);
        if exp == 0x7f80_0000 {
            if mantissa != 0 {
                let m = mantissa >> 8;
                return (exp >> 8) | m | u32::from(m == 0) | (sign >> 8);
            }
            return (exp >> 8) | (sign >> 8);
        }
        let i = ((exp | mantissa) + (mantissa & 0x80)) >> 8;
        if i >= 0x7f8000 {
            (exp | mantissa) >> 8 | (sign >> 8)
        } else {
            i | (sign >> 8)
        }
    }

    /// A PXR24 chunk of `raw`, laid out as `layout` says.
    pub(in crate::hdr::exr) fn pxr24(raw: &[u8], layout: &Layout<'_>) -> Vec<u8> {
        let mut planes = Vec::new();
        let mut at = 0;
        for (c, _) in layout.rows() {
            let ch = &layout.channels[c];
            let line = &raw[at..at + ch.line_bytes()];
            at += ch.line_bytes();
            let (values, bytes): (Vec<u32>, usize) = match ch.sample {
                Sample::Half => (
                    line.as_chunks::<2>()
                        .0
                        .iter()
                        .map(|b| u32::from(u16::from_le_bytes(*b)))
                        .collect(),
                    2,
                ),
                Sample::Float => (
                    line.as_chunks::<4>()
                        .0
                        .iter()
                        .map(|b| f24(u32::from_le_bytes(*b)))
                        .collect(),
                    3,
                ),
                Sample::Uint => (
                    line.as_chunks::<4>()
                        .0
                        .iter()
                        .map(|b| u32::from_le_bytes(*b))
                        .collect(),
                    4,
                ),
            };
            let mut previous = 0u32;
            let diffs: Vec<u32> = values
                .iter()
                .map(|&v| {
                    let d = v.wrapping_sub(previous);
                    previous = v;
                    d
                })
                .collect();
            for k in (0..bytes).rev() {
                planes.extend(diffs.iter().map(|d| (d >> (8 * k)) as u8));
            }
        }
        miniz_oxide::deflate::compress_to_vec_zlib(&planes, 6)
    }
}
