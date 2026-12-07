//! High-dynamic-range images: an OpenEXR ([`exr`]) or Radiance RGBE
//! ([`rgbe`]) file decoded to linear-light float RGBA, for a texture that
//! keeps its range ([`HdrImage::to_rgba16f`]), an environment map's
//! radiance ([`HdrImage::rgb`]), or an image shown like any other, with its
//! range where it has one ([`HdrImage::to_light`]) or cut to eight bits
//! ([`HdrImage::to_raster`]).
//!
//! Decoding is bounded like [`crate::decode_raster`]: a size past
//! [`MAX_DIMENSION`](crate::MAX_DIMENSION) or [`MAX_PIXELS`](crate::MAX_PIXELS)
//! is refused from the header, before any texel is allocated, and every size,
//! offset and count the file states is checked against the bytes it is read
//! from. Errors are values; nothing here panics on input.
//!
//! ```no_run
//! # fn load(bytes: &[u8]) -> Result<(), viso_image::AssetError> {
//! let image = viso_image::decode_hdr(bytes)?;
//! let texels = image.to_rgba16f(); // `TextureFormat::Rgba16Float` bytes
//! # let _ = texels; Ok(()) }
//! ```

pub mod exr;
pub mod rgbe;

use viso_gpu_abi::srgb;

use viso_gpu_abi::TextureFormat;

use crate::raster::{AssetError, RasterImage, Texels};

/// An image in linear light: `width × height` float RGBA texels, rows top
/// first, alpha as the file stores it — premultiplied for an OpenEXR file,
/// whose convention that is, and 1 for a Radiance file, which has none.
///
/// The colors are in the file's primaries: an OpenEXR file's chromaticities
/// (Rec. 709 when it states none), a Radiance file's RGB (its XYZ files are
/// converted to Rec. 709 primaries). Values are not clamped: they may exceed
/// 1, be negative, or be infinite or NaN where the file says so.
#[derive(Debug, Clone, PartialEq)]
pub struct HdrImage {
    /// Texels across.
    pub width: u32,
    /// Texels down.
    pub height: u32,
    /// `width × height` texels, rows top first.
    pub texels: Vec<[f32; 4]>,
}

impl HdrImage {
    /// Its texels as [`TextureFormat::Rgba16Float`] bytes: four
    /// little-endian binary16 values per texel, rounded to nearest even. A
    /// finite value past the half range clamps to ±65504; infinities and
    /// NaNs stay what they are.
    ///
    /// [`TextureFormat::Rgba16Float`]: viso_gpu_abi::TextureFormat::Rgba16Float
    pub fn to_rgba16f(&self) -> Vec<u8> {
        let mut bytes = Vec::with_capacity(self.texels.len() * 8);
        for texel in &self.texels {
            for &v in texel {
                bytes.extend_from_slice(&f32_to_f16_clamped(v).to_le_bytes());
            }
        }
        bytes
    }

    /// Its texels' color without alpha — what an environment map is built
    /// from.
    pub fn rgb(&self) -> Vec<[f32; 3]> {
        self.texels.iter().map(|&[r, g, b, _]| [r, g, b]).collect()
    }

    /// Its texels as an image shown with the range it has: eight bits as
    /// [`to_raster`](Self::to_raster) gives them where every color lies
    /// within `[0, 1]`, else `Rgba16Float` premultiplied linear light whose
    /// `peak` is the brightest straight channel, which the renderer shows
    /// on an extended surface and rolls off into the display's headroom. A
    /// NaN shows as 0, an infinity as the end of the half range, and alpha
    /// is clamped to `[0, 1]`.
    pub fn to_light(&self) -> RasterImage {
        let finite = |v: f32| match v.is_nan() {
            true => 0.0,
            false => v.clamp(-HALF_MAX, HALF_MAX),
        };
        let wide = self.texels.iter().any(|t| {
            t[..3]
                .iter()
                .any(|&v| !(-0.000_5..=1.000_5).contains(&finite(v)))
        });
        if !wide {
            return self.to_raster();
        }
        let mut peak = 1.0f32;
        let mut bytes = Vec::with_capacity(self.texels.len() * 8);
        for &[r, g, b, a] in &self.texels {
            let [r, g, b] = [r, g, b].map(finite);
            let a = finite(a).clamp(0.0, 1.0);
            if a > 0.0 {
                peak = peak.max((r.max(g).max(b) / a).min(HALF_MAX));
            }
            for v in [r, g, b, a] {
                bytes.extend_from_slice(&viso_gpu_abi::f32_to_f16(v).to_le_bytes());
            }
        }
        RasterImage {
            width: self.width,
            height: self.height,
            natural: [self.width as f32, self.height as f32],
            format: TextureFormat::Rgba16Float,
            texels: Texels::owned(bytes),
            peak,
            recolor: false,
        }
    }

    /// Its texels as the display shows an image that has no more range than
    /// eight bits: premultiplied RGBA8, the color clamped to `[0, 1]` and
    /// sRGB-encoded, alpha clamped to `[0, 1]`; NaN shows as 0. Light past 1
    /// is cut, not tone-mapped.
    pub fn to_raster(&self) -> RasterImage {
        let mut pixels = Vec::with_capacity(self.texels.len() * 4);
        for &[r, g, b, a] in &self.texels {
            pixels.extend_from_slice(&[
                srgb::encode(r),
                srgb::encode(g),
                srgb::encode(b),
                unorm8(a),
            ]);
        }
        RasterImage::rgba8(self.width, self.height, pixels)
    }
}

/// The largest finite binary16 value.
const HALF_MAX: f32 = 65504.0;

/// `v` clamped to `[0, 1]` as an eight-bit unorm; NaN is 0.
fn unorm8(v: f32) -> u8 {
    // A NaN stays NaN through the clamp and casts to 0.
    (v.clamp(0.0, 1.0) * 255.0 + 0.5) as u8
}

/// Decodes an OpenEXR or Radiance RGBE file, told apart by its signature.
/// An OpenEXR file decodes its first image ([`exr::decode`]).
///
/// # Errors
///
/// Bytes in neither format ([`AssetError::Format`]), a malformed or
/// unsupported file, or an image past the limits.
pub fn decode_hdr(bytes: &[u8]) -> Result<HdrImage, AssetError> {
    if is_exr(bytes) {
        exr::decode(bytes)
    } else if is_radiance(bytes) {
        rgbe::decode(bytes)
    } else {
        Err(AssetError::Format)
    }
}

/// Whether `bytes` start as an OpenEXR file does.
pub fn is_exr(bytes: &[u8]) -> bool {
    bytes.starts_with(&exr::MAGIC)
}

/// Whether `bytes` start as a Radiance file does: `#?` and a program name
/// (`RADIANCE`, `RGBE` or another) on the first line.
pub fn is_radiance(bytes: &[u8]) -> bool {
    rgbe::is_radiance(bytes)
}

/// IEEE binary16 `bits` widened to `f32`, exactly: subnormals normalize,
/// infinities and NaN payloads carry across.
#[inline(always)]
pub(crate) fn f16_to_f32(bits: u16) -> f32 {
    let bits = u32::from(bits);
    let sign = (bits & 0x8000) << 16;
    let magnitude = bits & 0x7fff;
    let value = if magnitude >= 0x7c00 {
        0x7f80_0000 | ((magnitude & 0x3ff) << 13)
    } else {
        // The exponent and significand moved into binary32's places read
        // as a value 2^112 too small, subnormals included; the scale is
        // exact.
        (f32::from_bits(magnitude << 13) * f32::from_bits(0x7780_0000)).to_bits()
    };
    f32::from_bits(value | sign)
}

/// `v` as IEEE binary16, rounded to nearest even; past the range it
/// overflows to infinity as the format's rounding says, and a NaN stays a
/// NaN.
#[inline(always)]
pub(crate) fn f32_to_f16(v: f32) -> u16 {
    let bits = v.to_bits();
    let sign = ((bits >> 16) & 0x8000) as u16;
    let magnitude = bits & 0x7fff_ffff;
    if magnitude >= 0x7f80_0000 {
        // Infinity, or a NaN keeping its top payload bits and a quiet bit
        // so it does not become infinity.
        let nan = if magnitude > 0x7f80_0000 {
            0x200 | ((magnitude >> 13) & 0x3ff) as u16
        } else {
            0
        };
        return sign | 0x7c00 | nan;
    }
    if magnitude >= 0x4780_0000 {
        // 65536 and up round to infinity.
        return sign | 0x7c00;
    }
    if magnitude < 0x3880_0000 {
        // Below the smallest normal: a subnormal of 2^-24 steps, or zero.
        if magnitude < 0x3300_0000 {
            // Under 2^-25, half the smallest step, which rounds to even zero.
            return sign;
        }
        let exponent = magnitude >> 23;
        let significand = (magnitude & 0x7f_ffff) | 0x80_0000;
        let shift = 126 - exponent;
        let kept = significand >> shift;
        let rest = significand & ((1 << shift) - 1);
        let half = 1 << (shift - 1);
        let up = u32::from(rest > half || (rest == half && kept & 1 == 1));
        return sign | (kept + up) as u16;
    }
    // Normal: rebias the exponent, round the 13 dropped significand bits;
    // a carry steps the exponent, up to infinity.
    let kept = (magnitude >> 13) - ((127 - 15) << 10);
    let rest = magnitude & 0x1fff;
    let up = u32::from(rest > 0x1000 || (rest == 0x1000 && kept & 1 == 1));
    sign | (kept + up) as u16
}

/// [`f32_to_f16`], a finite value past the range clamped to ±65504.
#[inline(always)]
pub(crate) fn f32_to_f16_clamped(v: f32) -> u16 {
    let h = f32_to_f16(v);
    if h & 0x7fff == 0x7c00 && v.is_finite() {
        (h & 0x8000) | 0x7bff
    } else {
        h
    }
}

/// `a * b + c`, rounded once where the target has a fused multiply-add —
/// the arithmetic files' luminance and chroma are decoded with there — and
/// twice where it has none and a fused one would be slow.
#[inline(always)]
pub(crate) fn fused(a: f32, b: f32, c: f32) -> f32 {
    #[cfg(any(target_arch = "aarch64", target_feature = "fma"))]
    {
        a.mul_add(b, c)
    }
    #[cfg(not(any(target_arch = "aarch64", target_feature = "fma")))]
    {
        a * b + c
    }
}

/// `v` rounded to the nearest binary16 value, as a value stored at half
/// precision reads back.
#[inline(always)]
pub(crate) fn round_to_half(v: f32) -> f32 {
    f16_to_f32(f32_to_f16(v))
}

#[cfg(test)]
mod tests {
    use super::*;

    /// `v` rounded to binary16 the slow way: through `f64`, choosing the
    /// nearer of the two neighbours, ties to the even one.
    fn reference(v: f32) -> u16 {
        if v.is_nan() {
            return f32_to_f16(v);
        }
        let sign = if v.is_sign_negative() { 0x8000 } else { 0 };
        let a = f64::from(v.abs());
        // Every finite half, plus infinity as the value past 65520.
        let value = |h: u16| {
            if h == 0x7c00 {
                65536.0
            } else {
                f64::from(f16_to_f32(h))
            }
        };
        let (mut lo, mut hi) = (0u16, 0x7c00u16);
        while lo < hi {
            let mid = (lo + hi).div_ceil(2);
            if value(mid) <= a {
                lo = mid;
            } else {
                hi = mid - 1;
            }
        }
        if lo == 0x7c00 {
            return sign | 0x7c00;
        }
        let (below, above) = (value(lo), value(lo + 1));
        let nearest = if a - below < above - a || (a - below == above - a && lo & 1 == 0) {
            lo
        } else {
            lo + 1
        };
        sign | nearest
    }

    #[test]
    fn every_half_widens_as_the_shared_conversion_does_and_comes_back() {
        for h in 0..=u16::MAX {
            let f = f16_to_f32(h);
            let shared = viso_gpu_abi::f16_to_f32(h);
            assert_eq!(f.to_bits(), shared.to_bits(), "{h:#06x}");
            if f.is_nan() {
                assert!(f16_to_f32(f32_to_f16(f)).is_nan());
            } else {
                assert_eq!(f32_to_f16(f), h, "{h:#06x}");
            }
        }
    }

    #[test]
    fn floats_round_to_the_nearest_half_ties_to_even() {
        let mut values = vec![
            0.0f32,
            -0.0,
            1.0,
            65504.0,
            65519.996,
            65520.0,
            65536.0,
            1e9,
            f32::MAX,
            f32::MIN_POSITIVE,
            5.960_464_5e-8,
            2.980_232_2e-8,
            2.980_233e-8,
            8.940_697e-8,
            6.097_555e-5,
            6.103_515_6e-5,
            1.000_488_3,
            1.000_976_6,
            1.001_464_8,
        ];
        // Every half and the midpoints and near-midpoints around it.
        let mut state = 0x1234_5678u32;
        for h in (0..0x7c00u16).step_by(7) {
            let f = f64::from(f16_to_f32(h));
            let next = f64::from(f16_to_f32(h + 1));
            let mid = (f + next) / 2.0;
            values.extend([
                mid as f32,
                (mid * (1.0 + 1e-7)) as f32,
                (mid * (1.0 - 1e-7)) as f32,
            ]);
            state = state.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
            values.push(f32::from_bits(state >> 1));
        }
        for v in values {
            for v in [v, -v] {
                assert_eq!(f32_to_f16(v), reference(v), "{v:e}");
            }
        }
        assert_eq!(f32_to_f16(f32::INFINITY), 0x7c00);
        assert_eq!(f32_to_f16(f32::NEG_INFINITY), 0xfc00);
        assert!(f16_to_f32(f32_to_f16(f32::NAN)).is_nan());
    }

    #[test]
    fn the_texture_bytes_clamp_finite_values_and_keep_the_rest() {
        let image = HdrImage {
            width: 2,
            height: 1,
            texels: vec![
                [1.0, -2.5, 1e6, f32::INFINITY],
                [f32::NAN, 65530.0, -1e9, 0.5],
            ],
        };
        let bytes = image.to_rgba16f();
        let halves: Vec<u16> = bytes
            .as_chunks::<2>()
            .0
            .iter()
            .map(|b| u16::from_le_bytes(*b))
            .collect();
        assert_eq!(halves[..4], [0x3c00, 0xc100, 0x7bff, 0x7c00]);
        assert!(f16_to_f32(halves[4]).is_nan());
        assert_eq!(halves[5..], [0x7bff, 0xfbff, 0x3800]);
    }

    #[test]
    fn the_display_fallback_is_clamped_srgb_premultiplied() {
        let image = HdrImage {
            width: 3,
            height: 1,
            texels: vec![
                [0.5, 4.0, -1.0, 1.0],
                [0.25, 0.25, 0.25, 0.5],
                [f32::NAN, 0.0, 1.0, f32::NAN],
            ],
        };
        let raster = image.to_raster();
        assert_eq!((raster.width, raster.height), (3, 1));
        assert_eq!(
            *raster.texels,
            [188, 255, 0, 255, 137, 137, 137, 128, 0, 0, 255, 0]
        );
        assert_eq!(image.rgb()[1], [0.25, 0.25, 0.25]);
    }

    #[test]
    fn light_past_sdr_white_keeps_its_range_and_its_peak() {
        let image = HdrImage {
            width: 4,
            height: 1,
            texels: vec![
                [0.5, 0.25, 0.0, 1.0],
                [8.0, 2.0, 0.5, 1.0],
                [3.0, 3.0, 3.0, 0.5],
                [f32::NAN, f32::INFINITY, -0.25, 1.0],
            ],
        };
        let light = image.to_light();
        assert_eq!(light.format, TextureFormat::Rgba16Float);
        assert_eq!(light.peak, HALF_MAX, "an infinity is the half range's end");
        let halves: Vec<f32> = light
            .texels
            .as_chunks::<2>()
            .0
            .iter()
            .map(|b| f16_to_f32(u16::from_le_bytes(*b)))
            .collect();
        assert_eq!(halves[..8], [0.5, 0.25, 0.0, 1.0, 8.0, 2.0, 0.5, 1.0]);
        assert_eq!(
            halves[8..12],
            [3.0, 3.0, 3.0, 0.5],
            "premultiplied as stored"
        );
        assert_eq!(halves[12..], [0.0, HALF_MAX, -0.25, 1.0]);

        let peak = HdrImage {
            width: 2,
            height: 1,
            texels: vec![[8.0, 2.0, 0.5, 1.0], [3.0, 1.0, 1.0, 0.5]],
        }
        .to_light()
        .peak;
        assert_eq!(peak, 8.0, "the brightest straight channel");

        let within = HdrImage {
            width: 1,
            height: 1,
            texels: vec![[0.5, 1.0, 0.0, 1.0]],
        };
        assert_eq!(
            within.to_light(),
            within.to_raster(),
            "no range, eight bits"
        );
    }

    #[test]
    fn the_signature_picks_the_format() {
        assert!(is_exr(&[0x76, 0x2f, 0x31, 0x01, 2, 0, 0, 0]));
        assert!(!is_exr(b"v/1"));
        assert!(is_radiance(
            b"#?RADIANCE\nFORMAT=32-bit_rle_rgbe\n\n-Y 1 +X 1\n"
        ));
        assert!(is_radiance(b"#?RGBE\n"));
        assert!(!is_radiance(b"#?\n"));
        assert!(!is_radiance(b"# comment"));
        assert_eq!(decode_hdr(b"GIF89a"), Err(AssetError::Format));
        assert!(matches!(
            decode_hdr(&[0x76, 0x2f, 0x31, 0x01]),
            Err(AssetError::Decode(_))
        ));
        assert!(matches!(
            decode_hdr(b"#?RADIANCE\n"),
            Err(AssetError::Decode(_))
        ));
    }
}
