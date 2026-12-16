//! The built-in shaders on the CPU: each decodes its instance, says which
//! target pixels it can touch, and shades the rows of a clip rect.
//!
//! A built-in's fragment math is restated here operation for operation from
//! its shader IR (SDFs, AA ramps, sampling conventions), so the raster matches
//! a device to within rounding. A draw's place moves where it lands, not
//! what it computes: every pixel is shaded at its center mapped back through
//! the place, as the vertex stage places the quad and the fragment sees
//! unplaced coordinates.

use super::TILE;
use super::sample::{View, sample, texture_bindings};
use crate::instance::AttrFormat;
use crate::resource::{BuiltinShader, SamplerDesc};
use crate::{DrawCommand, TextureId};

use AttrFormat::{
    Float1 as F1, Float2 as F2, Float3 as F3, Float4 as F4, Uint1 as U1, Uint4 as U4,
};

/// The most fields a built-in reads.
pub(super) const MAX_FIELDS: usize = 24;

/// The fields `builtin` reads, in the order its decoder indexes them.
pub(super) fn schema(builtin: BuiltinShader) -> &'static [(&'static str, AttrFormat)] {
    const RECT: [(&str, AttrFormat); 2] = [("rect_pos", F2), ("rect_size", F2)];
    match builtin {
        BuiltinShader::Quad => &[
            RECT[0],
            RECT[1],
            ("color", F4),
            ("radius", F1),
            ("border_width", F1),
            ("border_color", F4),
        ],
        BuiltinShader::AnalyticRRect => &[
            RECT[0],
            RECT[1],
            ("color", F4),
            ("radius", F4),
            ("border_width", F1),
            ("border_color", F4),
            ("shape", F1),
        ],
        BuiltinShader::AnalyticEllipse | BuiltinShader::AnalyticCapsule => &[
            RECT[0],
            RECT[1],
            ("color", F4),
            ("border_width", F1),
            ("border_color", F4),
        ],
        BuiltinShader::AnalyticLine => &[
            ("p0", F2),
            ("p1", F2),
            ("width", F1),
            ("color", F4),
            ("cap", U1),
            ("border_width", F1),
            ("border_color", F4),
        ],
        BuiltinShader::AnalyticShadow => &[
            RECT[0],
            RECT[1],
            ("color", F4),
            ("radius", F4),
            ("offset", F2),
            ("sigma", F1),
            ("spread", F1),
            ("shape", U1),
            ("inner", U1),
        ],
        BuiltinShader::Image => &[
            RECT[0],
            RECT[1],
            ("uv_pos", F2),
            ("uv_size", F2),
            ("color", F4),
            ("mask_pos", F2),
            ("mask_size", F2),
            ("mask_radius", F4),
            ("turn", F2),
            ("mask_shape", F1),
            ("tone", F2),
            ("slot", F1),
            ("recolor", F1),
        ],
        BuiltinShader::GlyphRun | BuiltinShader::Mtsdf | BuiltinShader::GlyphCurves => &[
            RECT[0],
            RECT[1],
            ("uv_pos", F2),
            ("uv_size", F2),
            ("color", F4),
            ("turn", F2),
            ("grow", F1),
        ],
        BuiltinShader::Blur => &[
            RECT[0],
            RECT[1],
            ("uv_pos", F2),
            ("uv_size", F2),
            ("dir", F2),
            ("sigma", F1),
            ("radius", F1),
        ],
        BuiltinShader::ColorTransform => &[
            RECT[0],
            RECT[1],
            ("uv_pos", F2),
            ("uv_size", F2),
            ("row0", F4),
            ("row1", F4),
            ("row2", F4),
            ("row3", F4),
            ("offset", F4),
            ("gamma", F1),
        ],
        BuiltinShader::LayerFilter => &[
            RECT[0],
            RECT[1],
            ("uv_pos", F2),
            ("uv_size", F2),
            ("kind", U1),
            ("octaves", U1),
            ("flags", U1),
            ("noise_x", F3),
            ("noise_y", F3),
            ("frequency", F2),
            ("stitch", F4),
            ("displace", F4),
            ("taps", F3),
        ],
        BuiltinShader::OutputEncode => &[
            RECT[0],
            RECT[1],
            ("uv_pos", F2),
            ("uv_size", F2),
            ("dither", F1),
            ("encode", F1),
            ("gain", F1),
        ],
        BuiltinShader::Material => &[
            ("rect", F4),
            ("uv", F4),
            ("red", F4),
            ("green", F4),
            ("blue", F4),
            ("radius", F4),
            ("lens", F4),
            ("glint", F4),
            ("tone", F4),
            ("adapt", F4),
            ("glow", F4),
            ("shapes01", U4),
            ("shapes23", U4),
            ("outline", F2),
        ],
        BuiltinShader::AdvancedBlend => &[
            RECT[0],
            RECT[1],
            ("uv_rect", F4),
            ("dst_rect", F4),
            ("mode", U1),
            ("opacity", F1),
            ("light", F4),
            ("dark", F4),
            ("red", F4),
            ("green", F4),
            ("blue", F4),
            ("adapt", F4),
            ("glass", F4),
            ("tone", F4),
        ],
        BuiltinShader::Projected => &[
            RECT[0],
            RECT[1],
            ("uv_pos", F2),
            ("uv_size", F2),
            ("hx", F3),
            ("hy", F3),
            ("ho", F3),
            ("mask_pos", F2),
            ("mask_size", F2),
            ("mask_radius", F4),
            ("mask_shape", F1),
            ("opacity", F1),
            ("pad", F1),
        ],
        BuiltinShader::Gradient => &[
            ("rect", F4),
            ("kind", U1),
            ("extend", U1),
            ("points", F4),
            ("lut_v", F1),
            ("use_lut", U1),
            ("color0", F4),
            ("color1", F4),
            ("mask", F4),
            ("mask_radius", F4),
            ("cover", F4),
            ("mask_shape", F1),
            ("frame", F4),
        ],
        BuiltinShader::Path | BuiltinShader::Mesh => {
            &[("pos", F2), ("color", F4), ("edge", F1), ("extrude", F2)]
        }
        BuiltinShader::PaintMesh => &[
            ("pos", F2),
            ("edge", F1),
            ("extrude", F2),
            ("ramp", F2),
            ("conic", F2),
            ("lut_v", F1),
            ("alpha", F1),
            ("mode", U1),
        ],
        BuiltinShader::LineMesh => &[
            ("pos", U1),
            ("extrude", U1),
            ("color", U1),
            ("dist", F1),
            ("shape", U1),
            ("dash", U1),
        ],
        // The scene pass reads its vertices and instances whole (`scene`).
        BuiltinShader::Layer | BuiltinShader::Scene => &[],
    }
}

/// One instance's (or vertex's) bytes and where its fields sit.
#[derive(Clone, Copy)]
pub(super) struct Inst<'a> {
    pub bytes: &'a [u8],
    pub offsets: &'a [u16; MAX_FIELDS],
}

impl Inst<'_> {
    #[inline]
    fn word(&self, field: usize, i: usize) -> [u8; 4] {
        let at = usize::from(self.offsets[field]) + i * 4;
        self.bytes[at..at + 4].try_into().expect("four bytes")
    }

    #[inline]
    pub(super) fn f1(&self, field: usize) -> f32 {
        f32::from_le_bytes(self.word(field, 0))
    }

    #[inline]
    pub(super) fn u1(&self, field: usize) -> u32 {
        u32::from_le_bytes(self.word(field, 0))
    }

    #[inline]
    pub(super) fn f2(&self, field: usize) -> [f32; 2] {
        std::array::from_fn(|i| f32::from_le_bytes(self.word(field, i)))
    }

    #[inline]
    pub(super) fn f3(&self, field: usize) -> [f32; 3] {
        std::array::from_fn(|i| f32::from_le_bytes(self.word(field, i)))
    }

    #[inline]
    pub(super) fn f4(&self, field: usize) -> [f32; 4] {
        std::array::from_fn(|i| f32::from_le_bytes(self.word(field, i)))
    }

    #[inline]
    pub(super) fn u4(&self, field: usize) -> [u32; 4] {
        std::array::from_fn(|i| u32::from_le_bytes(self.word(field, i)))
    }
}

/// Where a draw writes its rows.
pub(super) trait Rows {
    /// `src` (premultiplied) composited source-over at `(x0.., y)`.
    fn blend(&mut self, y: u32, x0: u32, src: &[[f32; 4]]);
    /// The same, through the target's ordered dither when it has one.
    fn blend_dithered(&mut self, y: u32, x0: u32, src: &[[f32; 4]]);
    /// `src` written as is.
    fn replace(&mut self, y: u32, x0: u32, src: &[[f32; 4]]);
    /// The pixels at `(x0.., y)`, premultiplied.
    fn load(&self, y: u32, x0: u32, out: &mut [[f32; 4]]);
}

/// Where a draw goes: the affine its view uniforms carry, `x' = a·x + c·y + e`,
/// `y' = b·x + d·y + f`.
#[derive(Debug, Clone, Copy, PartialEq)]
pub(super) struct Place {
    pub a: f32,
    pub b: f32,
    pub c: f32,
    pub d: f32,
    pub e: f32,
    pub f: f32,
}

impl Place {
    pub(super) const IDENTITY: Place = Place {
        a: 1.0,
        b: 0.0,
        c: 0.0,
        d: 1.0,
        e: 0.0,
        f: 0.0,
    };

    /// A translation by `[x, y]`.
    pub(super) fn shift([x, y]: [f32; 2]) -> Place {
        Place {
            e: x,
            f: y,
            ..Place::IDENTITY
        }
    }

    #[inline]
    pub(super) fn apply(&self, [x, y]: [f32; 2]) -> [f32; 2] {
        [
            self.a * x + self.c * y + self.e,
            self.b * x + self.d * y + self.f,
        ]
    }

    /// `v` turned by the place's axes, each normalized: a screen offset the
    /// place rotates but does not scale.
    #[inline]
    pub(super) fn turn(&self, [x, y]: [f32; 2]) -> [f32; 2] {
        let kx = x / self.a.hypot(self.b).max(1e-6);
        let ky = y / self.c.hypot(self.d).max(1e-6);
        [self.a * kx + self.c * ky, self.b * kx + self.d * ky]
    }

    /// Whether it only translates.
    #[inline]
    pub(super) fn is_shift(&self) -> bool {
        self.a == 1.0 && self.b == 0.0 && self.c == 0.0 && self.d == 1.0
    }

    /// The inverse, the identity for a singular place.
    pub(super) fn inverse(&self) -> Place {
        let det = self.a * self.d - self.b * self.c;
        if !det.is_finite() || det.abs() < 1e-12 {
            return Place::IDENTITY;
        }
        let k = 1.0 / det;
        Place {
            a: self.d * k,
            b: -self.b * k,
            c: -self.c * k,
            d: self.a * k,
            e: (self.c * self.f - self.d * self.e) * k,
            f: (self.b * self.e - self.a * self.f) * k,
        }
    }

    /// How much it stretches a length: the geometric mean of its axes.
    #[inline]
    fn stretch(&self) -> f32 {
        (self.a * self.d - self.b * self.c).abs().sqrt()
    }

    /// The box `[x0, y0, x1, y1]` it maps `[min, max]` into.
    fn bounds(&self, min: [f32; 2], max: [f32; 2]) -> [f32; 4] {
        let corners = [min, [max[0], min[1]], [min[0], max[1]], max].map(|p| self.apply(p));
        corners.iter().fold(
            [
                f32::INFINITY,
                f32::INFINITY,
                f32::NEG_INFINITY,
                f32::NEG_INFINITY,
            ],
            |r, p| {
                [
                    r[0].min(p[0]),
                    r[1].min(p[1]),
                    r[2].max(p[0]),
                    r[3].max(p[1]),
                ]
            },
        )
    }
}

/// What a draw reads besides its instance: the resources its bind group
/// names, where its root put it, and the window of the deferred layer it
/// composites, if any, standing in for that layer's texture.
pub(super) struct Cx<'a> {
    pub res: &'a super::Resources,
    pub cmd: &'a DrawCommand,
    pub place: Place,
    /// `place` undone: target units back to the draw's coordinates.
    pub unplace: Place,
    /// Target pixels per unit of the draw's coordinates.
    pub scale: f32,
    pub layer: Option<(TextureId, View<'a>)>,
    /// The rounded clips the draw keeps to.
    pub clip: Option<RoundClip>,
}

/// The rounded clips a draw keeps to, in target units: each one's box
/// `[x, y, w, h]` (no width for none) and corner radii in the Quad's
/// convention, innermost first, `scale` target pixels a unit.
#[derive(Debug, Clone, Copy, PartialEq)]
pub(super) struct RoundClip {
    /// Each clip's box, corner radii and corner shape.
    pub clips: [([f32; 4], [f32; 4], f32); 2],
    pub scale: f32,
}

impl RoundClip {
    /// How much of the sample at target pixel position `px` the clips keep,
    /// antialiased over one pixel, as a fragment's `clip_cover` evaluates it.
    #[inline]
    pub(super) fn cover(&self, px: [f32; 2]) -> f32 {
        let p = [px[0] / self.scale, px[1] / self.scale];
        let keep = |&(rect, radii, shape): &([f32; 4], [f32; 4], f32)| {
            if rect[2] <= 0.0 {
                return 1.0;
            }
            let half = [rect[2] * 0.5, rect[3] * 0.5];
            let center = [rect[0] + half[0], rect[1] + half[1]];
            rounded_cover(p, center, half, radii, shape, self.scale)
        };
        keep(&self.clips[0]).min(keep(&self.clips[1]))
    }
}

impl Cx<'_> {
    /// The draw's coordinates at the center of pixel `(x, y)`.
    #[inline]
    fn at(&self, x: u32, y: u32) -> [f32; 2] {
        self.unplace
            .apply([(x as f32 + 0.5) / self.scale, (y as f32 + 0.5) / self.scale])
    }

    /// Target pixels per unit of the draw's coordinates, as placed.
    #[inline]
    fn pixels(&self) -> f32 {
        self.scale * self.place.stretch()
    }

    /// The analytic AA factor: device pixels per unit of the sample position,
    /// as a fragment's `aa_factor` evaluates it. An edge's coverage ramps over
    /// one device pixel centred on it, `0.5 - d * aa`.
    #[inline]
    fn aa(&self) -> f32 {
        self.pixels()
    }

    /// Whether the textured quad `[pos, pos + size)` covers sample `p`: always
    /// where only a shift placed it (its pixels are exactly the ones whose
    /// centers it holds), by the same rule where it is turned.
    #[inline]
    fn covers(&self, p: [f32; 2], pos: [f32; 2], size: [f32; 2]) -> bool {
        self.place.is_shift()
            || (p[0] >= pos[0]
                && p[1] >= pos[1]
                && p[0] < pos[0] + size[0]
                && p[1] < pos[1] + size[1])
    }
}

/// The target pixels `[x0, y0, x1, y1)` a draw may touch inside a
/// `width × height` target.
pub(super) type PxRect = [u32; 4];

/// The pixels a shape covers, padded by `pad` units and one pixel on every
/// side, `scale` pixels to a unit.
fn padded(min: [f32; 2], max: [f32; 2], pad: [f32; 2], place: Place, scale: f32) -> [f32; 4] {
    let r = place.bounds(
        [min[0] - pad[0], min[1] - pad[1]],
        [max[0] + pad[0], max[1] + pad[1]],
    );
    [
        (r[0] * scale).floor() - 1.0,
        (r[1] * scale).floor() - 1.0,
        (r[2] * scale).ceil() + 1.0,
        (r[3] * scale).ceil() + 1.0,
    ]
}

/// The pixels whose centers fall inside `[pos, pos + size)` (the top-left
/// rule a device applies to an axis-aligned quad), `scale` pixels to a unit;
/// where the quad is turned, every pixel its box touches.
fn centers(pos: [f32; 2], size: [f32; 2], place: Place, scale: f32) -> [f32; 4] {
    if !place.is_shift() {
        return padded(
            pos,
            [pos[0] + size[0], pos[1] + size[1]],
            [0.0; 2],
            place,
            scale,
        );
    }
    let x = (pos[0] + place.e) * scale;
    let y = (pos[1] + place.f) * scale;
    [
        (x - 0.5).ceil(),
        (y - 0.5).ceil(),
        (x + size[0] * scale - 0.5).ceil(),
        (y + size[1] * scale - 0.5).ceil(),
    ]
}

/// `r` cut to `[0, w) × [0, h)`, or `None` when empty.
pub(super) fn to_pixels(r: [f32; 4], w: u32, h: u32) -> Option<PxRect> {
    let x0 = r[0].clamp(0.0, w as f32) as u32;
    let y0 = r[1].clamp(0.0, h as f32) as u32;
    let x1 = r[2].clamp(0.0, w as f32) as u32;
    let y1 = r[3].clamp(0.0, h as f32) as u32;
    (x1 > x0 && y1 > y0).then_some([x0, y0, x1, y1])
}

/// The pixels instance `i` of `builtin` can touch, before clipping, `scale`
/// pixels to a unit of its coordinates.
pub(super) fn bounds(
    builtin: BuiltinShader,
    i: &Inst<'_>,
    place: Place,
    scale: f32,
) -> Option<[f32; 4]> {
    let rect = |i: &Inst<'_>| {
        let (pos, size) = (i.f2(0), i.f2(1));
        (pos, [pos[0] + size[0], pos[1] + size[1]], size)
    };
    Some(match builtin {
        BuiltinShader::Quad
        | BuiltinShader::AnalyticRRect
        | BuiltinShader::AnalyticEllipse
        | BuiltinShader::AnalyticCapsule => {
            let (min, max, _) = rect(i);
            padded(min, max, [0.0, 0.0], place, scale)
        }
        BuiltinShader::Material | BuiltinShader::Gradient => {
            let [x, y, w, h] = i.f4(0);
            padded([x, y], [x + w, y + h], [0.0, 0.0], place, scale)
        }
        BuiltinShader::AnalyticLine => {
            let (p0, p1, hw, cap) = (i.f2(0), i.f2(1), i.f1(2) * 0.5, i.u1(4));
            let margin = hw + if cap == 0 { 0.0 } else { hw };
            padded(
                [p0[0].min(p1[0]), p0[1].min(p1[1])],
                [p0[0].max(p1[0]), p0[1].max(p1[1])],
                [margin, margin],
                place,
                scale,
            )
        }
        BuiltinShader::AnalyticShadow => {
            let (min, max, _) = rect(i);
            let (offset, sigma, spread) = (i.f2(4), i.f1(5), i.f1(6));
            let reach = 3.0 * sigma + spread.max(0.0);
            padded(
                min,
                max,
                [reach + offset[0].abs(), reach + offset[1].abs()],
                place,
                scale,
            )
        }
        BuiltinShader::Image
        | BuiltinShader::GlyphRun
        | BuiltinShader::Mtsdf
        | BuiltinShader::GlyphCurves
            if Turn::of(builtin, i).is_some() =>
        {
            let (pos, _, size) = rect(i);
            if size[0] <= 0.0 || size[1] <= 0.0 {
                return None;
            }
            let [x0, y0, x1, y1] = Turn::of(builtin, i)?.bounds(pos, size);
            padded([x0, y0], [x1, y1], [0.0; 2], place, scale)
        }
        BuiltinShader::Image
        | BuiltinShader::GlyphRun
        | BuiltinShader::Mtsdf
        | BuiltinShader::GlyphCurves
        | BuiltinShader::Blur
        | BuiltinShader::ColorTransform
        | BuiltinShader::LayerFilter
        | BuiltinShader::OutputEncode
        | BuiltinShader::AdvancedBlend => {
            let (pos, _, size) = rect(i);
            if size[0] <= 0.0 || size[1] <= 0.0 {
                return None;
            }
            centers(pos, size, place, scale)
        }
        BuiltinShader::Projected => {
            let (pos, size, pad) = (i.f2(0), i.f2(1), i.f1(12));
            if size[0] <= 0.0 || size[1] <= 0.0 {
                return None;
            }
            let cols = [i.f3(4), i.f3(5), i.f3(6)];
            let (x0, y0, x1, y1) = (
                pos[0] - pad,
                pos[1] - pad,
                pos[0] + size[0] + pad,
                pos[1] + size[1] + pad,
            );
            let mut lo = [f32::INFINITY; 2];
            let mut hi = [f32::NEG_INFINITY; 2];
            for [x, y] in [[x0, y0], [x1, y0], [x0, y1], [x1, y1]] {
                let h: [f32; 3] =
                    std::array::from_fn(|k| cols[0][k] * x + cols[1][k] * y + cols[2][k]);
                // A corner at or behind the eye: the plane reaches past the
                // horizon, which a composite never asks to draw.
                if h[2] <= 1e-4 {
                    return None;
                }
                for k in 0..2 {
                    lo[k] = lo[k].min(h[k] / h[2]);
                    hi[k] = hi[k].max(h[k] / h[2]);
                }
            }
            padded(lo, hi, [0.0; 2], place, scale)
        }
        BuiltinShader::Path
        | BuiltinShader::Mesh
        | BuiltinShader::PaintMesh
        | BuiltinShader::LineMesh
        | BuiltinShader::Layer
        | BuiltinShader::Scene => {
            return None;
        }
    })
}

/// Whether `builtin` reads its texture 0 only through [`source_region`]'s
/// mapping, so a layer it composites can be evaluated for one clip at a time.
/// The output encode reads a target kept across frames, which must hold its
/// pixels.
pub(super) fn composites_by_region(builtin: BuiltinShader) -> bool {
    matches!(
        builtin,
        BuiltinShader::Image | BuiltinShader::ColorTransform
    )
}

/// The texels of a `width × height` texture 0 that instance `i` of `builtin`
/// fetches while shading `clip` through a clamp-to-edge sampler, one texel of
/// margin wide on every side; `None` when `builtin` does not
/// [composite by region](composites_by_region).
pub(super) fn source_region(
    builtin: BuiltinShader,
    i: &Inst<'_>,
    place: Place,
    scale: f32,
    clip: PxRect,
    [width, height]: [u32; 2],
) -> Option<PxRect> {
    if !composites_by_region(builtin) || width == 0 || height == 0 {
        return None;
    }
    let map = UvMap::of(i, 2, 3);
    let mut r = place.inverse().bounds(
        [
            (clip[0] as f32 + 0.5) / scale,
            (clip[1] as f32 + 0.5) / scale,
        ],
        [
            (clip[2] as f32 - 0.5) / scale,
            (clip[3] as f32 - 0.5) / scale,
        ],
    );
    if let Some(turn) = Turn::of(builtin, i) {
        r = turn.undone_bounds([r[0], r[1]], [r[2], r[3]]);
    }
    let lo = map.at([r[0], r[1]]);
    let hi = map.at([r[2], r[3]]);
    // A bilinear fetch reads `floor(t)` and the texel after it, a nearest one
    // `round(t)`, at `t = u·n − ½`; one more texel each way absorbs rounding.
    let span = |a: f32, b: f32, n: u32| {
        let t0 = a.min(b) * n as f32 - 0.5;
        let t1 = a.max(b) * n as f32 - 0.5;
        if !(t0.is_finite() && t1.is_finite()) {
            return (0, n);
        }
        let first = (t0.floor() - 1.0).clamp(0.0, (n - 1) as f32) as u32;
        let last = (t1.floor() + 2.0).clamp(0.0, (n - 1) as f32) as u32;
        (first, last + 1)
    };
    let (x0, x1) = span(lo[0], hi[0], width);
    let (y0, y1) = span(lo[1], hi[1], height);
    Some([x0, y0, x1, y1])
}

/// Shades instance `i` of `builtin` into the rows of `clip`.
pub(super) fn draw(
    builtin: BuiltinShader,
    cx: &Cx<'_>,
    i: &Inst<'_>,
    out: &mut dyn Rows,
    clip: PxRect,
) {
    match builtin {
        BuiltinShader::Quad => {
            let (pos, size) = (i.f2(0), i.f2(1));
            let half = [size[0] * 0.5, size[1] * 0.5];
            let center = [pos[0] + half[0], pos[1] + half[1]];
            // IQ box SDF radius: doubled then clamped to the smaller half-extent.
            let k = (2.0 * i.f1(3)).min(half[0].min(half[1]));
            let paint = Paint::of(i.f4(2), i.f1(4), i.f4(5), cx.aa());
            shade(cx, out, clip, |p| paint.at(box_sdf(p, center, half, k)));
        }
        BuiltinShader::AnalyticRRect => {
            let (pos, size, radii, shape) = (i.f2(0), i.f2(1), i.f4(3), i.f1(6));
            let half = [size[0] * 0.5, size[1] * 0.5];
            let center = [pos[0] + half[0], pos[1] + half[1]];
            let paint = Paint::of(i.f4(2), i.f1(4), i.f4(5), cx.aa());
            let w = paint.border_width;
            if shape > 8.5 {
                // A smooth corner's inner edge is the curve of its radius
                // less the border, not its outer curve moved in.
                let inner_half = half.map(|h| (h - w).max(0.0));
                let inner_radii = radii.map(|r| (r - 0.5 * w).max(0.0));
                let aa = paint.aa;
                shade(cx, out, clip, |p| {
                    let cov = rounded_cover(p, center, half, radii, shape, aa);
                    let inner = if w > 0.0 && cov > 0.0 {
                        rounded_cover(p, center, inner_half, inner_radii, shape, aa)
                    } else {
                        0.0
                    };
                    paint.covering(cov, inner)
                });
            } else {
                shade(cx, out, clip, |p| {
                    paint.at(shaped_sdf(p, center, half, radii, shape))
                });
            }
        }
        BuiltinShader::AnalyticEllipse => {
            let (pos, size) = (i.f2(0), i.f2(1));
            let radii = [size[0] * 0.5, size[1] * 0.5];
            let center = [pos[0] + radii[0], pos[1] + radii[1]];
            let paint = Paint::of(i.f4(2), i.f1(3), i.f4(4), cx.aa());
            shade(cx, out, clip, |p| paint.at(ellipse_sdf(p, center, radii)));
        }
        BuiltinShader::AnalyticCapsule => {
            let (pos, size) = (i.f2(0), i.f2(1));
            let half = [size[0] * 0.5, size[1] * 0.5];
            let center = [pos[0] + half[0], pos[1] + half[1]];
            let paint = Paint::of(i.f4(2), i.f1(3), i.f4(4), cx.aa());
            shade(cx, out, clip, |p| paint.at(capsule_sdf(p, center, half)));
        }
        BuiltinShader::AnalyticLine => {
            let (p0, p1, hw, cap) = (i.f2(0), i.f2(1), i.f1(2) * 0.5, i.u1(4));
            let paint = Paint::of(i.f4(3), i.f1(5), i.f4(6), cx.aa());
            let ext = if cap == 1 { hw } else { 0.0 };
            shade(cx, out, clip, |p| {
                paint.at(if cap == 2 {
                    segment_sdf(p, p0, p1, hw)
                } else {
                    capped_segment_sdf(p, p0, p1, hw, ext)
                })
            });
        }
        BuiltinShader::AnalyticShadow => analytic_shadow(cx, i, out, clip),
        BuiltinShader::Image => {
            let Some((tex, samp)) = texture_bindings(cx, 0) else {
                return;
            };
            let map = UvMap::of(i, 2, 3);
            let tint = i.f4(4);
            let tint = [
                tint[0] * tint[3],
                tint[1] * tint[3],
                tint[2] * tint[3],
                tint[3],
            ];
            let (mask_pos, mask_size, radius, shape) = (i.f2(5), i.f2(6), i.f4(7), i.f1(9));
            let [peak, shown] = i.f2(10);
            let recolor = i.f1(12) > 0.0;
            let masked = radius.iter().any(|&r| r > 0.0);
            let half = [mask_size[0] * 0.5, mask_size[1] * 0.5];
            let center = [mask_pos[0] + half[0], mask_pos[1] + half[1]];
            let ramp = cx.aa();
            let (pos, size) = (i.f2(0), i.f2(1));
            let turn = Turn::of(builtin, i);
            shade(cx, out, clip, |p| {
                // A turned draw is sampled in its upright frame, its own
                // rect deciding which pixels it covers.
                let p = match &turn {
                    None if !cx.covers(p, pos, size) => return [0.0; 4],
                    None => p,
                    Some(turn) => {
                        let p = turn.undo(p);
                        if !inside(p, pos, size) {
                            return [0.0; 4];
                        }
                        p
                    }
                };
                // The mask's AA ramp is the shader's `aa_factor`.
                let cov = if masked {
                    rounded_cover(p, center, half, radius, shape, ramp)
                } else {
                    1.0
                };
                if cov <= 0.0 {
                    return [0.0; 4];
                }
                let [u, v] = map.at(p);
                let mut t = sample(&tex, &samp, u, v);
                // An HDR texture's highlights roll off into what is shown.
                if peak > 0.0 {
                    let a = t[3].max(1e-6);
                    let straight = [t[0] / a, t[1] / a, t[2] / a];
                    let toned = viso_handle::hdr::tone_map(straight, peak, shown);
                    t = [toned[0] * a, toned[1] * a, toned[2] * a, t[3]];
                }
                // A recolored image keeps only its coverage: the tint is
                // its color.
                if recolor {
                    t = [t[3]; 4];
                }
                std::array::from_fn(|c| t[c] * tint[c] * cov)
            });
        }
        BuiltinShader::GlyphRun => {
            let Some((tex, samp)) = texture_bindings(cx, 0) else {
                return;
            };
            let map = UvMap::of(i, 2, 3);
            let color = i.f4(4);
            let ink = Ink::of(color);
            let (pos, size) = (i.f2(0), i.f2(1));
            let turn = Turn::of(builtin, i);
            // R8 coverage is replicated into every channel, so any is it.
            shade(cx, out, clip, |p| {
                let Some(p) = upright(cx, &turn, p, pos, size) else {
                    return [0.0; 4];
                };
                let [u, v] = map.at(p);
                let a = color[3] * ink.coverage(sample(&tex, &samp, u, v)[0]);
                [color[0] * a, color[1] * a, color[2] * a, a]
            });
        }
        BuiltinShader::Mtsdf => {
            let Some((tex, samp)) = texture_bindings(cx, 0) else {
                return;
            };
            let map = UvMap::of(i, 2, 3);
            let color = i.f4(4);
            let ink = Ink::of(color);
            // Screen-space width of the stored distance range: the quad's device
            // pixels per uv unit, over the atlas texels per uv unit.
            let span = i.f2(1)[0] * cx.pixels() / i.f2(3)[0].max(1e-6);
            let px_range = MTSDF_DISTANCE_RANGE * span / (tex.width as f32).max(1.0);
            let (pos, size) = (i.f2(0), i.f2(1));
            let turn = Turn::of(builtin, i);
            // The signed distance at `p`, in device pixels, inside positive.
            let field = |p: [f32; 2]| {
                let p = upright(cx, &turn, p, pos, size)?;
                let [u, v] = map.at(p);
                let s = sample(&tex, &samp, u, v);
                let md = s[0].min(s[1]).max(s[2].min(s[0].max(s[1])));
                let sd = if (md > 0.5) != (s[3] > 0.5) { s[3] } else { md };
                Some((sd - 0.5) * px_range)
            };
            // Font smoothing: grown by its radius, at most 0.3 device pixels,
            // and moved up as far, as the vertex stage moves it; each edge
            // reaches out by the radius through a square, as the fragment
            // reads its normal off the distance's screen derivatives.
            let grow = (i.f1(6) * cx.pixels()).min(0.3);
            let o = cx.at(0, 0);
            let by = |q: [f32; 2]| [q[0] - o[0], q[1] - o[1]];
            let (right, down) = (by(cx.at(1, 0)), by(cx.at(0, 1)));
            let off = |p: [f32; 2], d: [f32; 2], k: f32| [p[0] + d[0] * k, p[1] + d[1] * k];
            shade(cx, out, clip, |p| {
                let p = off(p, down, grow);
                let Some(d) = field(p) else {
                    return [0.0; 4];
                };
                let reach = if grow > 0.0 {
                    let gx = field(off(p, right, 1.0)).map_or(0.0, |e| e - d);
                    let gy = field(off(p, down, 1.0)).map_or(0.0, |e| e - d);
                    (gx.abs() + gy.abs()) / (gx * gx + gy * gy).max(1e-20).sqrt()
                } else {
                    1.0
                };
                let a = color[3] * ink.coverage((d + 0.5 + grow * reach).clamp(0.0, 1.0));
                [color[0] * a, color[1] * a, color[2] * a, a]
            });
        }
        BuiltinShader::GlyphCurves => {
            let Some((tex, _)) = texture_bindings(cx, 0) else {
                return;
            };
            let color = i.f4(4);
            let ink = Ink::of(color);
            let (pos, size) = (i.f2(0), i.f2(1));
            // The block's first row, and how far past the glyph's box the
            // quad reaches.
            let [row0, margin] = i.f2(2);
            let (row0, width) = (row0.round().max(0.0) as u32, tex.width.max(1));
            let span = 1.0 + 2.0 * margin;
            let ppu = [size[0] * cx.pixels() / span, size[1] * cx.pixels() / span];
            let fetch = |k: u32| {
                tex.get(k % width, row0 + k / width)
                    .map(|c| (c * 255.0 + 0.5) as u8)
            };
            let turn = Turn::of(builtin, i);
            shade(cx, out, clip, |p| {
                let Some(p) = upright(cx, &turn, p, pos, size) else {
                    return [0.0; 4];
                };
                let uv = [
                    (p[0] - pos[0]) / size[0] * span - margin,
                    (p[1] - pos[1]) / size[1] * span - margin,
                ];
                let cov = viso_gpu_abi::glyph_curves::coverage(fetch, uv, ppu);
                let a = color[3] * ink.coverage(cov);
                [color[0] * a, color[1] * a, color[2] * a, a]
            });
        }
        BuiltinShader::Blur => blur(cx, i, out, clip),
        BuiltinShader::ColorTransform => {
            let Some((tex, samp)) = texture_bindings(cx, 0) else {
                return;
            };
            let map = UvMap::of(i, 2, 3);
            let matrix = Matrix::of(i, 4, 8, 9);
            let (pos, size) = (i.f2(0), i.f2(1));
            shade(cx, out, clip, |p| {
                if !cx.covers(p, pos, size) {
                    return [0.0; 4];
                }
                let [u, v] = map.at(p);
                let dst = matrix.apply(sample(&tex, &samp, u, v));
                if dst[3] <= 0.0 {
                    return [0.0; 4];
                }
                [dst[0] * dst[3], dst[1] * dst[3], dst[2] * dst[3], dst[3]]
            });
        }
        BuiltinShader::OutputEncode => {
            let Some((tex, samp)) = texture_bindings(cx, 0) else {
                return;
            };
            let map = UvMap::of(i, 2, 3);
            let (pos, size, dither) = (i.f2(0), i.f2(1), i.f1(4));
            let (mode, gain) = (i.f1(5), i.f1(6));
            let encode = mode != 0.0;
            shade(cx, out, clip, |p| {
                if !cx.covers(p, pos, size) {
                    return [0.0; 4];
                }
                let [u, v] = map.at(p);
                let texel = sample(&tex, &samp, u, v);
                if !encode {
                    return [texel[0] * gain, texel[1] * gain, texel[2] * gain, texel[3]];
                }
                if mode > 1.5 {
                    // Extended sRGB: the transfer past `[0, 1]`, sign kept.
                    let e = |c: f32| {
                        let v = c * gain;
                        let m = v.abs();
                        let e = if m <= 0.003_130_8 {
                            m * 12.92
                        } else {
                            1.055 * m.powf(1.0 / 2.4) - 0.055
                        };
                        e.copysign(v)
                    };
                    return [e(texel[0]), e(texel[1]), e(texel[2]), texel[3]];
                }
                let d = dither * grain(p);
                let enc = |c: f32| (f32::from(crate::srgb::encode(c)) / 255.0 + d).clamp(0.0, 1.0);
                [enc(texel[0]), enc(texel[1]), enc(texel[2]), texel[3]]
            });
        }
        BuiltinShader::Material => material(cx, i, out, clip),
        BuiltinShader::AdvancedBlend => advanced_blend(cx, i, out, clip),
        BuiltinShader::Projected => projected(cx, i, out, clip),
        BuiltinShader::LayerFilter => layer_filter(cx, i, out, clip),
        BuiltinShader::Gradient => gradient(cx, i, out, clip),
        BuiltinShader::Path
        | BuiltinShader::Mesh
        | BuiltinShader::PaintMesh
        | BuiltinShader::LineMesh
        | BuiltinShader::Layer
        | BuiltinShader::Scene => {}
    }
}

/// A glyph's ink, as its coverage is adjusted for: its linear luminance.
#[derive(Clone, Copy)]
struct Ink(f32);

impl Ink {
    fn of(color: [f32; 4]) -> Ink {
        Ink((0.2126 * color[0] + 0.7152 * color[1] + 0.0722 * color[2]).clamp(0.0, 1.0))
    }

    /// Coverage `cov` adjusted so a glyph blended in linear light keeps the
    /// weight it has blended in encoded space: exactly so for a black ink on
    /// white and a white one on black.
    #[inline]
    fn coverage(self, cov: f32) -> f32 {
        let dec = |v: f32| crate::srgb::decode((v.clamp(0.0, 1.0) * 255.0 + 0.5) as u8);
        (1.0 - self.0) * (1.0 - dec(1.0 - cov)) + self.0 * dec(cov)
    }
}

/// Distance range an MTSDF glyph field encodes, in source texels: the
/// generator's `viso_text::mtsdf::DISTANCE_RANGE`, which this crate sits below
/// and restates (pinned by `MTSDF_MSL`, which bakes the same literal).
const MTSDF_DISTANCE_RANGE: f32 = 4.0;

/// Runs `f` at the center of every pixel of `clip` (mapped back through the
/// place) and
/// composites the rows.
#[inline]
fn shade(cx: &Cx<'_>, out: &mut dyn Rows, clip: PxRect, mut f: impl FnMut([f32; 2]) -> [f32; 4]) {
    let mut row = [[0.0f32; 4]; TILE as usize];
    let n = (clip[2] - clip[0]) as usize;
    for y in clip[1]..clip[3] {
        for (k, px) in row[..n].iter_mut().enumerate() {
            let x = clip[0] + k as u32;
            *px = f(cx.at(x, y));
            if let Some(round) = &cx.clip {
                let keep = round.cover([x as f32 + 0.5, y as f32 + 0.5]);
                *px = px.map(|c| c * keep);
            }
        }
        out.blend(y, clip[0], &row[..n]);
    }
}

/// A fill with an optional border composited over it, both straight colors.
struct Paint {
    fill: [f32; 4],
    border_width: f32,
    border: [f32; 4],
    aa: f32,
}

impl Paint {
    fn of(fill: [f32; 4], border_width: f32, border: [f32; 4], aa: f32) -> Paint {
        Paint {
            fill,
            border_width,
            border,
            aa,
        }
    }

    /// The premultiplied color at signed distance `d`: a band the border's
    /// width inside the edge takes the border over the fill, the rest the fill.
    /// The fill and its coverage come before the border's test, which lets a
    /// shading loop hoist the fill out of every pixel.
    #[inline]
    fn at(&self, d: f32) -> [f32; 4] {
        let f = self.fill;
        let cov = (0.5 - d * self.aa).clamp(0.0, 1.0);
        let fill = [f[0] * f[3], f[1] * f[3], f[2] * f[3], f[3]];
        if self.border_width <= 0.0 {
            return fill.map(|c| c * cov);
        }
        let inner = (0.5 - (d + self.border_width) * self.aa).clamp(0.0, 1.0);
        self.covering(cov, inner)
    }

    /// The premultiplied color where the box covers `cov` of the sample and
    /// what lies inside its border `inner`; with no border, the fill alone.
    #[inline]
    fn covering(&self, cov: f32, inner: f32) -> [f32; 4] {
        let f = self.fill;
        let fill = [f[0] * f[3], f[1] * f[3], f[2] * f[3], f[3]];
        if self.border_width <= 0.0 {
            return fill.map(|c| c * cov);
        }
        let band = cov - inner;
        let b = self.border;
        let inv = 1.0 - b[3];
        let border = [b[0] * b[3], b[1] * b[3], b[2] * b[3], b[3]];
        std::array::from_fn(|i| fill[i] * inner + (border[i] + fill[i] * inv) * band)
    }
}

/// An image's turn about its rect's centre: `(cos, sin)`, clockwise on
/// screen for a positive sine.
struct Turn {
    center: [f32; 2],
    cos: f32,
    sin: f32,
}

/// Where pixel `p` of a draw at `pos`, `size`, turned by `turn`, sits in its
/// upright frame; `None` outside the draw.
#[inline]
fn upright(
    cx: &Cx<'_>,
    turn: &Option<Turn>,
    p: [f32; 2],
    pos: [f32; 2],
    size: [f32; 2],
) -> Option<[f32; 2]> {
    match turn {
        None => cx.covers(p, pos, size).then_some(p),
        Some(turn) => {
            let p = turn.undo(p);
            inside(p, pos, size).then_some(p)
        }
    }
}

impl Turn {
    /// The turn of instance `i` of `builtin`, `None` when it is upright or
    /// the built-in does not turn.
    fn of(builtin: BuiltinShader, i: &Inst<'_>) -> Option<Turn> {
        let field = match builtin {
            BuiltinShader::Image => 8,
            BuiltinShader::GlyphRun | BuiltinShader::Mtsdf | BuiltinShader::GlyphCurves => 5,
            _ => return None,
        };
        let [cos, sin] = i.f2(field);
        if cos == 1.0 && sin == 0.0 {
            return None;
        }
        let (pos, size) = (i.f2(0), i.f2(1));
        Some(Turn {
            center: [pos[0] + size[0] * 0.5, pos[1] + size[1] * 0.5],
            cos,
            sin,
        })
    }

    /// Where the turned point `p` sits in the upright rect.
    #[inline]
    fn undo(&self, p: [f32; 2]) -> [f32; 2] {
        let d = [p[0] - self.center[0], p[1] - self.center[1]];
        [
            self.center[0] + d[0] * self.cos + d[1] * self.sin,
            self.center[1] - d[0] * self.sin + d[1] * self.cos,
        ]
    }

    /// The box `[x0, y0, x1, y1]` the upright rect `[pos, pos + size)` covers
    /// turned.
    fn bounds(&self, pos: [f32; 2], size: [f32; 2]) -> [f32; 4] {
        let reach = [
            self.cos.abs() * size[0] * 0.5 + self.sin.abs() * size[1] * 0.5,
            self.sin.abs() * size[0] * 0.5 + self.cos.abs() * size[1] * 0.5,
        ];
        let c = [pos[0] + size[0] * 0.5, pos[1] + size[1] * 0.5];
        [
            c[0] - reach[0],
            c[1] - reach[1],
            c[0] + reach[0],
            c[1] + reach[1],
        ]
    }

    /// The box `[x0, y0, x1, y1]` the turned box `[min, max]` covers in the
    /// upright frame.
    fn undone_bounds(&self, min: [f32; 2], max: [f32; 2]) -> [f32; 4] {
        [min, [max[0], min[1]], [min[0], max[1]], max]
            .map(|p| self.undo(p))
            .iter()
            .fold(
                [
                    f32::INFINITY,
                    f32::INFINITY,
                    f32::NEG_INFINITY,
                    f32::NEG_INFINITY,
                ],
                |r, p| {
                    [
                        r[0].min(p[0]),
                        r[1].min(p[1]),
                        r[2].max(p[0]),
                        r[3].max(p[1]),
                    ]
                },
            )
    }
}

/// Whether `p` lies in `[pos, pos + size)`.
#[inline]
fn inside(p: [f32; 2], pos: [f32; 2], size: [f32; 2]) -> bool {
    p[0] >= pos[0] && p[1] >= pos[1] && p[0] < pos[0] + size[0] && p[1] < pos[1] + size[1]
}

/// A destination rect mapped onto a uv sub-rect.
struct UvMap {
    pos: [f32; 2],
    size: [f32; 2],
    uv_pos: [f32; 2],
    uv_size: [f32; 2],
}

impl UvMap {
    fn of(i: &Inst<'_>, uv_pos: usize, uv_size: usize) -> UvMap {
        UvMap {
            pos: i.f2(0),
            size: i.f2(1),
            uv_pos: i.f2(uv_pos),
            uv_size: i.f2(uv_size),
        }
    }

    #[inline]
    fn at(&self, p: [f32; 2]) -> [f32; 2] {
        let fx = (p[0] - self.pos[0]) / self.size[0];
        let fy = (p[1] - self.pos[1]) / self.size[1];
        [
            self.uv_pos[0] + fx * self.uv_size[0],
            self.uv_pos[1] + fy * self.uv_size[1],
        ]
    }
}

/// A color matrix over straight RGBA, its constant column and an RGB gamma.
struct Matrix {
    rows: [[f32; 4]; 4],
    offset: [f32; 4],
    gamma: f32,
}

impl Matrix {
    fn of(i: &Inst<'_>, rows: usize, offset: usize, gamma: usize) -> Matrix {
        Matrix {
            rows: std::array::from_fn(|r| i.f4(rows + r)),
            offset: i.f4(offset),
            gamma: i.f1(gamma),
        }
    }

    /// `texel` (premultiplied) unpremultiplied, transformed, clamped and
    /// gamma-corrected, as straight RGBA. A transparent texel carries no color
    /// and enters as zero.
    #[inline]
    fn apply(&self, texel: [f32; 4]) -> [f32; 4] {
        let a = texel[3];
        let straight = if a > 0.0 {
            [texel[0] / a, texel[1] / a, texel[2] / a, a]
        } else {
            [0.0; 4]
        };
        let mut dst: [f32; 4] = std::array::from_fn(|c| {
            let row = self.rows[c];
            (row[0] * straight[0]
                + row[1] * straight[1]
                + row[2] * straight[2]
                + row[3] * straight[3]
                + self.offset[c])
                .clamp(0.0, 1.0)
        });
        if self.gamma != 1.0 {
            for channel in dst.iter_mut().take(3) {
                *channel = channel.powf(self.gamma);
            }
        }
        dst
    }
}

/// A soft drop shadow: the shape's SDF through a Gaussian integral, sampled
/// in shape-centered space shifted by `-offset`.
fn analytic_shadow(cx: &Cx<'_>, i: &Inst<'_>, out: &mut dyn Rows, clip: PxRect) {
    let (pos, size, fill, radii) = (i.f2(0), i.f2(1), i.f4(2), i.f4(3));
    let (offset, sigma, spread, shape, inner) = (i.f2(4), i.f1(5), i.f1(6), i.u1(7), i.u1(8));
    let half = [size[0] * 0.5, size[1] * 0.5];
    let center = [pos[0] + half[0], pos[1] + half[1]];
    let grown = [(half[0] + spread).max(0.0), (half[1] + spread).max(0.0)];
    let hole = [(half[0] - spread).max(0.0), (half[1] - spread).max(0.0)];
    let hole_radii = radii.map(|r| (r - spread).max(0.0));
    let aa = cx.aa();
    shade(cx, out, clip, |at| {
        let p = [at[0] - center[0] - offset[0], at[1] - center[1] - offset[1]];
        // `1.4142135` (not `SQRT_2`) is byte-exact with the emitted literal.
        #[allow(clippy::approx_constant)]
        let cov = if inner != 0 {
            // Inside the box, outside its blurred hole.
            let dh = shadow_sdf(shape, p, hole, hole_radii);
            let outside = if sigma > 0.01 {
                0.5 * (1.0 + erf_approx(dh / (1.4142135 * sigma)))
            } else {
                1.0 - (0.5 - dh * aa).clamp(0.0, 1.0)
            };
            let db = shadow_sdf(shape, [at[0] - center[0], at[1] - center[1]], half, radii);
            outside * (0.5 - db * aa).clamp(0.0, 1.0)
        } else {
            let d = shadow_sdf(shape, p, grown, radii);
            if sigma > 0.01 {
                0.5 * (1.0 - erf_approx(d / (1.4142135 * sigma)))
            } else {
                (0.5 - d * aa).clamp(0.0, 1.0)
            }
        }
        .clamp(0.0, 1.0);
        let fa = fill[3] * cov;
        [fill[0] * fa, fill[1] * fa, fill[2] * fa, fa]
    });
}

/// The tap window of a sub-rect, inset half a texel so the outer texel is
/// held rather than blended with the pooled target's padding beyond it.
fn inset_window(uv_pos: [f32; 2], uv_size: [f32; 2], tex: &View<'_>) -> ([f32; 2], [f32; 2]) {
    let half = [0.5 / tex.width as f32, 0.5 / tex.height as f32];
    let lo = [uv_pos[0] + half[0], uv_pos[1] + half[1]];
    let hi = [
        (uv_pos[0] + uv_size[0] - half[0]).max(lo[0]),
        (uv_pos[1] + uv_size[1] - half[1]).max(lo[1]),
    ];
    (lo, hi)
}

/// The most taps a side a blur pass weighs from a table made once a draw;
/// a wider one weighs each tap as it goes.
const BLUR_TABLE_RADIUS: usize = 64;

/// The texels a line of a tile reads in an aligned blur pass: the tile's
/// side and the taps beyond either end.
const BLUR_LINE: usize = TILE as usize + 2 * BLUR_TABLE_RADIUS;

/// The outputs of a line an aligned blur pass weighs side by side.
const BLUR_RUN: usize = 16;

/// One separable Gaussian pass: `2r + 1` taps along `dir`, each weighted by
/// `exp(-i² / 2σ²)`, normalized, the weights made once a draw. A pass whose
/// pixels land on its source's texel centers one for one, a texel a tap, as
/// the renderer's full-resolution passes do, takes [`blur_aligned`]; any
/// other samples each tap bilinearly.
fn blur(cx: &Cx<'_>, i: &Inst<'_>, out: &mut dyn Rows, clip: PxRect) {
    let Some((tex, samp)) = texture_bindings(cx, 0) else {
        return;
    };
    let map = UvMap::of(i, 2, 3);
    let (dir, sigma, radius) = (i.f2(4), i.f1(5), i.f1(6));
    let r = if sigma > 0.0 {
        radius.max(0.0).round() as i32
    } else {
        0
    };
    let two_sigma_sq = 2.0 * sigma * sigma;
    let weight = |k: i32| {
        let fk = k as f32;
        if two_sigma_sq > 0.0 {
            (-(fk * fk) / two_sigma_sq).exp()
        } else {
            1.0
        }
    };
    let (lo, hi) = inset_window(map.uv_pos, map.uv_size, &tex);
    if r as usize <= BLUR_TABLE_RADIUS {
        let mut table = [0.0f32; 2 * BLUR_TABLE_RADIUS + 1];
        let taps = &mut table[..(2 * r + 1) as usize];
        for (k, w) in (-r..=r).zip(taps.iter_mut()) {
            *w = weight(k);
        }
        let taps = &table[..(2 * r + 1) as usize];
        if blur_aligned(cx, &tex, &map, dir, taps, (lo, hi), out, clip) {
            return;
        }
        blur_sampled(
            cx,
            &tex,
            &samp,
            &map,
            dir,
            r,
            |k| taps[(k + r) as usize],
            (lo, hi),
            out,
            clip,
        );
    } else {
        blur_sampled(cx, &tex, &samp, &map, dir, r, weight, (lo, hi), out, clip);
    }
}

/// A blur pass tap by tap: each tap a bilinear sample at its offset along
/// `dir`, held inside the window `lo..=hi`.
#[allow(clippy::too_many_arguments)]
fn blur_sampled(
    cx: &Cx<'_>,
    tex: &View<'_>,
    samp: &SamplerDesc,
    map: &UvMap,
    dir: [f32; 2],
    r: i32,
    weight: impl Fn(i32) -> f32,
    (lo, hi): ([f32; 2], [f32; 2]),
    out: &mut dyn Rows,
    clip: PxRect,
) {
    shade(cx, out, clip, |p| {
        let [u, v] = map.at(p);
        let mut acc = [0.0f32; 4];
        let mut wsum = 0.0f32;
        for k in -r..=r {
            let fk = k as f32;
            let w = weight(k);
            let su = (u + fk * dir[0]).clamp(lo[0], hi[0]);
            let sv = (v + fk * dir[1]).clamp(lo[1], hi[1]);
            let t = sample(tex, samp, su, sv);
            for c in 0..4 {
                acc[c] += w * t[c];
            }
            wsum += w;
        }
        if wsum <= 0.0 {
            return [0.0; 4];
        }
        acc.map(|c| c / wsum)
    });
}

/// A blur pass over a source it maps onto texel for texel: the tile's pixel
/// centers land on texel centers, each a texel on from the last, and a tap
/// steps one texel along an axis, with the window `lo..=hi` on whole
/// texels. A bilinear sample there reads one texel, so each line of the tile
/// along the pass's axis reads its texels once, the window's edge held past
/// it, and weighs them from that line. `false`, drawing nothing, for a pass
/// not so placed.
#[allow(clippy::too_many_arguments)]
fn blur_aligned(
    cx: &Cx<'_>,
    tex: &View<'_>,
    map: &UvMap,
    dir: [f32; 2],
    taps: &[f32],
    (lo, hi): ([f32; 2], [f32; 2]),
    out: &mut dyn Rows,
    clip: PxRect,
) -> bool {
    const NEAR: f32 = 1e-3;
    let near = |a: f32, b: f32| (a - b).abs() < NEAR;
    let size = [tex.width as f32, tex.height as f32];
    let texel = |x: u32, y: u32| {
        let uv = map.at(cx.at(x, y));
        [uv[0] * size[0] - 0.5, uv[1] * size[1] - 0.5]
    };
    let t0 = texel(clip[0], clip[1]);
    let (tx, ty) = (texel(clip[0] + 1, clip[1]), texel(clip[0], clip[1] + 1));
    let one_to_one = near(tx[0] - t0[0], 1.0)
        && near(tx[1], t0[1])
        && near(ty[0], t0[0])
        && near(ty[1] - t0[1], 1.0);
    let whole = |v: f32| near(v, v.round()).then_some(v.round() as i32);
    let step = [dir[0] * size[0], dir[1] * size[1]];
    let r = (taps.len() / 2) as i32;
    let axis = if r == 0 || (near(step[0].abs(), 1.0) && near(step[1], 0.0)) {
        0
    } else if near(step[0], 0.0) && near(step[1].abs(), 1.0) {
        1
    } else {
        return false;
    };
    let (Some(bx), Some(by)) = (whole(t0[0]), whole(t0[1])) else {
        return false;
    };
    let window = |a: usize| Some((whole(lo[a] * size[a] - 0.5)?, whole(hi[a] * size[a] - 0.5)?));
    let (Some(wx), Some(wy)) = (window(0), window(1)) else {
        return false;
    };
    let in_texture = |(l, h): (i32, i32), n: u32| 0 <= l && l <= h && h < n as i32;
    if !one_to_one || !in_texture(wx, tex.width) || !in_texture(wy, tex.height) {
        return false;
    }
    let wsum: f32 = taps.iter().sum();
    if wsum <= 0.0 {
        return true;
    }
    let (w, h) = ((clip[2] - clip[0]) as usize, (clip[3] - clip[1]) as usize);
    // The tile's pass, row by row: one line a row when the pass runs along x,
    // one a column when it runs along y.
    let mut tile = [[0.0f32; 4]; (TILE * TILE) as usize];
    // The line's texels a channel a plane, room past its end for the last
    // run's taps.
    let mut planes = [[0.0f32; BLUR_LINE + BLUR_RUN]; 4];
    let ((along, across), (start, cross), (span, held)) = match axis {
        0 => ((w, h), (bx, by), (wx, wy)),
        _ => ((h, w), (by, bx), (wy, wx)),
    };
    for j in 0..across {
        let c = (cross + j as i32).clamp(held.0, held.1) as u32;
        for n in 0..along + 2 * r as usize {
            let a = (start + n as i32 - r).clamp(span.0, span.1) as u32;
            let t = match axis {
                0 => tex.get(a, c),
                _ => tex.get(c, a),
            };
            for (plane, t) in planes.iter_mut().zip(t) {
                plane[n] = t;
            }
        }
        // A run of outputs at once, a sum a channel each, every sum taking
        // its taps in the order a lone output would.
        for i in (0..along).step_by(BLUR_RUN) {
            let mut acc = [[0.0f32; BLUR_RUN]; 4];
            for (k, &wk) in taps.iter().enumerate() {
                for (sums, plane) in acc.iter_mut().zip(&planes) {
                    let run: &[f32; BLUR_RUN] = plane[i + k..i + k + BLUR_RUN].try_into().unwrap();
                    for (s, t) in sums.iter_mut().zip(run) {
                        *s = wk.mul_add(*t, *s);
                    }
                }
            }
            for (q, o) in (i..along.min(i + BLUR_RUN)).enumerate() {
                let at = match axis {
                    0 => j * w + o,
                    _ => o * w + j,
                };
                tile[at] = [acc[0][q], acc[1][q], acc[2][q], acc[3][q]].map(|v| v / wsum);
            }
        }
    }
    for (y, row) in (clip[1]..clip[3]).zip(tile.chunks_exact_mut(w)) {
        if let Some(round) = &cx.clip {
            for (x, px) in (clip[0]..clip[2]).zip(row.iter_mut()) {
                let keep = round.cover([x as f32 + 0.5, y as f32 + 0.5]);
                *px = px.map(|c| c * keep);
            }
        }
        out.blend(y, clip[0], row);
    }
    true
}

/// A filter over a layer's content (texture 0) through its table (texture
/// 1), as the LayerFilter shader runs it: a per-channel lookup, one axis of
/// an erosion or dilation over the taps inside what the content drew, the
/// Filter Effects turbulence masked by the content's alpha, or the content
/// read where turbulence moves each pixel.
fn layer_filter(cx: &Cx<'_>, i: &Inst<'_>, out: &mut dyn Rows, clip: PxRect) {
    let (Some((tex, samp)), Some((table, _))) = (texture_bindings(cx, 0), texture_bindings(cx, 1))
    else {
        return;
    };
    let map = UvMap::of(i, 2, 3);
    let (pos, size) = (i.f2(0), i.f2(1));
    let (kind, octaves, flags) = (i.u1(4), i.u1(5), i.u1(6));
    match kind {
        0 => {
            let encoded = flags & 8 != 0;
            let curve = |c: f32, k: usize| {
                let u = c.clamp(0.0, 1.0) * (255.0 / 256.0) + 0.5 / 256.0;
                sample(&table, &samp, u, 0.5)[k]
            };
            shade(cx, out, clip, |p| {
                let [u, v] = map.at(p);
                let t = sample(&tex, &samp, u, v);
                let mut c = if t[3] > 0.0 {
                    [t[0] / t[3], t[1] / t[3], t[2] / t[3], t[3]]
                } else {
                    [0.0; 4]
                };
                if encoded {
                    for v in &mut c[..3] {
                        *v = filter_encode(*v);
                    }
                }
                let mut o: [f32; 4] = std::array::from_fn(|k| curve(c[k], k));
                if encoded {
                    for v in &mut o[..3] {
                        *v = filter_decode(*v);
                    }
                }
                [o[0] * o[3], o[1] * o[3], o[2] * o[3], o[3]]
            });
        }
        1 | 2 => {
            let dilate = kind == 2;
            let taps = i.f3(12);
            let count = taps[2] as i32;
            let (lo, hi) = (
                map.uv_pos,
                [
                    map.uv_pos[0] + map.uv_size[0],
                    map.uv_pos[1] + map.uv_size[1],
                ],
            );
            let inside = |u: f32, v: f32| u >= lo[0] && v >= lo[1] && u <= hi[0] && v <= hi[1];
            shade(cx, out, clip, |p| {
                let [u, v] = map.at(p);
                let mut acc = sample(&tex, &samp, u, v);
                for k in 1..=count {
                    let d = [k as f32 * taps[0], k as f32 * taps[1]];
                    for (su, sv) in [(u + d[0], v + d[1]), (u - d[0], v - d[1])] {
                        if inside(su, sv) {
                            let s = sample(&tex, &samp, su, sv);
                            acc = std::array::from_fn(|c| {
                                if dilate {
                                    acc[c].max(s[c])
                                } else {
                                    acc[c].min(s[c])
                                }
                            });
                        }
                    }
                }
                acc
            });
        }
        _ => {
            let (nx, ny) = (i.f3(7), i.f3(8));
            let noise = Noise {
                table: &table,
                frequency: i.f2(9),
                stitch: (flags & 2 != 0).then(|| i.f4(10)),
                octaves,
                fractal: flags & 1 != 0,
            };
            let noise_srgb = flags & 4 != 0;
            let displace = i.f4(11);
            let map_srgb = flags & 8 != 0;
            let channels = [(flags >> 8) & 3, (flags >> 10) & 3];
            shade(cx, out, clip, |p| {
                let at = [
                    nx[0] * p[0] + nx[1] * p[1] + nx[2],
                    ny[0] * p[0] + ny[1] * p[1] + ny[2],
                ];
                let c = noise.at(at);
                if kind == 3 {
                    let [u, v] = map.at(p);
                    let cover = sample(&tex, &samp, u, v)[3];
                    let rgb = if noise_srgb { c.map(filter_decode) } else { c };
                    return [
                        rgb[0] * c[3] * cover,
                        rgb[1] * c[3] * cover,
                        rgb[2] * c[3] * cover,
                        c[3] * cover,
                    ];
                }
                let mut m = if c[3] > 0.0 { c } else { [0.0; 4] };
                if noise_srgb && !map_srgb {
                    for v in &mut m[..3] {
                        *v = filter_decode(*v);
                    }
                }
                if map_srgb && !noise_srgb {
                    for v in &mut m[..3] {
                        *v = filter_encode(*v);
                    }
                }
                let dx = m[channels[0] as usize] - 0.5;
                let dy = m[channels[1] as usize] - 0.5;
                let texel = [p[0] - pos[0], p[1] - pos[1]];
                let moved = [
                    (texel[0] + displace[0] * dx + displace[2] * dy).floor(),
                    (texel[1] + displace[1] * dx + displace[3] * dy).floor(),
                ];
                if moved[0] < 0.0 || moved[1] < 0.0 || moved[0] >= size[0] || moved[1] >= size[1] {
                    return [0.0; 4];
                }
                let uv = [
                    map.uv_pos[0] + (moved[0] + 0.5) * map.uv_size[0] / size[0].max(1.0),
                    map.uv_pos[1] + (moved[1] + 0.5) * map.uv_size[1] / size[1].max(1.0),
                ];
                sample(&tex, &samp, uv[0], uv[1])
            });
        }
    }
}

fn filter_encode(c: f32) -> f32 {
    if c <= 0.003_130_8 {
        c * 12.92
    } else {
        1.055 * c.powf(1.0 / 2.4) - 0.055
    }
}

fn filter_decode(c: f32) -> f32 {
    if c <= 0.040_45 {
        c / 12.92
    } else {
        ((c + 0.055) / 1.055).powf(2.4)
    }
}

/// The Filter Effects turbulence over a lattice table: rows 0 to 3 the
/// gradients of channels 0 to 3, two bytes a component, row 4 the lattice
/// selector.
struct Noise<'a> {
    table: &'a View<'a>,
    frequency: [f32; 2],
    /// Width, height and wrap of the stitched tile at the first octave.
    stitch: Option<[f32; 4]>,
    octaves: u32,
    fractal: bool,
}

impl Noise<'_> {
    /// The four channels at `p`, in `[0, 1]`.
    fn at(&self, p: [f32; 2]) -> [f32; 4] {
        let wrap = |k: f32| k - 256.0 * (k / 256.0).floor();
        let cell = |k: f32, row: u32| self.table.get(k as u32, row);
        let pick = |k: f32| (cell(k, 4)[0] * 255.0 + 0.5).floor();
        let grad = |t: [f32; 4]| {
            let b = t.map(|c| (c * 255.0 + 0.5).floor());
            [
                (b[0] * 256.0 + b[1]) * (2.0 / 65535.0) - 1.0,
                (b[2] * 256.0 + b[3]) * (2.0 / 65535.0) - 1.0,
            ]
        };
        let mut v = [p[0] * self.frequency[0], p[1] * self.frequency[1]];
        let mut st = self.stitch;
        let mut sum = [0.0f32; 4];
        let mut ratio = 1.0f32;
        for _ in 0..self.octaves {
            let (tx, ty) = (v[0] + 4096.0, v[1] + 4096.0);
            let (mut bx0, mut by0) = (tx.floor(), ty.floor());
            let (rx0, ry0) = (tx - bx0, ty - by0);
            let (mut bx1, mut by1) = (bx0 + 1.0, by0 + 1.0);
            if let Some(s) = st {
                if bx0 >= s[2] {
                    bx0 -= s[0];
                }
                if bx1 >= s[2] {
                    bx1 -= s[0];
                }
                if by0 >= s[3] {
                    by0 -= s[1];
                }
                if by1 >= s[3] {
                    by1 -= s[1];
                }
            }
            let (bx0, bx1, by0, by1) = (wrap(bx0), wrap(bx1), wrap(by0), wrap(by1));
            let (i, j) = (pick(bx0), pick(bx1));
            let b00 = pick(wrap(i + by0));
            let b10 = pick(wrap(j + by0));
            let b01 = pick(wrap(i + by1));
            let b11 = pick(wrap(j + by1));
            let (rx1, ry1) = (rx0 - 1.0, ry0 - 1.0);
            let sx = rx0 * rx0 * (3.0 - 2.0 * rx0);
            let sy = ry0 * ry0 * (3.0 - 2.0 * ry0);
            let dot = |b: f32, rx: f32, ry: f32| -> [f32; 4] {
                std::array::from_fn(|c| {
                    let g = grad(cell(b, c as u32));
                    g[0] * rx + g[1] * ry
                })
            };
            let (u00, u10) = (dot(b00, rx0, ry0), dot(b10, rx1, ry0));
            let (u01, u11) = (dot(b01, rx0, ry1), dot(b11, rx1, ry1));
            for c in 0..4 {
                let a = u00[c] + sx * (u10[c] - u00[c]);
                let b = u01[c] + sx * (u11[c] - u01[c]);
                let n = a + sy * (b - a);
                sum[c] += if self.fractal { n } else { n.abs() } / ratio;
            }
            v = [v[0] * 2.0, v[1] * 2.0];
            ratio *= 2.0;
            if let Some(s) = &mut st {
                *s = [
                    s[0] * 2.0,
                    s[1] * 2.0,
                    2.0 * s[2] - 4096.0,
                    2.0 * s[3] - 4096.0,
                ];
            }
        }
        sum.map(|v| {
            let v = if self.fractal { (v + 1.0) * 0.5 } else { v };
            v.clamp(0.0, 1.0)
        })
    }
}

/// A frosted material: the blurred backdrop tinted on straight RGBA, grain
/// from an integer hash of the pixel, then the surface's rounded-rect mask.
/// Where the adaptive tint reads the backdrop's light: the middle and the
/// middles of the four quarters, as fractions of the surface.
const ADAPT_TAPS: [[f32; 2]; 5] = [
    [0.5, 0.5],
    [0.25, 0.25],
    [0.75, 0.25],
    [0.25, 0.75],
    [0.75, 0.75],
];

/// `c` lifted by `k` as the eye sees it, as the shader's `lift`: added at a
/// gamma of two, so a faint lift stays faint over dark.
fn lift(c: f32, k: f32) -> f32 {
    let g = c.max(0.0).sqrt() + k;
    (g * g).min(1.0)
}

/// The shader's `smoothstep`: a cubic from 0 at `e0` to 1 at `e1`.
fn smoothstep(e0: f32, e1: f32, x: f32) -> f32 {
    let t = ((x - e0) / (e1 - e0)).clamp(0.0, 1.0);
    t * t * (3.0 - 2.0 * t)
}

fn material(cx: &Cx<'_>, i: &Inst<'_>, out: &mut dyn Rows, clip: PxRect) {
    let Some((tex, samp)) = texture_bindings(cx, 0) else {
        return;
    };
    let (rect, uv) = (i.f4(0), i.f4(1));
    let rows = [i.f4(2), i.f4(3), i.f4(4)];
    let (radius, lens, glint, tone) = (i.f4(5), i.f4(6), i.f4(7), i.f4(8));
    let (adapt, glow) = (i.f4(9), i.f4(10));
    let (s01, s23, outline) = (i.u4(11), i.u4(12), i.f2(13));
    let (luminosity, noise, opacity, gamma) = ([tone[0], tone[1]], tone[2], tone[3], lens[3]);
    if rect[2] <= 0.0 || rect[3] <= 0.0 {
        return;
    }
    // Everything from the glass's center, as the shader has it.
    let half = [rect[2] * 0.5, rect[3] * 0.5];
    let center = [rect[0] + half[0], rect[1] + half[1]];
    let per = [uv[2] / rect[2].max(1.0), uv[3] / rect[3].max(1.0)];
    let uv_center = [uv[0] + uv[2] * 0.5, uv[1] + uv[3] * 0.5];
    let uv_lo = [
        uv_center[0] - half[0] * per[0],
        uv_center[1] - half[1] * per[1],
    ];
    let uv_span = [2.0 * half[0] * per[0], 2.0 * half[1] * per[1]];
    let (lo, hi) = inset_window(uv_lo, uv_span, &tex);
    let shapes = [
        [s01[0], s01[1]],
        [s01[2], s01[3]],
        [s23[0], s23[1]],
        [s23[2], s23[3]],
    ]
    .map(|s| (s, melted(s, half)));
    let glow = [glow[0] - center[0], glow[1] - center[1], glow[2], glow[3]];
    let ramp = cx.aa();
    shade(cx, out, clip, |at| {
        let p = [at[0] - center[0], at[1] - center[1]];
        // The glass's distance and way out: its melted shapes' smooth union,
        // or its box. The AA ramp is the shader's `aa_factor`.
        let field = glass_field(p, half, radius, outline[0], &shapes, outline[1]);
        let d = field[0];
        let cov = (0.5 - d * ramp).clamp(0.0, 1.0);
        if cov <= 0.0 {
            return [0.0; 4];
        }
        let [u, v] = [uv_center[0] + p[0] * per[0], uv_center[1] + p[1] * per[1]];
        // Liquid glass: a quarter-circle bevel at the rim shifts the
        // backdrop inward along the outward normal, most at the edge.
        let inward = (-d).max(0.0);
        let len = (field[1] * field[1] + field[2] * field[2]).sqrt();
        let n = if len > 0.0 {
            [field[1] / len, field[2] / len]
        } else {
            [0.0; 2]
        };
        let mut shift = 0.0;
        if lens[0] > 0.0 && lens[1] > 0.0 {
            let x = 1.0 - (inward / lens[1]).clamp(0.0, 1.0);
            shift = lens[0] * (1.0 - (1.0 - x * x).max(0.0).sqrt());
        }
        // A press's ripple: a ring of the backdrop pushed out from where it
        // landed, the glass dented inside it.
        let mut ring = 0.0;
        let mut push = [0.0f32; 2];
        if glow[3] > 0.0 {
            let dv = [p[0] - glow[0], p[1] - glow[1]];
            let dl = (dv[0] * dv[0] + dv[1] * dv[1]).sqrt();
            let r = 0.7 * glow[2];
            let x = (dl - r) / (0.3 * r).max(6.0);
            ring = (-x * x).exp() * glow[3];
            let dir = match dl > 0.001 {
                true => [dv[0] / dl, dv[1] / dl],
                false => [0.0; 2],
            };
            let dent = 0.17 * glow[3] * (1.0 - dl / r.max(1.0)).clamp(0.0, 1.0);
            let k = ring * (16.0 + lens[0]);
            push = [dir[0] * k - dv[0] * dent, dir[1] * k - dv[1] * dent];
        }
        let bend = [n[0] * shift - push[0], n[1] * shift - push[1]];
        let tap = |k: f32| {
            sample(
                &tex,
                &samp,
                (u - bend[0] * k * per[0]).clamp(lo[0], hi[0]),
                (v - bend[1] * k * per[1]).clamp(lo[1], hi[1]),
            )
        };
        let mut texel = tap(1.0);
        if lens[2] > 0.0 && (shift > 0.0 || ring > 0.0) {
            texel[0] = tap(1.0 + lens[2])[0];
            texel[2] = tap(1.0 - lens[2])[2];
        }
        // The color rows over the straight color; alpha passes through.
        let a = texel[3];
        let src = match a > 0.0 {
            true => [texel[0] / a, texel[1] / a, texel[2] / a],
            false => [0.0; 3],
        };
        let mut dst = [0.0f32; 4];
        for (c, row) in rows.iter().enumerate() {
            dst[c] = (row[0] * src[0] + row[1] * src[1] + row[2] * src[2] + row[3]).clamp(0.0, 1.0);
        }
        dst[3] = a.clamp(0.0, 1.0);
        if gamma != 1.0 {
            for c in dst.iter_mut().take(3) {
                *c = c.powf(gamma);
            }
        }
        let luma = |c: &[f32; 4]| c[0] * 0.2126 + c[1] * 0.7152 + c[2] * 0.0722;
        // The adaptive tint's tone, from the backdrop's mean light.
        if adapt[3] > 0.0 {
            let m = ADAPT_TAPS.iter().fold(0.0, |m, at| {
                let t = sample(
                    &tex,
                    &samp,
                    (uv_lo[0] + uv_span[0] * at[0]).clamp(lo[0], hi[0]),
                    (uv_lo[1] + uv_span[1] * at[1]).clamp(lo[1], hi[1]),
                );
                let c = match t[3] > 0.0 {
                    true => [t[0] / t[3], t[1] / t[3], t[2] / t[3], 1.0],
                    false => [0.0; 4],
                };
                m + luma(&c) * 0.2
            });
            let s = ((m - 0.1) / 0.25).clamp(0.0, 1.0);
            let tone = 0.12 + (0.92 - 0.12) * (s * s * (3.0 - 2.0 * s));
            let tl = adapt[0] * 0.2126 + adapt[1] * 0.7152 + adapt[2] * 0.0722;
            for (c, channel) in dst.iter_mut().take(3).enumerate() {
                let toned = match tl > 0.001 {
                    true => (adapt[c] * (tone / tl)).clamp(0.0, 1.0),
                    false => tone,
                };
                *channel += (toned - *channel) * adapt[3];
            }
        }
        if luminosity[0] > 0.0 {
            let l = luma(&dst);
            for channel in dst.iter_mut().take(3) {
                let lit = (*channel + (luminosity[1] - l)).clamp(0.0, 1.0);
                *channel += (lit - *channel) * luminosity[0];
            }
        }
        // The bevel's shade: a faint band just inside the rim of a lens, away
        // from the light, left out on light glass.
        if lens[0] > 0.0 && lens[1] > 0.0 {
            let b = lens[1];
            let band =
                smoothstep(0.0, 0.5 * b, inward) * (1.0 - smoothstep(0.5 * b, 1.3 * b, inward));
            let lit = (n[0] * glint[0] + n[1] * glint[1]).clamp(0.0, 1.0);
            let shade = 0.055 * (1.0 - smoothstep(0.22, 0.76, luma(&dst))) * band * (1.0 - lit);
            for channel in dst.iter_mut().take(3) {
                *channel *= 1.0 - shade;
            }
        }
        // A faint sheen across the face from the light's side.
        if glint[2] > 0.0 {
            let along = p[0] / half[0].max(1.0) * glint[0] + p[1] / half[1].max(1.0) * glint[1];
            let s = (0.5 + 0.5 * along).clamp(0.0, 1.0);
            for channel in dst.iter_mut().take(3) {
                *channel = lift(*channel, glint[2] * 0.045 * s * s);
            }
        }
        // The glint: a thin line at the edge with a faint bleed, on the walls
        // along the light's axis, pulling the face toward a bright tone of
        // its own hue.
        if glint[2] > 0.0 && glint[3] > 0.0 {
            let w = glint[3];
            let rim = (1.0 - inward / w).clamp(0.0, 1.0)
                + 0.21 * (1.0 - inward / (4.0 * w)).clamp(0.0, 1.0);
            let lobe = 1.0 - (n[0] * -glint[1] + n[1] * glint[0]).abs();
            let toward = match n[0] * glint[0] + n[1] * glint[1] >= 0.0 {
                true => 1.0,
                false => 0.35,
            };
            let g = (glint[2] * 0.6 * lobe * toward * rim).clamp(0.0, 1.0);
            let y = luma(&dst);
            for channel in dst.iter_mut().take(3) {
                let tone = (1.0 + (*channel - y) * 2.85).clamp(0.0, 1.0);
                *channel += (tone - *channel) * g;
            }
            dst[3] = dst[3].max(g);
        }
        // A press's glow, across every shape melted into this one.
        if glow[3] > 0.0 {
            let reach = ((p[0] - glow[0]).powi(2) + (p[1] - glow[1]).powi(2)).sqrt();
            let t = (1.0 - reach / glow[2]).clamp(0.0, 1.0);
            let g = glow[3] * t * t;
            let ring_lift = ring * 0.3 * (0.4 + glint[2]);
            for channel in dst.iter_mut().take(3) {
                *channel += g * (1.0 - *channel);
                *channel = lift(*channel, ring_lift);
            }
            dst[3] = dst[3].max(g);
        }
        if noise > 0.0 {
            let g = grain(at);
            for channel in dst.iter_mut().take(3) {
                *channel = (*channel + noise * g).clamp(0.0, 1.0);
            }
        }
        let oa = dst[3] * cov * opacity;
        if oa <= 0.0 {
            return [0.0; 4];
        }
        [dst[0] * oa, dst[1] * oa, dst[2] * oa, oa]
    });
}

/// The mode an ink layer composites by, past the 28 blend modes.
const INK_MODE: u32 = 28;

/// An isolated advanced-blend composite: the layer (texture 0) and the
/// destination snapshot (texture 1) blended in the fragment and written, not
/// blended again. An ink layer draws its coverage over the target in the ink
/// the mean light behind it picks, as the glass it lies on shows it.
fn advanced_blend(cx: &Cx<'_>, i: &Inst<'_>, out: &mut dyn Rows, clip: PxRect) {
    let (Some((src, samp)), Some((dst, _))) = (texture_bindings(cx, 0), texture_bindings(cx, 1))
    else {
        return;
    };
    let rect_of = |r: [f32; 4]| UvMap {
        pos: i.f2(0),
        size: i.f2(1),
        uv_pos: [r[0], r[1]],
        uv_size: [r[2], r[3]],
    };
    let layer = rect_of(i.f4(2));
    let snapshot = rect_of(i.f4(3));
    let (mode, opacity) = (i.u1(4), i.f1(5));
    let ink = (mode == INK_MODE).then(|| ink_of(i, &dst, &samp));
    let (pos, size) = (i.f2(0), i.f2(1));
    let turned = !cx.place.is_shift();
    let mut row = [[0.0f32; 4]; TILE as usize];
    let n = (clip[2] - clip[0]) as usize;
    for y in clip[1]..clip[3] {
        if let Some(ink) = ink {
            // Ink draws over the target: what it leaves uncovered adds nothing.
            for (k, px) in row[..n].iter_mut().enumerate() {
                let p = cx.at(clip[0] + k as u32, y);
                *px = [0.0; 4];
                if cx.covers(p, pos, size) {
                    let [u, v] = layer.at(p);
                    let ia = (ink[3] * sample(&src, &samp, u, v)[3] * opacity).clamp(0.0, 1.0);
                    *px = [ink[0] * ia, ink[1] * ia, ink[2] * ia, ia];
                }
            }
            out.blend(y, clip[0], &row[..n]);
            continue;
        }
        if turned {
            // A turned quad replaces only the pixels it covers.
            out.load(y, clip[0], &mut row[..n]);
        }
        for (k, px) in row[..n].iter_mut().enumerate() {
            let p = cx.at(clip[0] + k as u32, y);
            if !cx.covers(p, pos, size) {
                continue;
            }
            let [u, v] = layer.at(p);
            let s = sample(&src, &samp, u, v).map(|c| c * opacity);
            let [u, v] = snapshot.at(p);
            let d = sample(&dst, &samp, u, v);
            *px = blend_composite(mode, s, d);
        }
        out.replace(y, clip[0], &row[..n]);
    }
}

/// An ink layer's color, straight: from the mean light behind it, the
/// shader's nine taps once for the whole layer, taken through the look of
/// the glass it lies on as the glass's shader takes it.
fn ink_of(i: &Inst<'_>, dst: &View<'_>, samp: &SamplerDesc) -> [f32; 4] {
    let straight = |t: [f32; 4]| match t[3] > 0.0 {
        true => [t[0] / t[3], t[1] / t[3], t[2] / t[3]],
        false => [0.0; 3],
    };
    let luma = |c: [f32; 3]| c[0] * 0.2126 + c[1] * 0.7152 + c[2] * 0.0722;
    let behind = i.f4(3);
    let (at, span) = ([behind[0], behind[1]], [behind[2], behind[3]]);
    let mut c = [0.0f32; 3];
    for x in 0..3 {
        for y in 0..3 {
            let tap = [(x as f32 + 0.5) / 3.0, (y as f32 + 0.5) / 3.0];
            let t = straight(sample(
                dst,
                samp,
                at[0] + span[0] * tap[0],
                at[1] + span[1] * tap[1],
            ));
            for k in 0..3 {
                c[k] += t[k] / 9.0;
            }
        }
    }
    let rows = [i.f4(8), i.f4(9), i.f4(10)];
    let (adapt, glass, tone) = (i.f4(11), i.f4(12), i.f4(13));
    if tone[3] > 0.0 {
        let mut g: [f32; 3] = std::array::from_fn(|k| {
            let r = rows[k];
            (r[0] * c[0] + r[1] * c[1] + r[2] * c[2] + r[3]).clamp(0.0, 1.0)
        });
        if tone[0] != 1.0 {
            g = g.map(|v| v.powf(tone[0]));
        }
        if adapt[3] > 0.0 {
            let m = ADAPT_TAPS.iter().fold(0.0, |m, tap| {
                let t = sample(
                    dst,
                    samp,
                    glass[0] + glass[2] * tap[0],
                    glass[1] + glass[3] * tap[1],
                );
                m + luma(straight(t)) * 0.2
            });
            let e = ((m - 0.1) / 0.25).clamp(0.0, 1.0);
            let level = 0.12 + (0.92 - 0.12) * (e * e * (3.0 - 2.0 * e));
            let tl = luma([adapt[0], adapt[1], adapt[2]]);
            for (k, v) in g.iter_mut().enumerate() {
                let toned = match tl > 0.001 {
                    true => (adapt[k] * (level / tl)).clamp(0.0, 1.0),
                    false => level,
                };
                *v += (toned - *v) * adapt[3];
            }
        }
        if tone[1] > 0.0 {
            let l = luma(g);
            for v in &mut g {
                let lit = (*v + (tone[2] - l)).clamp(0.0, 1.0);
                *v += (lit - *v) * tone[1];
            }
        }
        for k in 0..3 {
            c[k] += (g[k] - c[k]) * tone[3];
        }
    }
    let k = smoothstep(0.42, 0.5, luma(c).sqrt());
    let (light, dark) = (i.f4(6), i.f4(7));
    std::array::from_fn(|c| light[c] + (dark[c] - light[c]) * k)
}

/// A layer composited through a homography (texture 0): each pixel taken back
/// to the plane by the inverse, sampled there half a texel inside what the
/// layer drew, and covered by the box and its rounded mask over one device
/// pixel, the distance to their edge over its slope across the screen.
fn projected(cx: &Cx<'_>, i: &Inst<'_>, out: &mut dyn Rows, clip: PxRect) {
    let Some((tex, samp)) = texture_bindings(cx, 0) else {
        return;
    };
    let (pos, size, uv_pos, uv_size) = (i.f2(0), i.f2(1), i.f2(2), i.f2(3));
    if size[0] <= 0.0 || size[1] <= 0.0 {
        return;
    }
    let Some(back) = Plane::of([i.f3(4), i.f3(5), i.f3(6)]) else {
        return;
    };
    let (mask_pos, mask_size, radius, shape) = (i.f2(7), i.f2(8), i.f4(9), i.f1(10));
    let opacity = i.f1(11);
    let half = [size[0] * 0.5, size[1] * 0.5];
    let center = [pos[0] + half[0], pos[1] + half[1]];
    let mask_half = [mask_size[0] * 0.5, mask_size[1] * 0.5];
    let mask_center = [mask_pos[0] + mask_half[0], mask_pos[1] + mask_half[1]];
    let masked = radius.iter().any(|&r| r > 0.0);
    let mask = |p: [f32; 2]| shaped_sdf(p, mask_center, mask_half, radius, shape);
    let lo = [
        uv_pos[0] + 0.5 / tex.width as f32,
        uv_pos[1] + 0.5 / tex.height as f32,
    ];
    let hi = [
        (uv_pos[0] + uv_size[0] - 0.5 / tex.width as f32).max(lo[0]),
        (uv_pos[1] + uv_size[1] - 0.5 / tex.height as f32).max(lo[1]),
    ];
    let mut row = [[0.0f32; 4]; TILE as usize];
    let n = (clip[2] - clip[0]) as usize;
    // Where each pixel of a row and the one past its end land on the plane,
    // and their distance outside the mask: a pixel's slope is the step to
    // its right neighbour and to the one below, each landed once.
    type Landed = Option<([f32; 2], f32)>;
    let land = |y: u32, into: &mut [Landed]| {
        for (k, at) in into[..=n].iter_mut().enumerate() {
            *at = back
                .apply(cx.at(clip[0] + k as u32, y))
                .map(|p| (p, if masked { mask(p) } else { 0.0 }));
        }
    };
    let (mut here, mut below) = ([None; TILE as usize + 1], [None; TILE as usize + 1]);
    land(clip[1], &mut here);
    for y in clip[1]..clip[3] {
        land(y + 1, &mut below);
        for (k, px) in row[..n].iter_mut().enumerate() {
            let x = clip[0] + k as u32;
            *px = [0.0; 4];
            let Some((p, d)) = here[k] else {
                continue;
            };
            // How far the plane moves a pixel on, as a fragment's
            // derivatives take it.
            let (ex, ey) = (here[k + 1], below[k]);
            let step = |q: Landed, i: usize| q.map_or(0.0, |(q, _)| q[i] - p[i]);
            let slope = |i: usize| step(ex, i).hypot(step(ey, i)).max(1e-6);
            // Device pixels outside the box, each axis over its own slope,
            // and outside the rounded mask over the mask's.
            let q = [
                ((p[0] - center[0]).abs() - half[0]) / slope(0),
                ((p[1] - center[1]).abs() - half[1]) / slope(1),
            ];
            let mut out_px = q[0].max(0.0).hypot(q[1].max(0.0)) + q[0].max(q[1]).min(0.0);
            if masked {
                let rise = |q: Landed| q.map_or(0.0, |(_, e)| e - d);
                out_px = out_px.max(d / rise(ex).hypot(rise(ey)).max(1e-6));
            }
            let cov = (0.5 - out_px).clamp(0.0, 1.0);
            if cov <= 0.0 {
                continue;
            }
            let u = (uv_pos[0] + (p[0] - pos[0]) / size[0] * uv_size[0]).clamp(lo[0], hi[0]);
            let v = (uv_pos[1] + (p[1] - pos[1]) / size[1] * uv_size[1]).clamp(lo[1], hi[1]);
            let t = sample(&tex, &samp, u, v);
            let k = cov * opacity;
            *px = [t[0] * k, t[1] * k, t[2] * k, t[3] * k];
            if let Some(round) = &cx.clip {
                let keep = round.cover([x as f32 + 0.5, y as f32 + 0.5]);
                *px = px.map(|c| c * keep);
            }
        }
        out.blend(y, clip[0], &row[..n]);
        std::mem::swap(&mut here, &mut below);
    }
}

/// A homography's inverse: where a point of the target lies on the plane it
/// was turned from.
struct Plane([[f64; 3]; 3]);

impl Plane {
    /// The inverse of the homography with columns `cols`, or `None` when it
    /// collapses the plane.
    fn of(cols: [[f32; 3]; 3]) -> Option<Plane> {
        let [a, b, c] = cols.map(|c| c.map(f64::from));
        let cross = |u: [f64; 3], v: [f64; 3]| {
            [
                u[1] * v[2] - u[2] * v[1],
                u[2] * v[0] - u[0] * v[2],
                u[0] * v[1] - u[1] * v[0],
            ]
        };
        // The inverse's rows, up to the determinant, which the divide by w
        // cancels.
        let rows = [cross(b, c), cross(c, a), cross(a, b)];
        let det = rows[0][0] * a[0] + rows[0][1] * a[1] + rows[0][2] * a[2];
        (det.is_finite() && det.abs() > 1e-14).then(|| Plane(rows.map(|r| r.map(|v| v / det))))
    }

    /// Where target point `p` came from, or `None` when no point of the plane
    /// lands there (the eye looks past the plane's horizon).
    fn apply(&self, p: [f32; 2]) -> Option<[f32; 2]> {
        let (x, y) = (f64::from(p[0]), f64::from(p[1]));
        let [r0, r1, r2] = self.0;
        let w = r2[0] * x + r2[1] * y + r2[2];
        (w > 1e-9).then(|| {
            [
                ((r0[0] * x + r0[1] * y + r0[2]) / w) as f32,
                ((r1[0] * x + r1[1] * y + r1[2]) / w) as f32,
            ]
        })
    }
}

/// A gradient over an axis-aligned rect: the parameter by kind, the extend
/// wrap, then a LUT row or the inline two-stop lerp, both premultiplied,
/// times the rect's edge coverage and its rounded mask's; dithered when the
/// instance names how its target stores color.
fn gradient(cx: &Cx<'_>, i: &Inst<'_>, out: &mut dyn Rows, clip: PxRect) {
    let rect = i.f4(0);
    let (pos, size) = ([rect[0], rect[1]], [rect[2], rect[3]]);
    if size[0] <= 0.0 || size[1] <= 0.0 {
        return;
    }
    let (kind, extend, points, lut_v, use_lut) =
        (i.u1(1), i.u1(2) & 0xff, i.f4(3), i.f1(4), i.u1(5));
    // Dithered only when the instance names how its target stores color.
    let dithered = i.u1(2) >> 8 != 0;
    let (g0, g1) = ([points[0], points[1]], [points[2], points[3]]);
    let frame = i.f4(12);
    let (color0, color1) = (i.f4(6), i.f4(7));
    let (mask, radius, shape) = (i.f4(8), i.f4(9), i.f1(11));
    let (mask_pos, mask_size) = ([mask[0], mask[1]], [mask[2], mask[3]]);
    let masked = radius.iter().any(|&r| r > 0.0);
    let slot = i.f4(10);
    let (cover_pos, cover_size) = ([slot[0], slot[1]], [slot[2], slot[3]]);
    // The cover's uv per unit across the rect.
    let cover_step = [cover_size[0] / size[0], cover_size[1] / size[1]];
    let cover = if cover_size[0] > 0.0 {
        let Some(page) = texture_bindings(cx, 1) else {
            return;
        };
        Some(page)
    } else {
        None
    };
    let mask_half = [mask_size[0] * 0.5, mask_size[1] * 0.5];
    let mask_center = [mask_pos[0] + mask_half[0], mask_pos[1] + mask_half[1]];
    let lut = if use_lut != 0 {
        let Some(lut) = texture_bindings(cx, 0) else {
            return;
        };
        Some(lut)
    } else {
        None
    };
    let center = [pos[0] + size[0] * 0.5, pos[1] + size[1] * 0.5];
    let half = [size[0] * 0.5, size[1] * 0.5];
    let aa = cx.aa();
    // Past this far inside the rect its edge ramp is spent.
    let inside = -0.5 / aa.max(1e-6);
    // One color at both ends of an inline ramp is the color everywhere.
    let flat = lut.is_none() && color0 == color1;
    let mut row = [[0.0f32; 4]; TILE as usize];
    let n = (clip[2] - clip[0]) as usize;
    // A color through a coverage mask alone, as a masked solid fill is: its
    // rect only bounds the mask, so the mask's sample is the coverage.
    if let Some((page, samp)) = &cover
        && flat
        && !masked
        && cx.clip.is_none()
    {
        for y in clip[1]..clip[3] {
            for (k, px) in row[..n].iter_mut().enumerate() {
                let p = cx.at(clip[0] + k as u32, y);
                let q = [
                    (p[0] - center[0]).abs() - half[0],
                    (p[1] - center[1]).abs() - half[1],
                ];
                let edge = if q[0] <= inside && q[1] <= inside {
                    1.0
                } else {
                    let m = [q[0].max(0.0), q[1].max(0.0)];
                    let d = (m[0] * m[0] + m[1] * m[1]).sqrt() + q[0].max(q[1]).min(0.0);
                    (0.5 - d * aa).clamp(0.0, 1.0)
                };
                let uv = [
                    cover_pos[0] + (p[0] - pos[0]) * cover_step[0],
                    cover_pos[1] + (p[1] - pos[1]) * cover_step[1],
                ];
                let cov = edge * sample(page, samp, uv[0], uv[1])[0];
                *px = color0.map(|c| c * cov);
            }
            if dithered {
                out.blend_dithered(y, clip[0], &row[..n]);
            } else {
                out.blend(y, clip[0], &row[..n]);
            }
        }
        return;
    }
    for y in clip[1]..clip[3] {
        for (k, px) in row[..n].iter_mut().enumerate() {
            let x = clip[0] + k as u32;
            let p = cx.at(x, y);
            let q = [
                (p[0] - center[0]).abs() - half[0],
                (p[1] - center[1]).abs() - half[1],
            ];
            let mut cov = if q[0] <= inside && q[1] <= inside {
                1.0
            } else {
                let m = [q[0].max(0.0), q[1].max(0.0)];
                let d = (m[0] * m[0] + m[1] * m[1]).sqrt() + q[0].max(q[1]).min(0.0);
                (0.5 - d * aa).clamp(0.0, 1.0)
            };
            if masked {
                cov *= rounded_cover(p, mask_center, mask_half, radius, shape, aa);
            }
            if let Some(round) = &cx.clip {
                cov *= round.cover([x as f32 + 0.5, y as f32 + 0.5]);
            }
            if let Some((page, samp)) = &cover {
                let uv = [
                    cover_pos[0] + (p[0] - pos[0]) * cover_step[0],
                    cover_pos[1] + (p[1] - pos[1]) * cover_step[1],
                ];
                cov *= sample(page, samp, uv[0], uv[1])[0];
            }
            if cov <= 0.0 {
                *px = [0.0; 4];
                continue;
            }
            if flat {
                *px = color0.map(|c| c * cov);
                continue;
            }
            let Some(t) = gradient_t(kind, p, g0, g1, frame) else {
                *px = [0.0; 4];
                continue;
            };
            let u = gradient_extend(extend, t);
            let g = match &lut {
                Some((tex, samp)) => sample(tex, samp, u, lut_v),
                None => std::array::from_fn(|c| color0[c] + (color1[c] - color0[c]) * u),
            };
            *px = g.map(|c| c * cov);
        }
        if dithered {
            out.blend_dithered(y, clip[0], &row[..n]);
        } else {
            out.blend(y, clip[0], &row[..n]);
        }
    }
}

/// One triangle of an indexed mesh: its corners' positions (placed),
/// straight colors and AA edge weights.
#[derive(Debug, Clone, Copy)]
pub(super) struct Triangle {
    pub pos: [[f32; 2]; 3],
    pub color: [[f32; 4]; 3],
    pub edge: [f32; 3],
    /// The rounded clips its draw keeps to.
    pub clip: Option<RoundClip>,
}

impl Triangle {
    pub(super) fn bounds(&self) -> [f32; 4] {
        let [a, b, c] = self.pos;
        [
            a[0].min(b[0]).min(c[0]).floor(),
            a[1].min(b[1]).min(c[1]).floor(),
            a[0].max(b[0]).max(c[0]).ceil(),
            a[1].max(b[1]).max(c[1]).ceil(),
        ]
    }

    /// Scan-fills the triangle over `clip` at pixel centers under the
    /// top-left rule, color and edge weight interpolated barycentrically, the
    /// weight scaling alpha.
    pub(super) fn draw(&self, out: &mut dyn Rows, clip: PxRect) {
        let Some(edges) = Edges::new(self.pos) else {
            return;
        };
        let [c0, c1, c2] = self.color;
        // A text fill's edge weights run below zero, one less their weight:
        // its coverage weighs as a glyph's does, by its ink.
        let ink = (self.edge[0] < -0.5).then(|| Ink::of(c0));
        let [e0, e1, e2] = match ink {
            Some(_) => self.edge.map(|e| -1.0 - e),
            None => self.edge,
        };
        // A dithered mesh's straight alphas carry how the target stores
        // color in their whole part, two per code; the alpha is the fraction
        // above. The target's own format says how it dithers.
        let lift = 2.0 * (c0[3].max(c1[3]).max(c2[3]) * 0.5 + 0.25).floor();
        let mut row = [[0.0f32; 4]; TILE as usize];
        for y in clip[1]..clip[3] {
            let (mut first, mut last) = (u32::MAX, 0);
            for x in clip[0]..clip[2] {
                let p = [x as f32 + 0.5, y as f32 + 0.5];
                let k = (x - clip[0]) as usize;
                row[k] = [0.0; 4];
                let Some([w0, w1, w2]) = edges.weights(x, y) else {
                    continue;
                };
                let mut cov = (w0 * e0 + w1 * e1 + w2 * e2).clamp(0.0, 1.0);
                if let Some(ink) = ink {
                    cov = ink.coverage(cov);
                }
                if let Some(round) = &self.clip {
                    cov *= round.cover(p);
                }
                if cov <= 0.0 {
                    continue;
                }
                let col: [f32; 4] = std::array::from_fn(|c| w0 * c0[c] + w1 * c1[c] + w2 * c2[c]);
                let a = (col[3] - lift) * cov;
                if a <= 0.0 {
                    continue;
                }
                row[k] = [col[0] * a, col[1] * a, col[2] * a, a];
                first = first.min(x);
                last = x + 1;
            }
            if first < last {
                let from = (first - clip[0]) as usize;
                let to = (last - clip[0]) as usize;
                if lift > 0.0 {
                    out.blend_dithered(y, first, &row[from..to]);
                } else {
                    out.blend(y, first, &row[from..to]);
                }
            }
        }
    }
}

/// One triangle of a path painted with a gradient: its corners' positions
/// (placed), AA edge weights and places in the ramp, and the ramp's
/// constants.
#[derive(Debug, Clone, Copy)]
pub(super) struct PaintTriangle {
    pub pos: [[f32; 2]; 3],
    pub edge: [f32; 3],
    pub ramp: [[f32; 2]; 3],
    /// The start circle, or a sweep's start angle in `x`.
    pub conic: [f32; 2],
    pub lut_v: f32,
    pub alpha: f32,
    /// Kind, extend, then how the target stores color, a byte each.
    pub mode: u32,
    /// The rounded clips its draw keeps to.
    pub clip: Option<RoundClip>,
}

impl PaintTriangle {
    pub(super) fn bounds(&self) -> [f32; 4] {
        Triangle {
            pos: self.pos,
            color: [[0.0; 4]; 3],
            edge: self.edge,
            clip: None,
        }
        .bounds()
    }

    /// Scan-fills the triangle over `clip` at pixel centers under the
    /// top-left rule, its edge weight and ramp place interpolated
    /// barycentrically, the ramp read from `lut`.
    pub(super) fn draw(&self, out: &mut dyn Rows, clip: PxRect, lut: &(View<'_>, SamplerDesc)) {
        let Some(edges) = Edges::new(self.pos) else {
            return;
        };
        let [e0, e1, e2] = self.edge;
        let [r0, r1, r2] = self.ramp;
        let (kind, extend) = (self.mode & 255, (self.mode >> 8) & 255);
        let dithered = self.mode >> 16 != 0;
        let mut row = [[0.0f32; 4]; TILE as usize];
        for y in clip[1]..clip[3] {
            let (mut first, mut last) = (u32::MAX, 0);
            for x in clip[0]..clip[2] {
                let k = (x - clip[0]) as usize;
                row[k] = [0.0; 4];
                let Some([w0, w1, w2]) = edges.weights(x, y) else {
                    continue;
                };
                let mut cov = (w0 * e0 + w1 * e1 + w2 * e2).clamp(0.0, 1.0) * self.alpha;
                if let Some(round) = &self.clip {
                    cov *= round.cover([x as f32 + 0.5, y as f32 + 0.5]);
                }
                if cov <= 0.0 {
                    continue;
                }
                let q: [f32; 2] = std::array::from_fn(|c| w0 * r0[c] + w1 * r1[c] + w2 * r2[c]);
                let t = match kind {
                    1 => gradient_conic(q, self.conic[0], self.conic[1]),
                    2 => {
                        let turn = (q[1].atan2(q[0]) - self.conic[0]) / std::f32::consts::TAU;
                        Some(turn - turn.floor())
                    }
                    _ => Some(q[0]),
                };
                let Some(t) = t else {
                    continue;
                };
                let g = sample(&lut.0, &lut.1, gradient_extend(extend, t), self.lut_v);
                row[k] = g.map(|c| c * cov);
                first = first.min(x);
                last = x + 1;
            }
            if first < last {
                let from = (first - clip[0]) as usize;
                let to = (last - clip[0]) as usize;
                if dithered {
                    out.blend_dithered(y, first, &row[from..to]);
                } else {
                    out.blend(y, first, &row[from..to]);
                }
            }
        }
    }
}

/// One triangle of a stroked line's strip, its vertices decoded and placed
/// in target pixels.
#[derive(Debug, Clone, Copy)]
pub(super) struct LineTriangle {
    pub pos: [[f32; 2]; 3],
    /// Straight linear RGBA.
    pub color: [[f32; 4]; 3],
    /// Along the line, in pattern units.
    pub dist: [f32; 3],
    /// Across the line, in points.
    pub across: [f32; 3],
    /// Half the line's width in points, negative when its dash ends round.
    pub half_width: f32,
    /// Dash, gap, dash, gap in quarter pattern units; zero is solid.
    pub dash: u32,
    /// Target pixels a point.
    pub px: f32,
    pub clip: Option<RoundClip>,
}

/// How far past the nearest dash of `dash` the point `t` along a line
/// lies, in pattern units, negative inside one: the line fragment's
/// `dash_outside`.
pub(super) fn dash_outside(t: f32, dash: u32) -> f32 {
    let q = |shift: u32| ((dash >> shift) & 255) as f32 * 0.25;
    let (d0, g0, d1, g1) = (q(0), q(8), q(16), q(24));
    let period = (d0 + g0 + d1 + g1).max(1e-6);
    let p = t - (t / period).floor() * period;
    let o = d0 + g0;
    let mut s = (-p).max(p - d0).min((period - p).max(p - period - d0));
    if d1 > 0.0 {
        s = s.min(
            (o - p)
                .max(p - o - d1)
                .min((o - period - p).max(p + period - o - d1)),
        );
    }
    s
}

impl LineTriangle {
    pub(super) fn bounds(&self) -> [f32; 4] {
        let [a, b, c] = self.pos;
        [
            a[0].min(b[0]).min(c[0]).floor(),
            a[1].min(b[1]).min(c[1]).floor(),
            a[0].max(b[0]).max(c[0]).ceil(),
            a[1].max(b[1]).max(c[1]).ceil(),
        ]
    }

    /// Scan-fills the triangle over `clip` at pixel centers under the
    /// top-left rule, shading each as the line fragment does: its sides
    /// antialiased from the offset across, its dashes cut from the distance
    /// along, that distance's step a pixel the triangle's own slope.
    pub(super) fn draw(&self, out: &mut dyn Rows, clip: PxRect) {
        let Some(edges) = Edges::new(self.pos) else {
            return;
        };
        let weights = |p: [f32; 2]| edges.at([f64::from(p[0]), f64::from(p[1])]);
        let along = |w: [f32; 3]| w[0] * self.dist[0] + w[1] * self.dist[1] + w[2] * self.dist[2];
        // The distance's change a pixel right and a pixel down: the
        // derivatives a device takes.
        let at0 = along(weights([0.0, 0.0]));
        let step = (along(weights([1.0, 0.0])) - at0).hypot(along(weights([0.0, 1.0])) - at0);
        let h = self.half_width.abs();
        let span = (h * self.px).max(0.5);
        let thin = (2.0 * h * self.px).min(1.0);
        let mut row = [[0.0f32; 4]; TILE as usize];
        for y in clip[1]..clip[3] {
            let (mut first, mut last) = (u32::MAX, 0);
            for x in clip[0]..clip[2] {
                let p = [x as f32 + 0.5, y as f32 + 0.5];
                let k = (x - clip[0]) as usize;
                row[k] = [0.0; 4];
                let Some(w) = edges.weights(x, y) else {
                    continue;
                };
                let across =
                    (w[0] * self.across[0] + w[1] * self.across[1] + w[2] * self.across[2]).abs()
                        * self.px;
                let mut cov = (span + 0.5 - across).clamp(0.0, 1.0);
                if self.dash != 0 {
                    let outside = dash_outside(along(w), self.dash) / step.max(1e-6);
                    cov = if self.half_width < 0.0 {
                        (span + 0.5 - outside.max(0.0).hypot(across)).clamp(0.0, 1.0)
                    } else {
                        cov * (0.5 - outside).clamp(0.0, 1.0)
                    };
                }
                if let Some(round) = &self.clip {
                    cov *= round.cover(p);
                }
                let col: [f32; 4] = std::array::from_fn(|c| {
                    w[0] * self.color[0][c] + w[1] * self.color[1][c] + w[2] * self.color[2][c]
                });
                let a = col[3] * cov * thin;
                if a <= 0.0 {
                    continue;
                }
                row[k] = [col[0] * a, col[1] * a, col[2] * a, a];
                first = first.min(x);
                last = x + 1;
            }
            if first < last {
                let from = (first - clip[0]) as usize;
                let to = (last - clip[0]) as usize;
                out.blend(y, first, &row[from..to]);
            }
        }
    }
}

/// The raw gradient parameter before extend wrapping, `None` where the ramp
/// does not reach. Linear: the sample projected onto `p0 → p1`, `[0, 1]` at
/// the endpoints. Radial: the circle through the sample, its offset from the
/// start circle's center `p0` taken by `frame` to where the end circle is the
/// unit circle `g1.x` along +x, the start circle's radius `g1.y`. Sweep: the
/// angle around `p0` past the start angle `g1.x`, as a fraction of a turn.
fn gradient_t(kind: u32, p: [f32; 2], g0: [f32; 2], g1: [f32; 2], frame: [f32; 4]) -> Option<f32> {
    if kind == 1 {
        let (dx, dy) = (p[0] - g0[0], p[1] - g0[1]);
        let q = [frame[0] * dx + frame[2] * dy, frame[1] * dx + frame[3] * dy];
        return gradient_conic(q, g1[0], g1[1]);
    }
    if kind == 2 {
        let ang = (p[1] - g0[1]).atan2(p[0] - g0[0]) - g1[0];
        let turn = ang * (1.0 / (2.0 * std::f32::consts::PI));
        return Some(turn - turn.floor());
    }
    let axis = [g1[0] - g0[0], g1[1] - g0[1]];
    let len2 = (axis[0] * axis[0] + axis[1] * axis[1]).max(1e-12);
    Some(((p[0] - g0[0]) * axis[0] + (p[1] - g0[1]) * axis[1]) / len2)
}

/// The largest `t` whose circle passes through `q`, in the frame where the
/// end circle is the unit circle `d` along +x from the center of the start
/// circle, of radius `r0`; `None` where no circle with a radius does.
fn gradient_conic(q: [f32; 2], d: f32, r0: f32) -> Option<f32> {
    if d == 0.0 && r0 == 0.0 {
        return Some((q[0] * q[0] + q[1] * q[1]).sqrt());
    }
    let dr = 1.0 - r0;
    let a = d * d - dr * dr;
    let b = q[0] * d + r0 * dr;
    let c = q[0] * q[0] + q[1] * q[1] - r0 * r0;
    let t = if a.abs() < 1e-5 {
        if b.abs() < 1e-12 {
            return None;
        }
        c / (2.0 * b)
    } else {
        let disc = b * b - a * c;
        if disc < 0.0 {
            return None;
        }
        let s = disc.sqrt();
        let w = if b < 0.0 { b - s } else { b + s };
        let (x, y) = (w / a, if w != 0.0 { c / w } else { 0.0 });
        let (hi, lo) = (x.max(y), x.min(y));
        if r0 + hi * dr >= 0.0 { hi } else { lo }
    };
    (r0 + t * dr >= 0.0).then_some(t)
}

/// The extend mode applied to a raw parameter: 0 clamp, 1 repeat, 2 mirror
/// (a triangle wave of period 2).
fn gradient_extend(mode: u32, t: f32) -> f32 {
    if mode == 1 {
        return t - t.floor();
    }
    if mode == 2 {
        let u = t - 2.0 * (t * 0.5).floor();
        return if u > 1.0 { 2.0 - u } else { u };
    }
    t.clamp(0.0, 1.0)
}

/// A triangle's edge functions over its corners snapped to 1/256 of a
/// pixel, as a device snaps them, and taken in `f64`, where they are exact:
/// a sample on an edge or a corner two triangles share reads zero from both,
/// so the top-left rule gives it to exactly one of them.
pub(super) struct Edges {
    p: [[f64; 2]; 3],
    inv_area: f64,
    owns: [bool; 3],
}

impl Edges {
    /// The edges of the triangle `pos`, `None` when it has no area.
    pub(super) fn new(pos: [[f32; 2]; 3]) -> Option<Edges> {
        let snap = |v: f32| (f64::from(v) * 256.0).round() / 256.0;
        let p = pos.map(|[x, y]| [snap(x), snap(y)]);
        let area = edge_fn64(p[0], p[1], p[2]);
        if area == 0.0 || !area.is_finite() {
            return None;
        }
        // A sample exactly on an edge belongs to the triangle only on a left
        // or horizontal top edge, so abutting triangles never double-cover.
        let owns = |a: [f64; 2], b: [f64; 2]| {
            let s = area.signum();
            let nx = -(b[1] - a[1]) * s;
            let ny = (b[0] - a[0]) * s;
            nx > 0.0 || (nx == 0.0 && ny > 0.0)
        };
        Some(Edges {
            p,
            inv_area: 1.0 / area,
            owns: [owns(p[1], p[2]), owns(p[2], p[0]), owns(p[0], p[1])],
        })
    }

    /// The barycentric weights at `q`.
    #[inline]
    pub(super) fn at(&self, q: [f64; 2]) -> [f32; 3] {
        let [p0, p1, p2] = self.p;
        [
            (edge_fn64(p1, p2, q) * self.inv_area) as f32,
            (edge_fn64(p2, p0, q) * self.inv_area) as f32,
            (edge_fn64(p0, p1, q) * self.inv_area) as f32,
        ]
    }

    /// The barycentric weights at pixel `(x, y)`'s center when the triangle
    /// covers it.
    #[inline]
    pub(super) fn weights(&self, x: u32, y: u32) -> Option<[f32; 3]> {
        let [p0, p1, p2] = self.p;
        let q = [f64::from(x) + 0.5, f64::from(y) + 0.5];
        let e = [
            edge_fn64(p1, p2, q),
            edge_fn64(p2, p0, q),
            edge_fn64(p0, p1, q),
        ];
        // The edge functions share the area's sign inside.
        let inside = |k: usize| {
            let w = e[k] * self.inv_area;
            w > 0.0 || (w == 0.0 && self.owns[k])
        };
        (inside(0) && inside(1) && inside(2)).then(|| e.map(|v| (v * self.inv_area) as f32))
    }
}

/// Twice the signed area of `(a, b, c)`.
#[inline(always)]
fn edge_fn64(a: [f64; 2], b: [f64; 2], c: [f64; 2]) -> f64 {
    (b[0] - a[0]) * (c[1] - a[1]) - (b[1] - a[1]) * (c[0] - a[0])
}

/// Signed distance to a rounded box (IQ), negative inside; `k` is the
/// already doubled-and-clamped corner radius.
fn box_sdf(p: [f32; 2], center: [f32; 2], half: [f32; 2], k: f32) -> f32 {
    let q = [
        (p[0] - center[0]).abs() - (half[0] - k),
        (p[1] - center[1]).abs() - (half[1] - k),
    ];
    let mx = [q[0].max(0.0), q[1].max(0.0)];
    (mx[0] * mx[0] + mx[1] * mx[1]).sqrt() + q[0].max(q[1]).min(0.0) - k
}

/// Signed distance to a rounded box with a radius per corner (left-top,
/// right-top, right-bottom, left-bottom), picked by the sample's quadrant.
fn rrect_sdf(p: [f32; 2], center: [f32; 2], half: [f32; 2], radii: [f32; 4]) -> f32 {
    shaped_sdf(p, center, half, radii, 1.0)
}

/// Signed distance to a box with a radius per corner (left-top, right-top,
/// right-bottom, left-bottom), picked by the sample's quadrant, its corners
/// curving to the corner shape parameter `shape`: the
/// shader's `box_sdf`.
#[inline(always)]
fn shaped_sdf(p: [f32; 2], center: [f32; 2], half: [f32; 2], radii: [f32; 4], shape: f32) -> f32 {
    let d = [p[0] - center[0], p[1] - center[1]];
    let r = if d[0] < 0.0 {
        if d[1] < 0.0 { radii[0] } else { radii[3] }
    } else if d[1] < 0.0 {
        radii[1]
    } else {
        radii[2]
    };
    let m = half[0].min(half[1]);
    let k = (2.0 * r).min(m);
    if shape > 8.5 && k > 0.0 {
        let reach = (1.6 * k).min(m);
        let q = [
            d[0].abs() - (half[0] - reach),
            d[1].abs() - (half[1] - reach),
        ];
        if q[0] > 0.0 && q[1] > 0.0 {
            let a = if half[0] != half[1] || k < half[0] {
                let v = 1.0 - 0.292_893_22 * k / reach;
                let v2 = v * v;
                ((2.0 * v2 * v2 - v2) / (1.0 - v2).max(0.000_001)).max(0.02)
            } else {
                0.0
            };
            return smooth_curve([q[0] / reach, q[1] / reach], a) * reach;
        }
        return q[0].max(q[1]) - reach;
    }
    if shape != 1.0 && k > 0.0 {
        let q = [d[0].abs() - (half[0] - k), d[1].abs() - (half[1] - k)];
        if shape < 0.0 {
            let o = [q[0] - k, q[1] - k];
            let past = [o[0].max(0.0), o[1].max(0.0)];
            let sharp = (past[0] * past[0] + past[1] * past[1]).sqrt() + o[0].max(o[1]).min(0.0);
            let a = [(1.0 - q[0] / k).max(0.0), (1.0 - q[1] / k).max(0.0)];
            return sharp.max(-corner_curve(a, -shape) * k);
        }
        if q[0] > 0.0 && q[1] > 0.0 {
            return corner_curve([q[0] / k, q[1] / k], shape) * k;
        }
    }
    box_sdf(p, center, half, k)
}

/// How much of a sample at `p` the box `shaped_sdf` takes covers,
/// antialiased over `aa` samples a unit: the shader's `rounded_cover`. A
/// smooth corner's curve encloses the circle of its reach, and its sides are
/// straight: a sample half a sample inside both is covered with no curve to
/// work out.
#[inline(always)]
fn rounded_cover(
    p: [f32; 2],
    center: [f32; 2],
    half: [f32; 2],
    radii: [f32; 4],
    shape: f32,
    aa: f32,
) -> f32 {
    if shape > 8.5 {
        let d = [p[0] - center[0], p[1] - center[1]];
        let r = if d[0] < 0.0 {
            if d[1] < 0.0 { radii[0] } else { radii[3] }
        } else if d[1] < 0.0 {
            radii[1]
        } else {
            radii[2]
        };
        let reach = (3.2 * r).min(half[0].min(half[1]));
        let q = [
            (d[0].abs() - (half[0] - reach)).max(0.0),
            (d[1].abs() - (half[1] - reach)).max(0.0),
        ];
        if (reach - (q[0] * q[0] + q[1] * q[1]).sqrt()) * aa >= 0.5 {
            return 1.0;
        }
    }
    (0.5 - shaped_sdf(p, center, half, radii, shape) * aa).clamp(0.0, 1.0)
}

/// How far, in reaches, `q` lies outside the smooth corner of parameter
/// `a`, `q` from the center of its reach in reaches, neither part negative;
/// negative inside: the shader's `smooth_curve`, the root of its curve's
/// value, less one, over its slope.
fn smooth_curve(q: [f32; 2], a: f32) -> f32 {
    let q2 = [q[0] * q[0], q[1] * q[1]];
    let den = q2.map(|t| (a + (1.0 - a) * t).max(1e-12));
    let g = [0, 1].map(|i| 2.0 * q[i] * q2[i] * (2.0 * a + (1.0 - a) * q2[i]) / (den[i] * den[i]));
    let s = q2[0] * q2[0] / den[0] + q2[1] * q2[1] / den[1];
    2.0 * (s - s.sqrt()) / (g[0] * g[0] + g[1] * g[1]).sqrt().max(0.000_001)
}

/// How far, in radii, `a` lies outside the convex corner curve of shape `k`
/// (the superellipse `x^n + y^n = 1`, `n = 2^k`), `a` from the curve's
/// center in radii, neither part negative; negative inside: the shader's
/// `corner_curve`, its curve's value over its slope.
fn corner_curve(a: [f32; 2], k: f32) -> f32 {
    let n = k.min(8.0).exp2();
    let m = a[0].max(a[1]).max(0.000_001);
    let lb = [
        (a[0] / m).max(0.000_001).log2(),
        (a[1] / m).max(0.000_001).log2(),
    ];
    let lr = ((n * lb[0]).exp2() + (n * lb[1]).exp2()).log2() / n;
    let g = [
        ((n - 1.0) * (lb[0] - lr)).exp2(),
        ((n - 1.0) * (lb[1] - lr)).exp2(),
    ];
    (m * lr.exp2() - 1.0) / (g[0] * g[0] + g[1] * g[1]).sqrt().max(0.000_001)
}

/// The smooth union of the fields `a` and `b` within `k`, sinking `k / 4`
/// where they are equal, its second and third derivatives nothing where it
/// meets either: its value and the share of its slope that is `a`'s, as
/// the shader's `melt`.
fn melt(a: f32, b: f32, k: f32) -> (f32, f32) {
    let x = (a - b) / k.max(0.000_001);
    if x <= -1.0 {
        return (a, 1.0);
    }
    if x >= 1.0 {
        return (b, 0.0);
    }
    let x2 = x * x;
    let c = (8.0 + x2 * (3.0 + x2 * (13.0 + x2 * (-11.0 + 3.0 * x2)))) / 32.0;
    let dc = x * (6.0 + x2 * (52.0 + x2 * (-66.0 + 24.0 * x2))) / 32.0;
    (0.5 * (a + b) - k * c, 0.5 - dc)
}

/// The distance from `p` to a box at `center`, `half` from it each way, its
/// corners rounded by `radii` to curves of shape `shape`, and the way out of
/// it there: the shader's `glass_box`, a distance all through the box.
fn glass_box(
    p: [f32; 2],
    center: [f32; 2],
    half: [f32; 2],
    radii: [f32; 4],
    shape: f32,
) -> [f32; 3] {
    let d = [p[0] - center[0], p[1] - center[1]];
    let side = d.map(|t| if t < 0.0 { -1.0 } else { 1.0 });
    let r = if d[0] < 0.0 {
        if d[1] < 0.0 { radii[0] } else { radii[3] }
    } else if d[1] < 0.0 {
        radii[1]
    } else {
        radii[2]
    };
    let m = half[0].min(half[1]);
    let k = (2.0 * r).min(m);
    if shape != 1.0 && shape < 8.5 && k > 0.0 {
        let at = |dx: f32, dy: f32| shaped_sdf([p[0] + dx, p[1] + dy], center, half, radii, shape);
        let g = [at(0.5, 0.0) - at(-0.5, 0.0), at(0.0, 0.5) - at(0.0, -0.5)];
        let len = (g[0] * g[0] + g[1] * g[1]).sqrt();
        let n = if len > 0.0 {
            [g[0] / len, g[1] / len]
        } else {
            [0.0; 2]
        };
        return [at(0.0, 0.0), n[0], n[1]];
    }
    let reach = if shape > 8.5 { (1.6 * k).min(m) } else { k };
    let q = [
        d[0].abs() - (half[0] - reach),
        d[1].abs() - (half[1] - reach),
    ];
    if q[0] > 0.0 && q[1] > 0.0 {
        let mut n = (q[0] * q[0] + q[1] * q[1]).sqrt();
        if shape > 8.5 {
            let a = if half[0] != half[1] || k < half[0] {
                let t = 1.0 - 0.292_893_22 * k / reach;
                let t2 = t * t;
                ((2.0 * t2 * t2 - t2) / (1.0 - t2).max(0.000_001)).max(0.02)
            } else {
                0.0
            };
            let mut v = [q[0] / n, q[1] / n];
            let mut g = [0.0f32; 2];
            for _ in 0..2 {
                v = [q[0] / n, q[1] / n];
                let v2 = [v[0] * v[0], v[1] * v[1]];
                let den = v2.map(|t| (a + (1.0 - a) * t).max(1e-12));
                g = [0, 1].map(|i| {
                    2.0 * v[i] * v2[i] * (2.0 * a + (1.0 - a) * v2[i]) / (den[i] * den[i])
                });
                let f = v2[0] * v2[0] / den[0] + v2[1] * v2[1] / den[1] - 1.0;
                n *= 1.0 + f / (v[0] * g[0] + v[1] * g[1]).max(0.000_001);
            }
            let len = (g[0] * g[0] + g[1] * g[1]).sqrt().max(0.000_001);
            return [
                (n - reach) * (v[0] * g[0] + v[1] * g[1]) / len,
                side[0] * g[0] / len,
                side[1] * g[1] / len,
            ];
        }
        return [n - reach, side[0] * q[0] / n, side[1] * q[1] / n];
    }
    if q[0] > q[1] {
        [q[0] - reach, side[0], 0.0]
    } else {
        [q[1] - reach, 0.0, side[1]]
    }
}

/// The glass's field at `p` from its center: its distance and the way out
/// of it, not of unit length; the smooth union of its melted shapes, each
/// of the radius `radii` gives it, or its own box when nothing melts. A
/// melted shape with no extent is not there.
fn glass_field(
    p: [f32; 2],
    half: [f32; 2],
    radii: [f32; 4],
    shape: f32,
    shapes: &[([u32; 2], [f32; 4]); 4],
    k: f32,
) -> [f32; 3] {
    if shapes[0].0[1] == 0 {
        return glass_box(p, [0.0; 2], half, radii, shape);
    }
    let field = |i: usize| {
        let [x, y, w, h] = shapes[i].1;
        let half = [w * 0.5, h * 0.5];
        glass_box(p, [x + half[0], y + half[1]], half, [radii[i]; 4], shape)
    };
    (1..4)
        .filter(|&i| shapes[i].0[1] != 0)
        .fold(field(0), |f, i| {
            let g = field(i);
            let (d, w) = melt(f[0], g[0], k);
            [d, f[1] * w + g[1] * (1.0 - w), f[2] * w + g[2] * (1.0 - w)]
        })
}

/// A melted shape `(x, y, w, h)` from the center of a glass of half extents
/// `half`: its origin and extent in 16-bit fractions of the glass, as the
/// shader's `melted`.
fn melted(s: [u32; 2], half: [f32; 2]) -> [f32; 4] {
    let size = [2.0 * half[0], 2.0 * half[1]];
    let unit = |v: u32| v as f32 / 65535.0;
    [
        unit(s[0] & 0xFFFF) * size[0] - half[0],
        unit(s[0] >> 16) * size[1] - half[1],
        unit(s[1] & 0xFFFF) * size[0],
        unit(s[1] >> 16) * size[1],
    ]
}

/// Grain in `[-0.5, 0.5]` from an integer hash of the pixel: wrapping
/// multiplies and shifts, bit-identical to the shader's, and never time.
fn grain(p: [f32; 2]) -> f32 {
    let x = p[0].floor() as i32 as u32;
    let y = p[1].floor() as i32 as u32;
    let mut h = x.wrapping_mul(0x9E37_79B9) ^ y.wrapping_mul(0x85EB_CA6B);
    h ^= h >> 15;
    h = h.wrapping_mul(0x2C1B_3C6D);
    h ^= h >> 12;
    h = h.wrapping_mul(0x297A_2D39);
    h ^= h >> 15;
    (h & 0x00FF_FFFF) as f32 / 16_777_215.0 - 0.5
}

/// Signed distance to an axis-aligned ellipse: normalized by the radii,
/// offset by the unit circle, scaled back by the smaller radius.
fn ellipse_sdf(p: [f32; 2], center: [f32; 2], radii: [f32; 2]) -> f32 {
    let n = [(p[0] - center[0]) / radii[0], (p[1] - center[1]) / radii[1]];
    ((n[0] * n[0] + n[1] * n[1]).sqrt() - 1.0) * radii[0].min(radii[1])
}

/// Signed distance to a capsule: a rounded box whose radius is the smaller
/// half-extent.
fn capsule_sdf(p: [f32; 2], center: [f32; 2], half: [f32; 2]) -> f32 {
    box_sdf(p, center, half, half[0].min(half[1]))
}

/// The shadow family's SDF in shape-centered space: 1 ellipse (radii guarded
/// at `1e-4`), 2 capsule, otherwise the per-corner rounded box.
fn shadow_sdf(shape: u32, p: [f32; 2], half_ext: [f32; 2], radii: [f32; 4]) -> f32 {
    match shape {
        1 => {
            let r = [half_ext[0].max(1e-4), half_ext[1].max(1e-4)];
            let n = [p[0] / r[0], p[1] / r[1]];
            ((n[0] * n[0] + n[1] * n[1]).sqrt() - 1.0) * r[0].min(r[1])
        }
        2 => capsule_sdf(p, [0.0, 0.0], half_ext),
        _ => rrect_sdf(p, [0.0, 0.0], half_ext, radii),
    }
}

/// Abramowitz & Stegun 7.1.26 (max error ~1.5e-7), byte-exact against the
/// shader's `erf_approx`; `erf(0) == 0` exactly.
#[allow(clippy::excessive_precision)]
fn erf_approx(x: f32) -> f32 {
    let s = if x > 0.0 {
        1.0
    } else if x < 0.0 {
        -1.0
    } else {
        0.0
    };
    let ax = x.abs();
    let t = 1.0 / (1.0 + 0.3275911 * ax);
    let y = 1.0
        - (((((1.061405429 * t - 1.453152027) * t) + 1.421413741) * t - 0.284496736) * t
            + 0.254829592)
            * t
            * (-ax * ax).exp();
    s * y
}

/// Signed distance to a segment of half-width `hw` (round caps).
fn segment_sdf(p: [f32; 2], a: [f32; 2], b: [f32; 2], hw: f32) -> f32 {
    let pa = [p[0] - a[0], p[1] - a[1]];
    let ba = [b[0] - a[0], b[1] - a[1]];
    let denom = ba[0] * ba[0] + ba[1] * ba[1];
    let h = if denom > 0.0 {
        ((pa[0] * ba[0] + pa[1] * ba[1]) / denom).clamp(0.0, 1.0)
    } else {
        0.0
    };
    let dx = pa[0] - ba[0] * h;
    let dy = pa[1] - ba[1] * h;
    (dx * dx + dy * dy).sqrt() - hw
}

/// A butt (`cap_ext == 0`) or square (`cap_ext == hw`) capped segment: the
/// box along the segment, `hw` across and reaching `cap_ext` past each end.
fn capped_segment_sdf(p: [f32; 2], a: [f32; 2], b: [f32; 2], hw: f32, cap_ext: f32) -> f32 {
    let ba = [b[0] - a[0], b[1] - a[1]];
    let len = (ba[0] * ba[0] + ba[1] * ba[1]).sqrt();
    let dir = if len > 0.0 {
        [ba[0] / len, ba[1] / len]
    } else {
        [1.0, 0.0]
    };
    let rel = [p[0] - (a[0] + b[0]) * 0.5, p[1] - (a[1] + b[1]) * 0.5];
    let q = [
        (rel[0] * dir[0] + rel[1] * dir[1]).abs() - (len * 0.5 + cap_ext),
        (rel[1] * dir[0] - rel[0] * dir[1]).abs() - hw,
    ];
    let outside = (q[0].max(0.0).powi(2) + q[1].max(0.0).powi(2)).sqrt();
    outside + q[0].max(q[1]).min(0.0)
}

/// The whole advanced-blend composite of one pixel, premultiplied in and out.
/// `mode` is the render crate's `Blend` discriminant: `0..=12` Porter-Duff and
/// `Plus`, `13..=23` the separable W3C modes, `24..=27` the HSL ones.
pub(super) fn blend_composite(mode: u32, s: [f32; 4], d: [f32; 4]) -> [f32; 4] {
    let (sa, da) = (s[3], d[3]);
    let out = if mode <= 12 {
        let (fa, fb) = porter_duff(mode, sa, da);
        std::array::from_fn(|c| fa * s[c] + fb * d[c])
    } else {
        // Defined on straight color with the union of coverages as alpha:
        //   co = as*(1-ab)*cs + as*ab*B(cb,cs) + (1-as)*ab*cb
        let straight = |c: [f32; 4], a: f32| {
            if a > 0.0 {
                [c[0] / a, c[1] / a, c[2] / a]
            } else {
                [0.0; 3]
            }
        };
        let cs = straight(s, sa);
        let cb = straight(d, da);
        let b = if mode <= 23 {
            std::array::from_fn(|c| blend_separable(mode, cb[c], cs[c]))
        } else {
            blend_nonseparable(mode, cb, cs)
        };
        let mut out = [0.0f32; 4];
        for c in 0..3 {
            out[c] = sa * (1.0 - da) * cs[c] + sa * da * b[c] + (1.0 - sa) * da * cb[c];
        }
        out[3] = sa + da - sa * da;
        out
    };
    out.map(|c| c.clamp(0.0, 1.0))
}

/// The Porter-Duff coverage pair `(fa, fb)` for modes `0..=12`; `Plus` (and
/// any other mode) is `(1, 1)` under the caller's clamp.
fn porter_duff(mode: u32, sa: f32, da: f32) -> (f32, f32) {
    match mode {
        0 => (0.0, 0.0),
        1 => (1.0, 0.0),
        2 => (0.0, 1.0),
        3 => (1.0, 1.0 - sa),
        4 => (1.0 - da, 1.0),
        5 => (da, 0.0),
        6 => (0.0, sa),
        7 => (1.0 - da, 0.0),
        8 => (0.0, 1.0 - sa),
        9 => (da, 1.0 - sa),
        10 => (1.0 - da, sa),
        11 => (1.0 - da, 1.0 - sa),
        _ => (1.0, 1.0),
    }
}

/// `B(cb, cs)` of a separable mode, one straight channel; the dodge/burn
/// guards are the W3C limits.
fn blend_separable(mode: u32, cb: f32, cs: f32) -> f32 {
    let screen = |cb: f32, cs: f32| cb + cs - cb * cs;
    let hard_light = |cb: f32, cs: f32| {
        if cs <= 0.5 {
            cb * 2.0 * cs
        } else {
            screen(cb, 2.0 * cs - 1.0)
        }
    };
    match mode {
        13 => cb * cs,
        14 => screen(cb, cs),
        15 => hard_light(cs, cb),
        16 => cb.min(cs),
        17 => cb.max(cs),
        18 => {
            if cb <= 0.0 {
                0.0
            } else if cs >= 1.0 {
                1.0
            } else {
                (cb / (1.0 - cs)).min(1.0)
            }
        }
        19 => {
            if cb >= 1.0 {
                1.0
            } else if cs <= 0.0 {
                0.0
            } else {
                1.0 - ((1.0 - cb) / cs).min(1.0)
            }
        }
        20 => hard_light(cb, cs),
        21 => {
            let d = if cb <= 0.25 {
                ((16.0 * cb - 12.0) * cb + 4.0) * cb
            } else {
                cb.sqrt()
            };
            if cs <= 0.5 {
                cb - (1.0 - 2.0 * cs) * cb * (1.0 - cb)
            } else {
                cb + (2.0 * cs - 1.0) * (d - cb)
            }
        }
        22 => (cb - cs).abs(),
        _ => cb + cs - 2.0 * cb * cs,
    }
}

/// `B(cb, cs)` of a non-separable mode (`24..=27`), from the W3C model:
/// Rec.601 luminosity, and clipping that scales about the luminosity.
fn blend_nonseparable(mode: u32, cb: [f32; 3], cs: [f32; 3]) -> [f32; 3] {
    let lum = |c: [f32; 3]| 0.3 * c[0] + 0.59 * c[1] + 0.11 * c[2];
    let clip_color = |c: [f32; 3]| {
        let l = lum(c);
        let n = c[0].min(c[1]).min(c[2]);
        let x = c[0].max(c[1]).max(c[2]);
        let mut c = c;
        if n < 0.0 {
            let k = l / (l - n).max(1e-6);
            for v in c.iter_mut() {
                *v = l + (*v - l) * k;
            }
        }
        if x > 1.0 {
            let k = (1.0 - l) / (x - l).max(1e-6);
            for v in c.iter_mut() {
                *v = l + (*v - l) * k;
            }
        }
        c
    };
    let set_lum = |c: [f32; 3], l: f32| {
        let d = l - lum(c);
        clip_color([c[0] + d, c[1] + d, c[2] + d])
    };
    let sat = |c: [f32; 3]| c[0].max(c[1]).max(c[2]) - c[0].min(c[1]).min(c[2]);
    let set_sat = |c: [f32; 3], s: f32| {
        let n = c[0].min(c[1]).min(c[2]);
        let x = c[0].max(c[1]).max(c[2]);
        if x > n {
            c.map(|v| (v - n) * s / (x - n))
        } else {
            [0.0; 3]
        }
    };
    match mode {
        24 => set_lum(set_sat(cs, sat(cb)), lum(cb)),
        25 => set_lum(set_sat(cb, sat(cs)), lum(cb)),
        26 => set_lum(cs, lum(cb)),
        _ => set_lum(cb, lum(cs)),
    }
}

/// The default sampler a draw without one samples through.
pub(super) const LINEAR_CLAMP: SamplerDesc = SamplerDesc {
    filter: crate::resource::FilterMode::Linear,
    address: crate::resource::AddressMode::ClampToEdge,
};

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_sample_on_a_shared_edge_or_corner_belongs_to_one_triangle() {
        // A fan about a corner a hair off a pixel center, as a fringe's
        // corner lands, in either winding: every center in the square is
        // covered exactly once, none outside it.
        let hub = [10.5, 10.499_999];
        let ring = [[4.0, 4.0], [17.0, 4.0], [17.0, 17.0], [4.0, 17.0]];
        for flip in [false, true] {
            let fan: Vec<Edges> = (0..4)
                .filter_map(|k| {
                    let (a, b) = (ring[k], ring[(k + 1) % 4]);
                    Edges::new(if flip { [hub, b, a] } else { [hub, a, b] })
                })
                .collect();
            for y in 0..20 {
                for x in 0..20 {
                    let owners = fan.iter().filter(|e| e.weights(x, y).is_some()).count();
                    let inside = (4..17).contains(&x) && (4..17).contains(&y);
                    assert_eq!(owners, usize::from(inside), "({x}, {y}), flip {flip}");
                }
            }
        }
    }

    /// A target holding what a draw blends onto transparent: the source.
    struct Grid {
        w: u32,
        px: Vec<[f32; 4]>,
    }

    impl Rows for Grid {
        fn blend(&mut self, y: u32, x0: u32, src: &[[f32; 4]]) {
            self.replace(y, x0, src);
        }
        fn blend_dithered(&mut self, y: u32, x0: u32, src: &[[f32; 4]]) {
            self.replace(y, x0, src);
        }
        fn replace(&mut self, y: u32, x0: u32, src: &[[f32; 4]]) {
            let at = (y * self.w + x0) as usize;
            self.px[at..at + src.len()].copy_from_slice(src);
        }
        fn load(&self, y: u32, x0: u32, out: &mut [[f32; 4]]) {
            let at = (y * self.w + x0) as usize;
            out.copy_from_slice(&self.px[at..at + out.len()]);
        }
    }

    #[test]
    fn an_aligned_blur_pass_draws_what_sampling_each_tap_does() {
        // A 100×40 texture, a pass over its texels 4.. 64, 3.. 33 drawn onto
        // a 60×30 rect, along either axis, in a tile off the rect's corner.
        let (tw, th) = (100u32, 40u32);
        let texels: Vec<[f32; 4]> = (0..tw * th)
            .map(|i| {
                let (x, y) = ((i % tw) as f32, (i / tw) as f32);
                let a = 0.5 + 0.5 * (x * 0.37 + y * 0.11).sin();
                [
                    a * (0.5 + 0.5 * (x * 0.21).cos()),
                    a * 0.3,
                    a * (y / 40.0),
                    a,
                ]
            })
            .collect();
        let tex = View::whole(crate::CpuTexture {
            width: tw,
            height: th,
            texels: crate::CpuTexels::Float(&texels),
        });
        let res = super::super::Resources::default();
        let cmd = DrawCommand {
            pipeline: crate::PipelineId::new(0),
            bind_group: None,
            geometry: crate::Geometry::Generated { count: 1 },
            instance_buffer: crate::BufferId::new(0),
            instance_offset: 0,
            uniforms: crate::InlineUniforms::new(&[]),
            scissor: None,
        };
        let cx = Cx {
            res: &res,
            cmd: &cmd,
            place: Place::IDENTITY,
            unplace: Place::IDENTITY,
            scale: 1.0,
            layer: None,
            clip: None,
        };
        let sigma = 4.0f32;
        let r = 12;
        let taps: Vec<f32> = (-r..=r)
            .map(|k: i32| (-((k * k) as f32) / (2.0 * sigma * sigma)).exp())
            .collect();
        let draw = |uv_pos: [f32; 2], dir: [f32; 2], aligned: bool| {
            let map = UvMap {
                pos: [0.0, 0.0],
                size: [60.0, 30.0],
                uv_pos,
                uv_size: [60.0 / tw as f32, 30.0 / th as f32],
            };
            let window = inset_window(map.uv_pos, map.uv_size, &tex);
            let mut out = Grid {
                w: 60,
                px: vec![[0.0; 4]; 60 * 30],
            };
            let clip = [20, 6, 60, 30];
            let drew = match aligned {
                true => blur_aligned(&cx, &tex, &map, dir, &taps, window, &mut out, clip),
                false => {
                    let weight = |k: i32| taps[(k + r) as usize];
                    blur_sampled(
                        &cx,
                        &tex,
                        &LINEAR_CLAMP,
                        &map,
                        dir,
                        r,
                        weight,
                        window,
                        &mut out,
                        clip,
                    );
                    true
                }
            };
            drew.then_some(out.px)
        };
        let on_texels = [4.0 / tw as f32, 3.0 / th as f32];
        for dir in [[1.0 / tw as f32, 0.0], [0.0, 1.0 / th as f32]] {
            let fast = draw(on_texels, dir, true).expect("a pass on texel centers is aligned");
            let slow = draw(on_texels, dir, false).unwrap();
            let worst = fast
                .iter()
                .zip(&slow)
                .flat_map(|(a, b)| (0..4).map(move |c| (a[c] - b[c]).abs()))
                .fold(0.0f32, f32::max);
            assert!(worst < 1e-5, "{dir:?}: off by {worst}");
            assert!(slow.iter().any(|p| p[3] > 0.0), "the tile was drawn");
        }
        let between = [4.5 / tw as f32, 3.0 / th as f32];
        assert!(
            draw(between, [1.0 / tw as f32, 0.0], true).is_none(),
            "a pass between texel centers samples"
        );
        assert!(
            draw(on_texels, [2.0 / tw as f32, 0.0], true).is_none(),
            "a pass two texels a tap samples"
        );
    }

    #[test]
    fn only_pixels_whose_centers_are_inside_the_quad_are_covered() {
        let span = |lo: f32, extent: f32| {
            let r = centers([lo, 0.0], [extent, 1.0], Place::IDENTITY, 1.0);
            to_pixels(r, 100, 100).map_or((0, 0), |p| (p[0], p[2]))
        };
        assert_eq!(span(4.6, 6.0), (5, 11));
        assert_eq!(span(4.5, 6.0), (4, 10));
        assert_eq!(span(-3.0, 5.0), (0, 2));
        assert_eq!(span(98.0, 10.0), (98, 100));
        assert_eq!(span(4.1, 0.2), (0, 0), "no center inside: nothing");
    }
}
