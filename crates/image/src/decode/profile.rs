//! The color an image's pixels are encoded in, as its file says, and its
//! pixels taken from it into the working space: linear light in sRGB's
//! primaries, unbounded.
//!
//! An ICC profile is read when it is a matrix/TRC one (the shape of Display
//! P3's, Adobe RGB's, ProPhoto's and most cameras' and screens' own): three
//! primaries' D50 XYZ columns and a tone curve each, a sampled `curv` or a
//! parametric `para`. A PNG's `cICP` and an AVIF's `nclx` name their
//! primaries and transfer by the CICP codes of ITU-T H.273. A profile of
//! another shape (a LUT-based or a CMYK one) is not read: the image shows as
//! sRGB, as it did before profiles were read.
//!
//! An image whose colors all lie within sRGB is stored as before, 8-bit
//! sRGB; one reaching past it (a P3 photo's saturated reds, a PQ image's
//! highlights) is stored `Rgba16Float`, premultiplied linear, for a surface
//! that shows the range.

use viso_gpu_abi::TextureFormat;

use crate::raster::{RasterImage, Texels};

/// The light SDR white stands for, in nits, when a PQ or HLG image is read:
/// the reference white of ITU-R BT.2408.
const SDR_WHITE_NITS: f32 = 203.0;

/// How a channel's code value becomes linear light.
#[derive(Debug, Clone, PartialEq)]
pub(crate) enum Curve {
    /// sRGB's piecewise transfer.
    Srgb,
    /// A pure power.
    Gamma(f32),
    /// ICC's parametric curve: `g a b c d e f`, unused terms `0` except `a`.
    Parametric([f32; 7]),
    /// A sampled curve, its points evenly over `[0, 1]`.
    Sampled(Vec<f32>),
    /// SMPTE ST 2084 (PQ): absolute light, in multiples of SDR white.
    Pq,
    /// ARIB STD-B67 (HLG), its nominal peak at 1000 nits.
    Hlg,
    /// Light as it is.
    Linear,
}

impl Curve {
    /// Code value `v` in `[0, 1]` as linear light.
    fn eval(&self, v: f32) -> f32 {
        match self {
            Curve::Srgb => viso_math::srgb_to_linear(v),
            Curve::Gamma(g) => v.powf(*g),
            Curve::Linear => v,
            Curve::Parametric([g, a, b, c, d, e, f]) => {
                if v >= *d {
                    (a * v + b).max(0.0).powf(*g) + e
                } else {
                    c * v + f
                }
            }
            Curve::Sampled(points) => match points.len() {
                0 => v,
                1 => v.powf(points[0]),
                n => {
                    let at = v.clamp(0.0, 1.0) * (n - 1) as f32;
                    let i = (at as usize).min(n - 2);
                    let t = at - i as f32;
                    points[i] + (points[i + 1] - points[i]) * t
                }
            },
            Curve::Pq => {
                let (m1, m2) = (0.159_301_76, 78.843_75);
                let (c1, c2, c3) = (0.835_937_5, 18.851_563, 18.687_5);
                let p = v.max(0.0).powf(1.0 / m2);
                let nits = 10_000.0 * ((p - c1).max(0.0) / (c2 - c3 * p)).powf(1.0 / m1);
                nits / SDR_WHITE_NITS
            }
            Curve::Hlg => {
                let (a, b, c) = (0.178_832_77, 0.284_668_92, 0.559_910_7);
                let scene = if v <= 0.5 {
                    v * v / 3.0
                } else {
                    (((v - c) / a).exp() + b) / 12.0
                };
                // The reference display's OOTF at 1000 nits, on each
                // channel: a system gamma of 1.2.
                scene.powf(1.2) * 1000.0 / SDR_WHITE_NITS
            }
        }
    }
}

/// An image's encoding: how its code values become linear light, and the
/// matrix from its primaries' linear light to linear sRGB.
#[derive(Debug, Clone, PartialEq)]
pub(crate) struct Profile {
    pub(crate) curves: [Curve; 3],
    pub(crate) to_srgb: [[f32; 3]; 3],
}

/// Linear sRGB itself.
const IDENTITY: [[f32; 3]; 3] = [[1.0, 0.0, 0.0], [0.0, 1.0, 0.0], [0.0, 0.0, 1.0]];

/// Display P3's linear light as linear sRGB.
const P3_TO_SRGB: [[f32; 3]; 3] = [
    [1.224_940_2, -0.224_940_18, 0.0],
    [-0.042_056_955, 1.042_057, 0.0],
    [-0.019_637_555, -0.078_636_04, 1.098_273_6],
];

/// BT.2020's linear light as linear sRGB.
const BT2020_TO_SRGB: [[f32; 3]; 3] = [
    [1.660_491, -0.587_641_1, -0.072_849_9],
    [-0.124_550_5, 1.132_899_9, -0.008_349_4],
    [-0.018_150_8, -0.100_578_9, 1.118_729_7],
];

/// D50 XYZ, the ICC connection space, as linear sRGB (Bradford-adapted to
/// sRGB's D65).
const XYZ_D50_TO_SRGB: [[f32; 3]; 3] = [
    [3.133_856, -1.616_866_7, -0.490_614_6],
    [-0.978_768_4, 1.916_141_5, 0.033_454],
    [0.071_945_3, -0.228_991_4, 1.405_242_7],
];

fn mul(a: &[[f32; 3]; 3], b: &[[f32; 3]; 3]) -> [[f32; 3]; 3] {
    let mut out = [[0.0; 3]; 3];
    for (i, row) in out.iter_mut().enumerate() {
        for (j, v) in row.iter_mut().enumerate() {
            *v = (0..3).map(|k| a[i][k] * b[k][j]).sum();
        }
    }
    out
}

impl Profile {
    /// Plain sRGB: nothing to convert.
    pub(crate) fn is_srgb(&self) -> bool {
        let near = |a: &[[f32; 3]; 3]| {
            a.iter()
                .flatten()
                .zip(IDENTITY.iter().flatten())
                .all(|(x, y)| (x - y).abs() < 2e-3)
        };
        near(&self.to_srgb)
            && self.curves.iter().all(|c| match c {
                Curve::Srgb => true,
                // An sRGB profile's own curve, sampled or parametric.
                other => (1..16).all(|i| {
                    let v = i as f32 / 16.0;
                    (other.eval(v) - viso_math::srgb_to_linear(v)).abs() < 2e-3
                }),
            })
    }

    /// The encoding CICP primaries `primaries` and transfer `transfer` name
    /// (ITU-T H.273); `None` for codes it does not know.
    pub(crate) fn from_cicp(primaries: u8, transfer: u8) -> Option<Profile> {
        let to_srgb = match primaries {
            1 | 2 => IDENTITY,
            12 => P3_TO_SRGB,
            9 => BT2020_TO_SRGB,
            _ => return None,
        };
        let curve = match transfer {
            13 | 2 => Curve::Srgb,
            // BT.709, BT.601 and BT.2020's camera curves, shown as a display
            // shows them (BT.1886's 2.4).
            1 | 6 | 14 | 15 => Curve::Gamma(2.4),
            8 => Curve::Linear,
            16 => Curve::Pq,
            18 => Curve::Hlg,
            4 => Curve::Gamma(2.2),
            5 => Curve::Gamma(2.8),
            _ => return None,
        };
        Some(Profile {
            curves: [curve.clone(), curve.clone(), curve],
            to_srgb,
        })
    }

    /// The encoding an RGB matrix/TRC ICC profile describes; `None` for one
    /// of another shape or that does not parse.
    pub(crate) fn from_icc(icc: &[u8]) -> Option<Profile> {
        let be32 = |at: usize| -> Option<u32> {
            Some(u32::from_be_bytes(icc.get(at..at + 4)?.try_into().ok()?))
        };
        if icc.get(36..40)? != b"acsp" || icc.get(16..20)? != b"RGB " {
            return None;
        }
        let count = be32(128)? as usize;
        if count > 256 {
            return None;
        }
        let tag = |sig: &[u8; 4]| -> Option<&[u8]> {
            (0..count).find_map(|i| {
                let at = 132 + i * 12;
                if icc.get(at..at + 4)? != sig {
                    return None;
                }
                let (offset, size) = (be32(at + 4)? as usize, be32(at + 8)? as usize);
                icc.get(offset..offset.checked_add(size)?)
            })
        };
        let s15 = |b: &[u8], at: usize| -> Option<f32> {
            let v = i32::from_be_bytes(b.get(at..at + 4)?.try_into().ok()?);
            Some(v as f32 / 65_536.0)
        };
        let xyz = |sig: &[u8; 4]| -> Option<[f32; 3]> {
            let t = tag(sig)?;
            (t.get(0..4)? == b"XYZ ").then_some(())?;
            Some([s15(t, 8)?, s15(t, 12)?, s15(t, 16)?])
        };
        let curve = |sig: &[u8; 4]| -> Option<Curve> {
            let t = tag(sig)?;
            match t.get(0..4)? {
                b"curv" => {
                    let n = be32_of(t, 8)? as usize;
                    let u16_at = |i: usize| -> Option<f32> {
                        let at = 12 + i * 2;
                        Some(f32::from(u16::from_be_bytes(
                            t.get(at..at + 2)?.try_into().ok()?,
                        )))
                    };
                    match n {
                        0 => Some(Curve::Linear),
                        1 => Some(Curve::Gamma(u16_at(0)? / 256.0)),
                        n if n <= 4096 => (0..n)
                            .map(|i| u16_at(i).map(|v| v / 65_535.0))
                            .collect::<Option<Vec<f32>>>()
                            .map(Curve::Sampled),
                        _ => None,
                    }
                }
                b"para" => {
                    let kind = u16::from_be_bytes(t.get(8..10)?.try_into().ok()?);
                    let p = |i: usize| s15(t, 12 + i * 4);
                    let g = p(0)?;
                    // `g a b c d e f`, as ICC's function types 0 to 4 fill them.
                    Some(Curve::Parametric(match kind {
                        0 => [g, 1.0, 0.0, 0.0, 0.0, 0.0, 0.0],
                        1 => {
                            let (a, b) = (p(1)?, p(2)?);
                            [g, a, b, 0.0, -b / a, 0.0, 0.0]
                        }
                        2 => {
                            let (a, b, c) = (p(1)?, p(2)?, p(3)?);
                            [g, a, b, 0.0, -b / a, c, c]
                        }
                        3 => [g, p(1)?, p(2)?, p(3)?, p(4)?, 0.0, 0.0],
                        4 => [g, p(1)?, p(2)?, p(3)?, p(4)?, p(5)?, p(6)?],
                        _ => return None,
                    }))
                }
                _ => None,
            }
        };
        let [r, g, b] = [xyz(b"rXYZ")?, xyz(b"gXYZ")?, xyz(b"bXYZ")?];
        let to_xyz = [[r[0], g[0], b[0]], [r[1], g[1], b[1]], [r[2], g[2], b[2]]];
        Some(Profile {
            curves: [curve(b"rTRC")?, curve(b"gTRC")?, curve(b"bTRC")?],
            to_srgb: mul(&XYZ_D50_TO_SRGB, &to_xyz),
        })
    }

    /// Whether its curves reach past SDR white: PQ's and HLG's.
    fn is_hdr(&self) -> bool {
        self.curves
            .iter()
            .any(|c| matches!(c, Curve::Pq | Curve::Hlg))
    }

    /// `width × height` straight-alpha pixels of `channels` samples each
    /// (gray, gray and alpha, RGB or RGBA), eight bits a sample or sixteen,
    /// taken from this encoding into the working space: 8-bit sRGB
    /// premultiplied as before when every color lies within sRGB, else
    /// `Rgba16Float` premultiplied linear light. `None` when the samples are
    /// not of that shape.
    pub(crate) fn convert(
        &self,
        samples: Samples<'_>,
        channels: usize,
        width: u32,
        height: u32,
    ) -> Option<RasterImage> {
        let count = width as usize * height as usize;
        if channels == 0 || channels > 4 || samples.len() != count * channels {
            return None;
        }
        let tables: [Table; 3] =
            core::array::from_fn(|c| Table::new(&self.curves[c], samples.bits()));
        let m = &self.to_srgb;
        let max = samples.max();
        // A pixel's straight linear light and alpha.
        let light = |i: usize| -> [f32; 4] {
            let at = i * channels;
            let v = |k: usize| samples.at(at + k);
            let (rgb, alpha) = match channels {
                1 => ([v(0); 3], max),
                2 => ([v(0); 3], v(1)),
                3 => ([v(0), v(1), v(2)], max),
                _ => ([v(0), v(1), v(2)], v(3)),
            };
            let l = [0, 1, 2].map(|c| tables[c].at(rgb[c]));
            let [r, g, b] = [0, 1, 2].map(|i| m[i][0] * l[0] + m[i][1] * l[1] + m[i][2] * l[2]);
            [r, g, b, alpha as f32 / max as f32]
        };
        // The first pass only asks whether any color leaves sRGB, stopping at
        // the first that does; the second writes the texels.
        let wide = (0..count).any(|i| {
            let [r, g, b, _] = light(i);
            [r, g, b]
                .iter()
                .any(|&v| !(-0.000_5..=1.000_5).contains(&v))
        });
        if wide {
            let mut bytes = Vec::with_capacity(count * 8);
            for i in 0..count {
                let [r, g, b, a] = light(i);
                for v in [r * a, g * a, b * a, a] {
                    bytes.extend_from_slice(&viso_gpu_abi::f32_to_f16(v).to_le_bytes());
                }
            }
            let mut image = RasterImage {
                width,
                height,
                natural: [width as f32, height as f32],
                format: TextureFormat::Rgba16Float,
                texels: Texels::owned(bytes),
                peak: 1.0,
                recolor: false,
            };
            if self.is_hdr() {
                image.peak = image_peak(&image);
            }
            return Some(image);
        }
        let encode = Encode::new();
        let mut bytes = Vec::with_capacity(count * 4);
        for i in 0..count {
            let [r, g, b, a] = light(i);
            let e = |c: f32| encode.at(c * a);
            bytes.extend_from_slice(&[e(r), e(g), e(b), (a * 255.0).round() as u8]);
        }
        Some(RasterImage::rgba8(width, height, bytes))
    }
}

/// The brightest straight channel `image`'s `Rgba16Float` texels reach.
fn image_peak(image: &RasterImage) -> f32 {
    let mut peak = 1.0f32;
    for t in image.texels.as_chunks::<8>().0 {
        let h = |k: usize| viso_gpu_abi::f16_to_f32(u16::from_le_bytes([t[k * 2], t[k * 2 + 1]]));
        let a = h(3);
        if a > 0.0 {
            peak = peak.max(h(0).max(h(1)).max(h(2)) / a);
        }
    }
    peak
}

/// An image's samples as its decoder gave them.
#[derive(Clone, Copy)]
pub(crate) enum Samples<'a> {
    /// Eight bits each.
    Eight(&'a [u8]),
    /// Sixteen bits each.
    Sixteen(&'a [u16]),
}

impl Samples<'_> {
    fn len(&self) -> usize {
        match self {
            Samples::Eight(s) => s.len(),
            Samples::Sixteen(s) => s.len(),
        }
    }

    fn bits(&self) -> u32 {
        match self {
            Samples::Eight(_) => 8,
            Samples::Sixteen(_) => 16,
        }
    }

    fn max(&self) -> u32 {
        (1 << self.bits()) - 1
    }

    #[inline]
    fn at(&self, i: usize) -> u32 {
        match self {
            Samples::Eight(s) => u32::from(s[i]),
            Samples::Sixteen(s) => u32::from(s[i]),
        }
    }
}

/// A channel's curve tabulated over its code values: every one of an 8-bit
/// image's, and every sixteenth of a 16-bit one's, read between them.
struct Table {
    values: Vec<f32>,
    shift: u32,
}

impl Table {
    fn new(curve: &Curve, bits: u32) -> Table {
        let shift = bits.saturating_sub(12);
        let max = ((1u32 << bits) - 1) as f32;
        let steps = (1u32 << bits) >> shift;
        // One past the last step, so a read between the last two needs no
        // bound check.
        let values = (0..=steps)
            .map(|i| curve.eval(((i << shift) as f32 / max).min(1.0)))
            .collect();
        Table { values, shift }
    }

    #[inline]
    fn at(&self, v: u32) -> f32 {
        let i = (v >> self.shift) as usize;
        if self.shift == 0 {
            return self.values[i];
        }
        let t = (v & ((1 << self.shift) - 1)) as f32 / (1 << self.shift) as f32;
        self.values[i] + (self.values[i + 1] - self.values[i]) * t
    }
}

/// Linear light in `[0, 1]` to its 8-bit sRGB code, by a table fine enough
/// that no code is missed in the shadows.
struct Encode(Vec<u8>);

impl Encode {
    const STEPS: usize = 1 << 14;

    fn new() -> Encode {
        Encode(
            (0..=Self::STEPS)
                .map(|i| {
                    (viso_math::linear_to_srgb(i as f32 / Self::STEPS as f32) * 255.0).round() as u8
                })
                .collect(),
        )
    }

    #[inline]
    fn at(&self, v: f32) -> u8 {
        self.0[(v.clamp(0.0, 1.0) * Self::STEPS as f32 + 0.5) as usize]
    }
}

fn be32_of(b: &[u8], at: usize) -> Option<u32> {
    Some(u32::from_be_bytes(b.get(at..at + 4)?.try_into().ok()?))
}

/// A PNG's `cICP` chunk: its primaries and transfer codes, if it has one.
pub(crate) fn png_cicp(bytes: &[u8]) -> Option<(u8, u8)> {
    let mut at = 8;
    while let Some(head) = bytes.get(at..at + 8) {
        let len = u32::from_be_bytes(head[..4].try_into().ok()?) as usize;
        let kind = &head[4..8];
        if kind == b"cICP" {
            let data = bytes.get(at + 8..)?.get(..len)?;
            return (len >= 2).then(|| (data[0], data[1]));
        }
        if kind == b"IDAT" || kind == b"IEND" {
            return None;
        }
        at = len
            .checked_add(12)
            .and_then(|n| at.checked_add(n))
            .filter(|&n| n <= bytes.len())?;
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A matrix/TRC ICC profile of colorants `rgb` (D50 XYZ) and sRGB's
    /// parametric curve.
    fn icc(rgb: [[f32; 3]; 3]) -> Vec<u8> {
        let s15 = |v: f32| ((v * 65_536.0).round() as i32).to_be_bytes();
        let xyz = |c: [f32; 3]| {
            let mut t = b"XYZ \0\0\0\0".to_vec();
            c.iter().for_each(|&v| t.extend_from_slice(&s15(v)));
            t
        };
        let mut para = b"para\0\0\0\0\0\x03\0\0".to_vec();
        for v in [2.4, 1.0 / 1.055, 0.055 / 1.055, 1.0 / 12.92, 0.040_45] {
            para.extend_from_slice(&s15(v));
        }
        let tags: [(&[u8; 4], Vec<u8>); 6] = [
            (b"rXYZ", xyz(rgb[0])),
            (b"gXYZ", xyz(rgb[1])),
            (b"bXYZ", xyz(rgb[2])),
            (b"rTRC", para.clone()),
            (b"gTRC", para.clone()),
            (b"bTRC", para),
        ];
        let mut out = vec![0u8; 128];
        out[16..20].copy_from_slice(b"RGB ");
        out[36..40].copy_from_slice(b"acsp");
        out.extend_from_slice(&(tags.len() as u32).to_be_bytes());
        let mut at = 132 + tags.len() * 12;
        let mut data = Vec::new();
        for (sig, t) in &tags {
            out.extend_from_slice(*sig);
            out.extend_from_slice(&(at as u32).to_be_bytes());
            out.extend_from_slice(&(t.len() as u32).to_be_bytes());
            data.extend_from_slice(t);
            at += t.len();
        }
        out.extend_from_slice(&data);
        out
    }

    #[test]
    fn a_display_p3_icc_profile_reads_as_p3_and_an_srgb_one_as_srgb() {
        let p3 = Profile::from_icc(&icc([
            [0.515_121, 0.241_196, -0.001_053],
            [0.291_977, 0.692_245, 0.041_885],
            [0.157_104, 0.066_574, 0.784_073],
        ]))
        .unwrap();
        assert!(!p3.is_srgb());
        let near = p3
            .to_srgb
            .iter()
            .flatten()
            .zip(P3_TO_SRGB.iter().flatten())
            .all(|(a, b)| (a - b).abs() < 0.01);
        assert!(near, "{:?}", p3.to_srgb);
        let srgb = Profile::from_icc(&icc([
            [0.436_066, 0.222_488, 0.013_916],
            [0.385_147, 0.716_873, 0.097_076],
            [0.143_066, 0.060_608, 0.714_096],
        ]))
        .unwrap();
        assert!(srgb.is_srgb(), "{:?}", srgb.to_srgb);
        assert_eq!(Profile::from_icc(b"not a profile"), None);
    }
}
