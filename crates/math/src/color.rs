//! Color: the canonical blend representation and the input color spaces that
//! feed it.
//!
//! # Canonical blend representation
//!
//! All compositing in Viso happens in **linear-light, premultiplied-alpha**
//! space ([`LinearPremul`]). This is the only representation the renderer,
//! rasterizer, and blend hardware agree on: blur, gradients, coverage
//! anti-aliasing, and source-over compositing are only correct in linear light,
//! and premultiplication is what makes `src + dst * (1 - src.a)` associative
//! across nested layers. There is deliberately no sRGB-space blend path — a
//! gamma-encoded value cannot be handed to [`composite`](crate::composite) or a
//! blend, because it is not a [`LinearPremul`].
//!
//! # Wire representation
//!
//! GPU instance data and the primitive value types carry **straight**
//! (non-premultiplied) linear RGBA ([`LinearStraight`]); the fragment shader (or
//! the software rasterizer) premultiplies at the point of blend. Straight linear
//! is also how authors reason about a color independent of its opacity. The two
//! are one multiply apart ([`LinearStraight::premultiply`] /
//! [`LinearPremul::unpremultiply`]).
//!
//! # Input spaces
//!
//! Author- and asset-facing colors arrive in one of several encodings —
//! gamma-encoded sRGB, Display-P3, already-linear sRGB, or extended-range linear
//! — each a distinct type ([`Srgb`], [`DisplayP3`], [`LinearSrgb`],
//! [`ExtendedLinear`]). Every one exposes `into_linear_straight()` and
//! `into_linear_premul()`; there is no implicit conversion and no ambiguous
//! "just a float4" that could skip the transfer function.

use crate::float::{powf, round, sin_cos, sqrt};
/// Linear-light, **premultiplied**-alpha RGBA — the canonical blend
/// representation. RGB channels are already scaled by alpha, so channel values
/// satisfy `0 <= rgb <= a` for in-gamut opaque-or-translucent colors (extended
/// range may exceed `a`). This is the only type [`composite`](crate::composite)
/// and blend math operate on.
#[repr(C)]
#[derive(Debug, Clone, Copy, PartialEq, Default)]
pub struct LinearPremul {
    /// Red, premultiplied by alpha.
    pub r: f32,
    /// Green, premultiplied by alpha.
    pub g: f32,
    /// Blue, premultiplied by alpha.
    pub b: f32,
    /// Alpha `[0, 1]`.
    pub a: f32,
}

/// Straight (non-premultiplied) linear RGBA — the wire shape carried by GPU
/// instance data and primitive value types. RGB is independent of `a`; the
/// fragment stage premultiplies before blending.
#[repr(C)]
#[derive(Debug, Clone, Copy, PartialEq, Default)]
pub struct LinearStraight {
    /// Red, linear `[0, 1]` (extended range may exceed 1).
    pub r: f32,
    /// Green, linear.
    pub g: f32,
    /// Blue, linear.
    pub b: f32,
    /// Alpha `[0, 1]`.
    pub a: f32,
}

impl LinearStraight {
    /// Fully transparent.
    pub const TRANSPARENT: LinearStraight = LinearStraight {
        r: 0.0,
        g: 0.0,
        b: 0.0,
        a: 0.0,
    };

    /// Construct from straight linear components.
    #[inline]
    pub const fn new(r: f32, g: f32, b: f32, a: f32) -> LinearStraight {
        LinearStraight { r, g, b, a }
    }

    /// To the canonical premultiplied representation (`rgb * a`).
    #[inline]
    pub fn premultiply(self) -> LinearPremul {
        LinearPremul {
            r: self.r * self.a,
            g: self.g * self.a,
            b: self.b * self.a,
            a: self.a,
        }
    }
}

/// How far past a headroom a [`LinearStraight::peak`] may reach and still
/// count as within it: what the primaries' matrix and an 8-bit encoding
/// round away.
pub const PEAK_SLACK: f32 = 1.000_5;

/// The bit a [packed](LinearStraight::to_packed) color past sRGB carries.
pub const PACKED_WIDE: i64 = 1 << 62;

impl LinearStraight {
    /// Whether every channel lies within sRGB's `[0, 1]`, give or take what
    /// an 8-bit encoding rounds away.
    #[inline]
    pub fn in_srgb(self) -> bool {
        let within = |c: f32| (-0.000_5..=1.000_5).contains(&c);
        within(self.r) && within(self.g) && within(self.b)
    }

    /// The color as `.vs` values carry a `Color`, in an `I64`: one within
    /// sRGB as its 8-bit encoding `0xRRGGBBAA`, the value a hex literal of it
    /// is; one past sRGB (outside its gamut, or past SDR white) as
    /// [`PACKED_WIDE`] over its alpha byte and its linear channels as
    /// binary16, red lowest.
    pub fn to_packed(self) -> i64 {
        let alpha = round(self.a.clamp(0.0, 1.0) * 255.0) as i64;
        if self.in_srgb() {
            let byte = |c: f32| round(linear_to_srgb(c.clamp(0.0, 1.0)) * 255.0) as i64;
            return byte(self.r) << 24 | byte(self.g) << 16 | byte(self.b) << 8 | alpha;
        }
        let half = |c: f32| i64::from(f32_to_f16(c));
        PACKED_WIDE | alpha << 48 | half(self.b) << 32 | half(self.g) << 16 | half(self.r)
    }

    /// The color a [`to_packed`](Self::to_packed) value carries.
    pub fn from_packed(v: i64) -> LinearStraight {
        if v & PACKED_WIDE == 0 {
            return Srgb::from_rgba32(v as u32).into_linear_straight();
        }
        let half = |at: u32| f16_to_f32((v >> at) as u16);
        LinearStraight {
            r: half(0),
            g: half(16),
            b: half(32),
            a: ((v >> 48) & 0xff) as f32 / 255.0,
        }
    }

    /// The color of OkLCh lightness `l` (`0` black to `1` white), chroma `c`
    /// and hue `h` degrees, as CSS's `oklch()` names it; past sRGB where its
    /// chroma reaches out of it.
    pub fn oklch(l: f32, c: f32, h: f32, a: f32) -> LinearStraight {
        let (sin, cos) = sin_cos(h.to_radians());
        let [r, g, b] = oklab_to_linear_srgb([l, c * cos, c * sin]);
        LinearStraight { r, g, b, a }
    }

    /// How bright it is relative to SDR white: the largest of its channels
    /// in Display P3's primaries, which hold the colors a wide-gamut display
    /// shows. A color within P3, sRGB's included, reaches at most `1`, so a
    /// saturated P3 red past sRGB is not taken for light past white.
    #[inline]
    pub fn peak(self) -> f32 {
        let [r, g, b] = [self.r, self.g, self.b];
        let p3 = [
            0.822_462_1 * r + 0.177_538 * g,
            0.033_194_2 * r + 0.966_805_8 * g,
            0.017_082_7 * r + 0.072_397_4 * g + 0.910_519_9 * b,
        ];
        p3[0].max(p3[1]).max(p3[2])
    }

    /// The color a display lighting at most `headroom` times SDR white shows
    /// for it: light past that ([`peak`](Self::peak)) scaled down to it, its
    /// hue and saturation kept, where clipping each channel would turn it
    /// towards yellow, cyan or white. Its gamut is kept, for a surface wider
    /// than sRGB.
    pub fn light_mapped(self, headroom: f32) -> LinearStraight {
        let peak = self.peak();
        if peak <= headroom * PEAK_SLACK {
            return self;
        }
        let k = headroom / peak;
        LinearStraight {
            r: self.r * k,
            g: self.g * k,
            b: self.b * k,
            a: self.a,
        }
    }

    /// The color an sRGB display shows for it, mapped into sRGB as CSS Color 4
    /// maps a color into a gamut: light past SDR white scaled down to it, then
    /// its OkLCh chroma reduced, at its lightness and hue, until it is in
    /// sRGB or clipping it moves it less than a just noticeable difference.
    pub fn gamut_mapped(self) -> LinearStraight {
        if self.in_srgb() {
            return self;
        }
        let a = self.a;
        let peak = self.r.max(self.g).max(self.b);
        let scale = if peak > 1.0 { 1.0 / peak } else { 1.0 };
        let rgb = [self.r * scale, self.g * scale, self.b * scale];
        let clip = |c: [f32; 3]| c.map(|v| v.clamp(0.0, 1.0));
        let [l, oa, ob] = linear_srgb_to_oklab(rgb);
        if l >= 1.0 {
            return LinearStraight::new(1.0, 1.0, 1.0, a);
        }
        if l <= 0.0 {
            return LinearStraight::new(0.0, 0.0, 0.0, a);
        }
        let chroma = sqrt(oa * oa + ob * ob);
        let at = |c: f32| {
            let k = if chroma > 0.0 { c / chroma } else { 0.0 };
            oklab_to_linear_srgb([l, oa * k, ob * k])
        };
        // How far clipping `c` moves it, in OkLab.
        let off = |c: [f32; 3]| {
            let [l1, a1, b1] = linear_srgb_to_oklab(c);
            let [l2, a2, b2] = linear_srgb_to_oklab(clip(c));
            sqrt((l1 - l2) * (l1 - l2) + (a1 - a2) * (a1 - a2) + (b1 - b2) * (b1 - b2))
        };
        const JND: f32 = 0.02;
        let (mut lo, mut hi) = (0.0, chroma);
        let mut best = clip(at(0.0));
        for _ in 0..16 {
            let mid = (lo + hi) * 0.5;
            let c = at(mid);
            if LinearStraight::new(c[0], c[1], c[2], a).in_srgb() {
                lo = mid;
                best = c;
            } else if off(c) < JND {
                lo = mid;
                best = clip(c);
            } else {
                hi = mid;
            }
        }
        let [r, g, b] = clip(best);
        LinearStraight { r, g, b, a }
    }
}

/// One `f32` as binary16, rounding to nearest and saturating to its largest
/// finite value.
fn f32_to_f16(v: f32) -> u16 {
    let bits = v.to_bits();
    let sign = ((bits >> 16) & 0x8000) as u16;
    let exp = ((bits >> 23) & 0xff) as i32 - 127 + 15;
    let mantissa = bits & 0x7f_ffff;
    if v.is_nan() {
        return 0x7e00;
    }
    if exp >= 0x1f {
        return sign | 0x7bff;
    }
    if exp <= 0 {
        if exp < -10 {
            return sign;
        }
        let m = mantissa | 0x80_0000;
        let shift = (14 - exp) as u32;
        let rounded = (m + (1 << (shift - 1))) >> shift;
        return sign | rounded as u16;
    }
    let rounded = ((exp as u32) << 10 | mantissa >> 13) + ((mantissa >> 12) & 1);
    sign | (rounded.min(0x7bff) as u16)
}

/// One binary16 as an `f32`.
fn f16_to_f32(h: u16) -> f32 {
    let sign = u32::from(h & 0x8000) << 16;
    let exp = u32::from(h >> 10) & 0x1f;
    let mantissa = u32::from(h & 0x3ff);
    let bits = match exp {
        0 if mantissa == 0 => sign,
        0 => {
            // Subnormal: normalize it.
            let shift = mantissa.leading_zeros() - 21;
            let m = (mantissa << shift) & 0x3ff;
            sign | ((113 - shift) << 23) | (m << 13)
        }
        0x1f => sign | 0x7f80_0000 | (mantissa << 13),
        _ => sign | ((exp + 112) << 23) | (mantissa << 13),
    };
    f32::from_bits(bits)
}

impl LinearPremul {
    /// Fully transparent.
    pub const TRANSPARENT: LinearPremul = LinearPremul {
        r: 0.0,
        g: 0.0,
        b: 0.0,
        a: 0.0,
    };

    /// Construct from premultiplied linear components.
    #[inline]
    pub const fn new(r: f32, g: f32, b: f32, a: f32) -> LinearPremul {
        LinearPremul { r, g, b, a }
    }

    /// Recover straight linear (`rgb / a`), returning transparent black when
    /// `a == 0` (the only case where straight color is undefined).
    #[inline]
    pub fn unpremultiply(self) -> LinearStraight {
        if self.a == 0.0 {
            LinearStraight::TRANSPARENT
        } else {
            let inv = 1.0 / self.a;
            LinearStraight {
                r: self.r * inv,
                g: self.g * inv,
                b: self.b * inv,
                a: self.a,
            }
        }
    }

    /// Source-over composite of `self` over `dst`, both premultiplied linear:
    /// `out = src + dst * (1 - src.a)`.
    #[inline]
    pub fn over(self, dst: LinearPremul) -> LinearPremul {
        let inv = 1.0 - self.a;
        LinearPremul {
            r: self.r + dst.r * inv,
            g: self.g + dst.g * inv,
            b: self.b + dst.b * inv,
            a: self.a + dst.a * inv,
        }
    }

    /// Scale all channels (including alpha) by a coverage/opacity scalar. This
    /// is the operation behind [`composite`](crate::composite) — scaling a
    /// premultiplied color keeps it premultiplied.
    #[inline]
    pub fn scale(self, s: f32) -> LinearPremul {
        LinearPremul {
            r: self.r * s,
            g: self.g * s,
            b: self.b * s,
            a: self.a * s,
        }
    }
}

/// One sRGB gamma-encoded channel value `[0, 1]` to linear light.
///
/// IEC 61966-2-1 piecewise transfer: a linear toe below the breakpoint, a
/// gamma-2.4 curve above.
#[inline]
pub fn srgb_to_linear(c: f32) -> f32 {
    if c <= 0.040_45 {
        c / 12.92
    } else {
        powf((c + 0.055) / 1.055, 2.4)
    }
}

/// The inverse of [`srgb_to_linear`]: one linear-light channel `[0, 1]` back to
/// sRGB gamma-encoded.
#[inline]
pub fn linear_to_srgb(c: f32) -> f32 {
    if c <= 0.003_130_8 {
        c * 12.92
    } else {
        1.055 * powf(c, 1.0 / 2.4) - 0.055
    }
}

/// A cube root that keeps the sign, for the out-of-gamut channels extended
/// linear colors carry.
#[inline]
fn signed_cbrt(c: f32) -> f32 {
    if c < 0.0 {
        -powf(-c, 1.0 / 3.0)
    } else {
        powf(c, 1.0 / 3.0)
    }
}

/// Linear-light sRGB `[r, g, b]` to OkLab `[L, a, b]`: the perceptual space
/// whose straight lines are even in lightness and hue.
#[allow(clippy::excessive_precision)]
pub fn linear_srgb_to_oklab(rgb: [f32; 3]) -> [f32; 3] {
    let [r, g, b] = rgb;
    let l = signed_cbrt(0.412_221_470_8 * r + 0.536_332_536_3 * g + 0.051_445_992_9 * b);
    let m = signed_cbrt(0.211_903_498_2 * r + 0.680_699_545_1 * g + 0.107_396_956_6 * b);
    let s = signed_cbrt(0.088_302_461_9 * r + 0.281_718_837_6 * g + 0.629_978_700_5 * b);
    [
        0.210_454_255_3 * l + 0.793_617_785_0 * m - 0.004_072_046_8 * s,
        1.977_998_495_1 * l - 2.428_592_205_0 * m + 0.450_593_709_9 * s,
        0.025_904_037_1 * l + 0.782_771_766_2 * m - 0.808_675_766_0 * s,
    ]
}

/// The inverse of [`linear_srgb_to_oklab`]: OkLab `[L, a, b]` to linear-light
/// sRGB, unclamped.
#[allow(clippy::excessive_precision)]
pub fn oklab_to_linear_srgb(lab: [f32; 3]) -> [f32; 3] {
    let [lightness, a, b] = lab;
    let cube = |c: f32| c * c * c;
    let l = cube(lightness + 0.396_337_777_4 * a + 0.215_803_757_3 * b);
    let m = cube(lightness - 0.105_561_345_8 * a - 0.063_854_172_8 * b);
    let s = cube(lightness - 0.089_484_177_5 * a - 1.291_485_548_0 * b);
    [
        4.076_741_662_1 * l - 3.307_711_591_3 * m + 0.230_969_929_2 * s,
        -1.268_438_004_6 * l + 2.609_757_401_1 * m - 0.341_319_396_5 * s,
        -0.004_196_086_3 * l - 0.703_418_614_7 * m + 1.707_614_701_0 * s,
    ]
}

/// A gamma-encoded sRGB color (the default author/asset space). Components are
/// `[0, 1]`; alpha is linear (not gamma-encoded), per the sRGB convention.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Srgb {
    /// Red, gamma-encoded `[0, 1]`.
    pub r: f32,
    /// Green, gamma-encoded.
    pub g: f32,
    /// Blue, gamma-encoded.
    pub b: f32,
    /// Alpha, linear `[0, 1]`.
    pub a: f32,
}

impl Srgb {
    /// From 8-bit sRGB channels (`0..=255`) with a separate alpha byte.
    #[inline]
    pub fn from_u8(r: u8, g: u8, b: u8, a: u8) -> Srgb {
        Srgb {
            r: r as f32 / 255.0,
            g: g as f32 / 255.0,
            b: b as f32 / 255.0,
            a: a as f32 / 255.0,
        }
    }

    /// From a packed `0xRRGGBBAA` value.
    #[inline]
    pub fn from_rgba32(v: u32) -> Srgb {
        Srgb::from_u8((v >> 24) as u8, (v >> 16) as u8, (v >> 8) as u8, v as u8)
    }

    /// To straight linear RGBA (transfer function on RGB, alpha unchanged).
    #[inline]
    pub fn into_linear_straight(self) -> LinearStraight {
        LinearStraight {
            r: srgb_to_linear(self.r),
            g: srgb_to_linear(self.g),
            b: srgb_to_linear(self.b),
            a: self.a,
        }
    }

    /// To the canonical premultiplied linear representation.
    #[inline]
    pub fn into_linear_premul(self) -> LinearPremul {
        self.into_linear_straight().premultiply()
    }
}

/// A Display-P3 color (gamma-encoded with the sRGB transfer, wide-gamut
/// primaries). Converts to linear-sRGB primaries so the whole pipeline shares
/// one working space.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct DisplayP3 {
    /// Red, gamma-encoded `[0, 1]`.
    pub r: f32,
    /// Green, gamma-encoded.
    pub g: f32,
    /// Blue, gamma-encoded.
    pub b: f32,
    /// Alpha, linear `[0, 1]`.
    pub a: f32,
}

impl DisplayP3 {
    /// To straight linear-sRGB RGBA: sRGB transfer per channel, then the
    /// P3→sRGB primary matrix. Values may fall outside `[0, 1]` for colors
    /// outside the sRGB gamut (extended-range linear).
    #[inline]
    pub fn into_linear_straight(self) -> LinearStraight {
        let r = srgb_to_linear(self.r);
        let g = srgb_to_linear(self.g);
        let b = srgb_to_linear(self.b);
        // Display-P3 linear -> linear sRGB (D65), Bradford-adapted.
        LinearStraight {
            r: 1.224_940_2 * r - 0.224_940_18 * g + 0.0 * b,
            g: -0.042_056_955 * r + 1.042_057 * g + 0.0 * b,
            b: -0.019_637_555 * r - 0.078_636_04 * g + 1.098_273_6 * b,
            a: self.a,
        }
    }

    /// To the canonical premultiplied linear representation.
    #[inline]
    pub fn into_linear_premul(self) -> LinearPremul {
        self.into_linear_straight().premultiply()
    }
}

/// Already-linear sRGB-primaries RGBA in `[0, 1]` (e.g. a color computed in
/// linear space or decoded from a linear asset).
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct LinearSrgb {
    /// Red, linear `[0, 1]`.
    pub r: f32,
    /// Green, linear.
    pub g: f32,
    /// Blue, linear.
    pub b: f32,
    /// Alpha `[0, 1]`.
    pub a: f32,
}

impl LinearSrgb {
    /// To straight linear (identity on RGB; this space *is* the working space).
    #[inline]
    pub fn into_linear_straight(self) -> LinearStraight {
        LinearStraight {
            r: self.r,
            g: self.g,
            b: self.b,
            a: self.a,
        }
    }

    /// To the canonical premultiplied linear representation.
    #[inline]
    pub fn into_linear_premul(self) -> LinearPremul {
        self.into_linear_straight().premultiply()
    }
}

/// Extended-range linear sRGB-primaries RGBA: linear light with channel values
/// permitted outside `[0, 1]` (HDR, wide-gamut, or intermediate results).
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct ExtendedLinear {
    /// Red, linear (unbounded).
    pub r: f32,
    /// Green, linear (unbounded).
    pub g: f32,
    /// Blue, linear (unbounded).
    pub b: f32,
    /// Alpha `[0, 1]`.
    pub a: f32,
}

impl ExtendedLinear {
    /// To straight linear (identity on RGB; range is preserved, not clamped).
    #[inline]
    pub fn into_linear_straight(self) -> LinearStraight {
        LinearStraight {
            r: self.r,
            g: self.g,
            b: self.b,
            a: self.a,
        }
    }

    /// To the canonical premultiplied linear representation.
    #[inline]
    pub fn into_linear_premul(self) -> LinearPremul {
        self.into_linear_straight().premultiply()
    }
}

/// The color space a gradient's stops are interpolated *in* — an explicit
/// author choice, never inferred from the target texture format or color-target
/// class. Interpolating the same two stops in different spaces yields
/// visibly different midtones (linear-RGB darkens the midpoint of a
/// red→green ramp; gamma sRGB keeps it brighter), so the space is part of the
/// gradient's identity and its baked LUT key.
///
/// The renderer bakes stops into a linear-light premultiplied LUT regardless of
/// the interpolation space; the space only chooses *where* the per-texel lerp
/// happens before the result is stored linear.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default)]
pub enum InterpolationSpace {
    /// Interpolate directly in linear light (the working space): lerp the
    /// already-linear stop colors, store linear. The native, cheapest path and
    /// the default.
    #[default]
    LinearRgb,
    /// Interpolate in gamma-encoded sRGB: encode each stop to sRGB, lerp there,
    /// then decode each interpolated texel back to linear for storage. Matches
    /// the "web" gradient look.
    Srgb,
    /// Interpolate in the perceptual OkLab space ([`linear_srgb_to_oklab`]):
    /// even lightness along the ramp, and no grey dip between complementary
    /// hues.
    OkLab,
}

/// How a gradient samples parameter values outside the `[0, 1]` stop range.
/// Applied to the gradient parameter `t` before the LUT/stop lookup;
/// distinct from a texture address mode, which wraps texel coordinates.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default)]
pub enum ExtendMode {
    /// Clamp `t` to `[0, 1]` — the end stops extend outward.
    #[default]
    Clamp,
    /// Repeat the `[0, 1]` ramp (`fract(t)`), tiling the gradient.
    Repeat,
    /// Mirror the ramp on each repeat (triangle wave), so adjacent tiles share
    /// an edge color with no seam.
    Mirror,
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_packed_color_within_srgb_is_its_hex_and_one_past_it_keeps_its_channels() {
        let red = Srgb::from_rgba32(0xff3366cc).into_linear_straight();
        assert_eq!(red.to_packed(), 0xff3366cc);
        let green = DisplayP3 {
            r: 0.0,
            g: 1.0,
            b: 0.0,
            a: 1.0,
        }
        .into_linear_straight();
        let packed = green.to_packed();
        assert_ne!(packed & PACKED_WIDE, 0);
        let back = LinearStraight::from_packed(packed);
        for (a, b) in [(back.r, green.r), (back.g, green.g), (back.b, green.b)] {
            assert!((a - b).abs() < 1e-3, "{back:?} {green:?}");
        }
        let bright = LinearStraight::new(4.0, 2.0, 0.5, 0.5);
        assert_eq!(
            LinearStraight::from_packed(bright.to_packed()),
            LinearStraight::new(4.0, 2.0, 0.5, 128.0 / 255.0)
        );
        for h in [0x0000, 0x0001, 0x03ff, 0x3c00, 0xbc00, 0x7bff, 0x3555] {
            assert_eq!(f32_to_f16(f16_to_f32(h)), h, "{h:#x}");
        }
    }

    #[test]
    fn oklch_names_the_color_css_does_and_maps_into_srgb_keeping_its_hue() {
        // `oklch(0.628 0.2577 29.23)` is sRGB's red.
        let red = LinearStraight::oklch(0.627_955, 0.257_683, 29.233_885, 1.0);
        assert!(
            (red.r - 1.0).abs() < 2e-3 && red.g.abs() < 2e-3 && red.b.abs() < 2e-3,
            "{red:?}"
        );
        // P3's green on an sRGB display: in it, still green, and lighter
        // than black.
        let green = DisplayP3 {
            r: 0.0,
            g: 1.0,
            b: 0.0,
            a: 1.0,
        }
        .into_linear_straight();
        let mapped = green.gamut_mapped();
        assert!(
            mapped.in_srgb() && mapped.g > 0.8 && mapped.r < 0.3 && mapped.b < 0.3,
            "{mapped:?}"
        );
        let hue = |c: LinearStraight| {
            let [_, a, b] = linear_srgb_to_oklab([c.r, c.g, c.b]);
            libm::atan2f(b, a)
        };
        assert!((hue(mapped) - hue(green)).abs() < 0.05);
        // Twice SDR white is white; a color within sRGB is itself.
        assert_eq!(
            LinearStraight::new(2.0, 2.0, 2.0, 1.0).gamut_mapped(),
            LinearStraight::new(1.0, 1.0, 1.0, 1.0)
        );
        let within = LinearStraight::new(0.2, 0.4, 0.6, 1.0);
        assert_eq!(within.gamut_mapped(), within);
    }

    #[test]
    fn light_past_a_headroom_is_scaled_into_it_keeping_its_hue_and_gamut() {
        let amber = LinearStraight::new(4.0, 1.6, 0.4, 0.5);
        let lit = amber.light_mapped(2.0);
        let k = lit.r / amber.r;
        assert!(
            (lit.peak() - 2.0).abs() < 1e-4
                && (lit.g - amber.g * k).abs() < 1e-5
                && (lit.b - amber.b * k).abs() < 1e-5
                && lit.a == amber.a,
            "{lit:?}"
        );
        assert_eq!(amber.light_mapped(4.0), amber);
        // P3's red is no brighter than SDR white, though sRGB's red channel
        // passes 1 to reach it; twice as bright, it keeps the channels below
        // zero its gamut reaches with.
        let red = DisplayP3 {
            r: 1.0,
            g: 0.0,
            b: 0.0,
            a: 1.0,
        }
        .into_linear_straight();
        assert!(red.r > 1.2 && (red.peak() - 1.0).abs() < 1e-4, "{red:?}");
        assert_eq!(red.light_mapped(1.0), red);
        let bright = LinearStraight::new(red.r * 2.0, red.g * 2.0, red.b * 2.0, 1.0);
        let lit = bright.light_mapped(1.5);
        assert!(
            (lit.peak() - 1.5).abs() < 1e-4 && lit.g < 0.0 && lit.b < 0.0,
            "{lit:?}"
        );
        assert!((LinearStraight::new(1.0, 1.0, 1.0, 1.0).peak() - 1.0).abs() < 1e-6);
    }

    #[test]
    fn oklab_holds_the_reference_values_and_comes_back() {
        let near =
            |x: [f32; 3], y: [f32; 3], eps: f32| x.iter().zip(&y).all(|(a, b)| (a - b).abs() < eps);
        // White is lightness 1 without hue; pure red as its definition gives.
        assert!(near(linear_srgb_to_oklab([1.0; 3]), [1.0, 0.0, 0.0], 1e-4));
        assert!(near(
            linear_srgb_to_oklab([1.0, 0.0, 0.0]),
            [0.627_955, 0.224_863, 0.125_846],
            1e-4
        ));
        assert_eq!(linear_srgb_to_oklab([0.0; 3]), [0.0; 3]);
        for rgb in [
            [0.2, 0.5, 0.9],
            [1.0, 0.0, 1.0],
            [0.01, 0.0, 0.3],
            [-0.1, 0.4, 1.2],
        ] {
            let back = oklab_to_linear_srgb(linear_srgb_to_oklab(rgb));
            assert!(near(back, rgb, 1e-4), "{rgb:?} came back {back:?}");
        }
    }

    #[inline]
    fn close(a: f32, b: f32) -> bool {
        (a - b).abs() < 1e-5
    }

    #[test]
    fn srgb_linear_round_trip() {
        for i in 0..=255u32 {
            let c = i as f32 / 255.0;
            let round = linear_to_srgb(srgb_to_linear(c));
            assert!(close(c, round), "c={c} round={round}");
        }
    }

    #[test]
    fn srgb_transfer_endpoints_and_breakpoint() {
        assert!(close(srgb_to_linear(0.0), 0.0));
        assert!(close(srgb_to_linear(1.0), 1.0));
        // Continuity across the piecewise breakpoint.
        let toe = srgb_to_linear(0.040_45);
        let curve = powf((0.040_45 + 0.055) / 1.055f32, 2.4);
        assert!((toe - curve).abs() < 1e-4);
    }

    #[test]
    fn premultiply_unpremultiply_identity() {
        let s = LinearStraight::new(0.8, 0.4, 0.2, 0.5);
        let round = s.premultiply().unpremultiply();
        assert!(close(s.r, round.r) && close(s.g, round.g) && close(s.b, round.b));
        assert!(close(s.a, round.a));
    }

    #[test]
    fn unpremultiply_zero_alpha_is_transparent() {
        let p = LinearPremul::new(0.0, 0.0, 0.0, 0.0);
        assert_eq!(p.unpremultiply(), LinearStraight::TRANSPARENT);
    }

    #[test]
    fn premultiply_scales_rgb_by_alpha() {
        let p = LinearStraight::new(1.0, 0.5, 0.25, 0.5).premultiply();
        assert!(close(p.r, 0.5) && close(p.g, 0.25) && close(p.b, 0.125) && close(p.a, 0.5));
    }

    #[test]
    fn over_transparent_is_dst() {
        let dst = LinearPremul::new(0.3, 0.2, 0.1, 0.7);
        let out = LinearPremul::TRANSPARENT.over(dst);
        assert_eq!(out, dst);
    }

    #[test]
    fn over_opaque_is_src() {
        let src = LinearPremul::new(0.3, 0.2, 0.1, 1.0);
        let dst = LinearPremul::new(0.9, 0.9, 0.9, 1.0);
        let out = src.over(dst);
        assert_eq!(out, src);
    }

    #[test]
    fn srgb_white_is_linear_one() {
        let l = Srgb::from_u8(255, 255, 255, 255).into_linear_straight();
        assert!(close(l.r, 1.0) && close(l.g, 1.0) && close(l.b, 1.0) && close(l.a, 1.0));
    }

    #[test]
    fn p3_maps_neutral_gray_to_same_gray() {
        // A neutral (equal-channel) P3 color stays neutral in linear sRGB.
        let l = DisplayP3 {
            r: 0.5,
            g: 0.5,
            b: 0.5,
            a: 1.0,
        }
        .into_linear_straight();
        assert!((l.r - l.g).abs() < 1e-4 && (l.g - l.b).abs() < 1e-4);
    }

    #[test]
    fn interpolation_space_defaults_to_linear() {
        assert_eq!(InterpolationSpace::default(), InterpolationSpace::LinearRgb);
    }

    #[test]
    fn extend_mode_defaults_to_clamp() {
        assert_eq!(ExtendMode::default(), ExtendMode::Clamp);
    }

    #[test]
    fn linear_srgb_is_identity_on_rgb() {
        let l = LinearSrgb {
            r: 0.3,
            g: 0.6,
            b: 0.9,
            a: 0.5,
        }
        .into_linear_straight();
        assert_eq!(l, LinearStraight::new(0.3, 0.6, 0.9, 0.5));
    }
}
