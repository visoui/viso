//! Images: an image's samples unpacked through its color space and `Decode`
//! array to RGBA, with its stencil, soft or color-key mask, or its JPEG
//! bytes as they are, for the app's decoder.

use std::sync::Arc;

use super::color::Space;
use super::document::Document;
use super::filter::{Codec, Decoded};
use super::syntax::{Dict, Object};

/// An image of a page.
#[derive(Debug, Clone)]
pub struct PageImage {
    pub width: u32,
    pub height: u32,
    pub pixels: Pixels,
}

/// What an image's pixels are.
#[derive(Debug, Clone)]
pub enum Pixels {
    /// Straight sRGB RGBA, eight bits a channel, rows top first.
    Rgba(Arc<[u8]>),
    /// A JPEG file's bytes.
    Jpeg(Arc<[u8]>),
}

/// The most pixels an image may have.
const MAX_PIXELS: u64 = 64 << 20;

/// A reader of `bits`-bit samples, most significant first, rows starting on
/// a byte.
struct Samples<'a> {
    data: &'a [u8],
    bits: u32,
}

impl Samples<'_> {
    /// Sample `i` of a row starting at byte `row`, as `0..=max`.
    #[inline]
    fn get(&self, row: usize, i: usize) -> u32 {
        match self.bits {
            8 => u32::from(self.data.get(row + i).copied().unwrap_or(0)),
            16 => u32::from(self.data.get(row + 2 * i).copied().unwrap_or(0)),
            b => {
                let bit = i * b as usize;
                let byte = self.data.get(row + bit / 8).copied().unwrap_or(0);
                u32::from(byte >> (8 - b as usize - bit % 8)) & ((1 << b) - 1)
            }
        }
    }

    fn max(&self) -> u32 {
        if self.bits == 16 {
            255
        } else {
            (1 << self.bits) - 1
        }
    }
}

/// Decode image `dict` with its data `decoded`; a stencil paints `fill`
/// (sRGB and alpha) where it is set.
pub fn decode(
    doc: &Document,
    dict: &Dict,
    decoded: Decoded,
    res: Option<&Dict>,
    fill: [f32; 4],
) -> Option<PageImage> {
    let num = |k: &str, short: &str| {
        dict.get(k)
            .or_else(|| dict.get(short))
            .and_then(|o| doc.num(o))
    };
    let width = num("Width", "W")? as u32;
    let height = num("Height", "H")? as u32;
    if width == 0 || height == 0 || u64::from(width) * u64::from(height) > MAX_PIXELS {
        return None;
    }
    let stencil = dict
        .get("ImageMask")
        .or_else(|| dict.get("IM"))
        .and_then(|o| doc.resolve(o).as_bool())
        .unwrap_or(false);
    let decode_array: Vec<f32> = dict
        .get("Decode")
        .or_else(|| dict.get("D"))
        .and_then(|o| {
            doc.resolve(o).as_array().map(|a| {
                a.iter()
                    .filter_map(|v| doc.num(v))
                    .map(|v| v as f32)
                    .collect()
            })
        })
        .unwrap_or_default();

    if decoded.codec == Some(Codec::Dct) && !stencil {
        return Some(PageImage {
            width,
            height,
            pixels: Pixels::Jpeg(decoded.bytes.into()),
        });
    }
    if decoded.codec.is_some() {
        return None;
    }
    let bits = if stencil {
        1
    } else {
        num("BitsPerComponent", "BPC")
            .unwrap_or(8.0)
            .clamp(1.0, 16.0) as u32
    };
    let samples = Samples {
        data: &decoded.bytes,
        bits,
    };
    let (w, h) = (width as usize, height as usize);
    let mut out = vec![0u8; w * h * 4];

    if stencil {
        // Painted where the sample is 0, or 1 with a `[1 0]` decode.
        let paint_on = if decode_array.first().copied().unwrap_or(0.0) > 0.5 {
            1
        } else {
            0
        };
        let rgb = fill.map(|v| (v.clamp(0.0, 1.0) * 255.0 + 0.5) as u8);
        let row_bytes = w.div_ceil(8);
        for y in 0..h {
            for x in 0..w {
                if samples.get(y * row_bytes, x) == paint_on {
                    out[(y * w + x) * 4..][..4].copy_from_slice(&rgb);
                }
            }
        }
        return Some(PageImage {
            width,
            height,
            pixels: Pixels::Rgba(out.into()),
        });
    }

    let space = dict
        .get("ColorSpace")
        .or_else(|| dict.get("CS"))
        .map_or(Space::Gray, |cs| Space::parse(doc, cs, res));
    let n = space.components();
    let row_bytes = (w * n * bits as usize).div_ceil(8);
    let max = samples.max() as f32;
    let indexed = matches!(space, Space::Indexed { .. });
    // Each component's decode range.
    let ranges: Vec<(f32, f32)> = (0..n)
        .map(
            |i| match (decode_array.get(2 * i), decode_array.get(2 * i + 1)) {
                (Some(&a), Some(&b)) => (a, b),
                _ if indexed => (0.0, max),
                _ => (0.0, 1.0),
            },
        )
        .collect();
    // A lookup per sample value where one component is all there is.
    let table: Option<Vec<[u8; 3]>> = (n == 1 && bits <= 8).then(|| {
        (0..=samples.max())
            .map(|v| {
                let (a, b) = ranges[0];
                let c = a + v as f32 / max * (b - a);
                space.rgb(&[c]).map(|x| (x * 255.0 + 0.5) as u8)
            })
            .collect()
    });
    let mut comps = vec![0.0f32; n];
    for y in 0..h {
        let row = y * row_bytes;
        for x in 0..w {
            let px = &mut out[(y * w + x) * 4..][..4];
            let rgb = if let Some(t) = &table {
                t[samples.get(row, x) as usize]
            } else if bits == 8
                && matches!(space, Space::Rgb)
                && ranges.iter().all(|&r| r == (0.0, 1.0))
            {
                let at = row + x * 3;
                let d = &decoded.bytes;
                [
                    d.get(at).copied().unwrap_or(0),
                    d.get(at + 1).copied().unwrap_or(0),
                    d.get(at + 2).copied().unwrap_or(0),
                ]
            } else {
                for (i, c) in comps.iter_mut().enumerate() {
                    let (a, b) = ranges[i];
                    *c = a + samples.get(row, x * n + i) as f32 / max * (b - a);
                }
                space.rgb(&comps).map(|v| (v * 255.0 + 0.5) as u8)
            };
            px[..3].copy_from_slice(&rgb);
            px[3] = 255;
        }
    }

    // A color-key mask: samples in its ranges are transparent.
    match dict.get("Mask").map(|m| doc.resolve(m)).as_deref() {
        Some(Object::Array(key)) => {
            let key: Vec<u32> = key
                .iter()
                .filter_map(|o| doc.num(o))
                .map(|v| v as u32)
                .collect();
            if key.len() >= 2 * n {
                for y in 0..h {
                    for x in 0..w {
                        let hit = (0..n).all(|i| {
                            let v = samples.get(y * row_bytes, x * n + i);
                            v >= key[2 * i] && v <= key[2 * i + 1]
                        });
                        if hit {
                            out[(y * w + x) * 4 + 3] = 0;
                        }
                    }
                }
            }
        }
        Some(Object::Stream(s)) => {
            // A stencil: the image shows where the stencil would paint.
            let d = doc.decode(s);
            if let Some(mask) = decode(doc, &s.dict, d, res, [0.0, 0.0, 0.0, 1.0]) {
                apply_alpha(&mut out, w, h, &mask, true);
            }
        }
        _ => {}
    }
    if let Some(smask) = dict.get("SMask").map(|m| doc.resolve(m))
        && let Some(s) = smask.as_stream()
    {
        let mut sdict = s.dict.clone();
        // A soft mask is gray.
        sdict.0.retain(|(k, _)| k.as_str() != "ColorSpace");
        let d = doc.decode(s);
        if let Some(mask) = decode(doc, &sdict, d, res, [0.0; 4]) {
            apply_alpha(&mut out, w, h, &mask, false);
        }
    }
    Some(PageImage {
        width,
        height,
        pixels: Pixels::Rgba(out.into()),
    })
}

/// Multiply `out`'s alpha by `mask`, sampled to its size: the mask's gray
/// for a soft mask, its unpainted pixels for a stencil.
fn apply_alpha(out: &mut [u8], w: usize, h: usize, mask: &PageImage, stencil: bool) {
    let Pixels::Rgba(m) = &mask.pixels else {
        return;
    };
    let (mw, mh) = (mask.width as usize, mask.height as usize);
    for y in 0..h {
        let my = y * mh / h;
        for x in 0..w {
            let mx = x * mw / w;
            let mp = &m[(my * mw + mx) * 4..][..4];
            let a = if stencil {
                if mp[3] > 0 { 255 } else { 0 }
            } else {
                mp[0]
            };
            let px = &mut out[(y * w + x) * 4 + 3];
            *px = ((u16::from(*px) * u16::from(a) + 127) / 255) as u8;
        }
    }
}
