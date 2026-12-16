//! Paint primitives and their GPU instance layouts.
//!
//! A [`Primitive`] is the renderer-facing *description* of something to draw —
//! high-level Viso geometry (a rounded rect, a glyph run, …), independent of any
//! backend. Each primitive lowers to one `#[derive(GpuPod)]` instance
//! struct whose `#[repr(C)]` layout the backend uploads directly.
//!
//! The instance struct's field names and formats are a three-way contract:
//! - the **shader** (D layer) declares them as an `InstanceSchema`,
//! - `#[derive(GpuPod)]` records the real byte offsets (B layer),
//! - the headless rasterizer reads fields by that name (C layer).
//!
//! `create_pipeline` validates the derived layout against the schema, so a
//! mismatch is caught at pipeline-registration time.

use std::sync::Arc;

use crate::blend::Blend;
use crate::color_effect::{ColorEffect, ColorOp};
use viso_gpu::{AddressMode, FilterMode, GpuPod, PROGRAM_TEXTURES, SamplerDesc, TextureId};
use viso_math::{Affine2, ExtendMode, InterpolationSpace, Mat2, Vec2};

// The Quad/Image/Mesh field contracts (`quad_schema`/`image_schema`/
// `mesh_schema`) live with the hand-written MSL in `viso-shader` (layer D);
// re-export them here so the instance structs and their schemas stay visibly
// paired at the primitive definition.
pub use viso_shader::{
    advanced_blend_schema, analytic_capsule_schema, analytic_ellipse_schema, analytic_line_schema,
    analytic_rrect_schema, analytic_shadow_schema, color_transform_schema, glyphrun_schema,
    gradient_schema, image_schema, mesh_schema, projected_schema, quad_schema,
};

/// Geometry is owned by `viso-math`: a [`Rect`] is an axis-aligned rectangle
/// and a [`Point`] a position, both in points, top-left origin, in the
/// space of the primitive's transform root. Every length a primitive carries
/// (radii, widths, offsets, blur sigmas) is in points too; the renderer maps a
/// point to `scale` texels, the device scale given to
/// [`Renderer::set_surface_size`](crate::Renderer::set_surface_size).
pub use viso_math::{Point, Rect};

/// A straight-alpha (non-premultiplied) linear RGBA color — the wire shape a
/// primitive carries. The backend premultiplies at the point of blend; keeping
/// the public type straight matches how authors reason about a color
/// independent of its opacity. This is the canonical straight-linear color
/// defined in `viso-math`; the renderer exposes it under its historical name.
pub use viso_math::LinearStraight as Rgba;

/// A border stroke drawn inside a quad's edge.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Border {
    /// Stroke width in points (0 = no border).
    pub width: f32,
    /// Stroke color.
    pub color: Rgba,
}

impl Border {
    /// No border.
    pub const NONE: Border = Border {
        width: 0.0,
        color: Rgba::TRANSPARENT,
    };
}

/// A rounded, optionally bordered, axis-aligned rectangle.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Quad {
    /// The rectangle, in points.
    pub rect: Rect,
    /// Fill color.
    pub color: Rgba,
    /// Corner radius in points (0 = sharp corners).
    pub radius: f32,
    /// Border stroke.
    pub border: Border,
}

impl Quad {
    /// Lower this quad to its GPU instance.
    pub fn to_instance(&self) -> QuadInstance {
        QuadInstance {
            rect_pos: [self.rect.x, self.rect.y],
            rect_size: [self.rect.w, self.rect.h],
            color: [self.color.r, self.color.g, self.color.b, self.color.a],
            radius: self.radius,
            border_width: self.border.width,
            border_color: [
                self.border.color.r,
                self.border.color.g,
                self.border.color.b,
                self.border.color.a,
            ],
        }
    }
}

/// Many [`Quad`]s drawn as one: a shared list of quads, placed like a
/// [`Mesh`] (each rect scaled on each axis, then shifted; radii and borders
/// as they are). A field of particles, a scatter plot's points, a grid of
/// cells rebuilt every frame: one entry for the renderer to diff, key and
/// damage, its quads written straight into the quad pipeline's instances.
///
/// The quads draw in their order, over each other; a group opacity over a
/// batch is drawn through a layer, never pushed into its quads.
#[derive(Debug, Clone)]
pub struct QuadBatch {
    /// The quads, shared: a batch moved or drawn again holds the same list.
    pub quads: Arc<[Quad]>,
    /// Where the quads' rects go when drawn.
    pub place: MeshPlace,
}

impl QuadBatch {
    /// `quads` drawn where their rects say.
    pub fn new(quads: impl Into<Arc<[Quad]>>) -> QuadBatch {
        QuadBatch {
            quads: quads.into(),
            place: MeshPlace::IDENTITY,
        }
    }

    /// The batch drawn with its rects mapped by `place` after its own.
    pub fn placed(mut self, place: MeshPlace) -> QuadBatch {
        self.place = self.place.then(place);
        self
    }

    /// Quad `quad` as drawn: its rect placed, its corners rounded by the
    /// lesser scale.
    #[inline]
    pub fn placed_quad(&self, quad: &Quad) -> Quad {
        let p = self.place;
        let [x, y] = p.apply([quad.rect.x, quad.rect.y]);
        Quad {
            rect: Rect {
                x,
                y,
                w: quad.rect.w * p.scale[0],
                h: quad.rect.h * p.scale[1],
            },
            // The corners round by the lesser scale, which keeps them in the
            // rect however it stretches.
            radius: quad.radius * p.scale[0].abs().min(p.scale[1].abs()),
            ..*quad
        }
    }

    /// What the placed quads cover, or `None` for an empty batch: what their
    /// rects cover, placed, as a placing scales and shifts.
    pub fn bounds(&self) -> Option<Rect> {
        if self.quads.is_empty() {
            return None;
        }
        // The least of each rect's left, top, and of its right and bottom
        // negated, four lanes kept together.
        let mut least = [f32::INFINITY; 4];
        for q in self.quads.iter() {
            let r = q.rect;
            let (x0, x1) = (r.x.min(r.x + r.w), r.x.max(r.x + r.w));
            let (y0, y1) = (r.y.min(r.y + r.h), r.y.max(r.y + r.h));
            for (l, v) in least.iter_mut().zip([x0, y0, -x1, -y1]) {
                *l = l.min(v);
            }
        }
        let p = self.place;
        let [ax, ay] = p.apply([least[0], least[1]]);
        let [bx, by] = p.apply([-least[2], -least[3]]);
        let (x0, x1) = (ax.min(bx), ax.max(bx));
        let (y0, y1) = (ay.min(by), ay.max(by));
        Some(Rect {
            x: x0,
            y: y0,
            w: x1 - x0,
            h: y1 - y0,
        })
    }
}

/// Two batches are equal when they draw the same quads at the same place:
/// the same shared list, without a look at a quad, or equal lists.
impl PartialEq for QuadBatch {
    fn eq(&self, other: &QuadBatch) -> bool {
        self.place == other.place
            && (Arc::ptr_eq(&self.quads, &other.quads) || self.quads[..] == other.quads[..])
    }
}

/// How a box's corners curve within their radius: the superellipse
/// `x^n + y^n = 1` with `n = 2^|k|` from the corner's two ends, a negative
/// `k` turning it inside out to the concave curve. Its value is `k`, held to
/// `-8..=8`, where the curve is within a hair of a square corner or notch.
///
/// `ROUND` is a quarter ellipse, `SQUIRCLE` the smooth corner of a
/// squircle, `BEVEL` a straight cut, `SCOOP` a concave quarter ellipse; a
/// shape's curve meets the sides where a round corner's would.
///
/// `SMOOTH` is not a superellipse: its curve reaches further along the
/// sides than its radius and crosses the diagonal where the round corner of
/// that radius does ([`SmoothCorner`](crate::SmoothCorner)). Its
/// parameter is 16, past every superellipse's, which is how the shaders
/// tell it.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct CornerShape(f32);

impl CornerShape {
    /// The most `k` holds: the curve is then within 0.3% of the radius of a
    /// square corner.
    const MOST: f32 = 8.0;

    /// The parameter [`SMOOTH`](Self::SMOOTH) carries; a shader
    /// reads a parameter past `8.5` as it.
    const SMOOTH_K: f32 = 16.0;

    /// A corner whose curvature, and the rate it changes at, are nothing
    /// where it meets the sides; as large to the eye as a round one of its
    /// radius, its turn spread further along the sides.
    pub const SMOOTH: CornerShape = CornerShape(Self::SMOOTH_K);

    /// A quarter ellipse.
    pub const ROUND: CornerShape = CornerShape(1.0);
    /// A curve flatter at its ends than a round corner's, its curvature
    /// continuous where it meets the sides.
    pub const SQUIRCLE: CornerShape = CornerShape(2.0);
    /// A straight cut across the corner.
    pub const BEVEL: CornerShape = CornerShape(0.0);
    /// A concave quarter ellipse.
    pub const SCOOP: CornerShape = CornerShape(-1.0);
    /// A square corner, its radius ignored.
    pub const SQUARE: CornerShape = CornerShape(8.0);
    /// A square notch cut out of the corner.
    pub const NOTCH: CornerShape = CornerShape(-8.0);

    /// The superellipse of parameter `k`: 1 is round, larger squarer, 0 a
    /// bevel, negative concave; infinite values are the square and the
    /// notch, a NaN round.
    pub fn superellipse(k: f32) -> CornerShape {
        if k.is_nan() {
            return CornerShape::ROUND;
        }
        CornerShape(k.clamp(-Self::MOST, Self::MOST))
    }

    /// Its parameter `k`; 16 for the smooth corner.
    pub fn k(self) -> f32 {
        self.0
    }

    /// Whether it is a quarter ellipse, the shape the fast paths draw.
    pub fn is_round(self) -> bool {
        self.0 == 1.0
    }

    /// Whether it is the smooth corner.
    pub fn is_smooth(self) -> bool {
        self.0 == Self::SMOOTH_K
    }

    /// The radius, as a share of a corner's, of the round corner coming as
    /// close to the box's corner along its diagonal: what a blurred shadow
    /// of it draws as. The smooth corner crosses it where the round one
    /// does.
    pub fn round_equivalent(self) -> f32 {
        if self.is_smooth() {
            return 1.0;
        }
        let n = self.0.abs().exp2();
        let half = 0.5f32.powf(1.0 / n);
        // Where the curve crosses the diagonal, as a share of the radius in
        // from the box's corner on each axis.
        let gap = if self.0 < 0.0 { half } else { 1.0 - half };
        gap / (1.0 - std::f32::consts::FRAC_1_SQRT_2)
    }
}

impl Default for CornerShape {
    fn default() -> Self {
        CornerShape::ROUND
    }
}

/// Per-corner radii for an [`AnalyticRRect`], in points, and the shape
/// their curves take. Order follows the fill's quadrant test: `left_top`,
/// `right_top`, `right_bottom`, `left_bottom`. A corner radius of `0` is a
/// sharp corner. Oversized radii are scaled to fit by
/// [`Corners::normalized`] during lowering; the SDF additionally clamps each
/// corner as a final safety net.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Corners {
    /// Top-left corner radius.
    pub left_top: f32,
    /// Top-right corner radius.
    pub right_top: f32,
    /// Bottom-right corner radius.
    pub right_bottom: f32,
    /// Bottom-left corner radius.
    pub left_bottom: f32,
    /// The curve every corner takes.
    pub shape: CornerShape,
}

impl Corners {
    /// Sharp corners on all four sides.
    pub const SHARP: Corners = Corners {
        left_top: 0.0,
        right_top: 0.0,
        right_bottom: 0.0,
        left_bottom: 0.0,
        shape: CornerShape::ROUND,
    };

    /// The same round radius on every corner.
    pub const fn uniform(r: f32) -> Corners {
        Corners {
            left_top: r,
            right_top: r,
            right_bottom: r,
            left_bottom: r,
            shape: CornerShape::ROUND,
        }
    }

    /// The same radii, their curves `shape`.
    pub const fn shaped(self, shape: CornerShape) -> Corners {
        Corners { shape, ..self }
    }

    /// Each corner's radius by `f`, in `left_top`, `right_top`,
    /// `right_bottom`, `left_bottom` order: their curves keep their shape.
    #[inline]
    pub fn map(self, mut f: impl FnMut(f32) -> f32) -> Corners {
        Corners {
            left_top: f(self.left_top),
            right_top: f(self.right_top),
            right_bottom: f(self.right_bottom),
            left_bottom: f(self.left_bottom),
            shape: self.shape,
        }
    }

    /// The radii as an array, `left_top` first, clockwise.
    #[inline]
    pub const fn radii(self) -> [f32; 4] {
        [
            self.left_top,
            self.right_top,
            self.right_bottom,
            self.left_bottom,
        ]
    }

    /// Corners of the radii `r`, `left_top` first, clockwise, their curves
    /// round.
    #[inline]
    pub const fn of(r: [f32; 4]) -> Corners {
        Corners {
            left_top: r[0],
            right_top: r[1],
            right_bottom: r[2],
            left_bottom: r[3],
            shape: CornerShape::ROUND,
        }
    }

    /// Scale these radii to fit a `width`×`height` box, following the
    /// overlapping-curves rule (CSS Backgrounds 3 §5.5): when two radii sharing
    /// an edge sum to more than that edge's length, every radius shrinks by the *single*
    /// smallest edge ratio, so the shape stays proportional instead of each
    /// corner clamping independently and distorting. Negative inputs floor to
    /// `0`. Widgets pass their authored radii straight through — the normalize
    /// lives here, once, so no caller self-clamps.
    pub fn normalized(self, width: f32, height: f32) -> Corners {
        let r = [
            self.left_top.max(0.0),
            self.right_top.max(0.0),
            self.right_bottom.max(0.0),
            self.left_bottom.max(0.0),
        ];
        // Each edge's two adjacent radii must fit within its length.
        let edge_ratio = |sum: f32, len: f32| if sum > len { len / sum } else { 1.0 };
        let scale = edge_ratio(r[0] + r[1], width) // top
            .min(edge_ratio(r[3] + r[2], width)) // bottom
            .min(edge_ratio(r[0] + r[3], height)) // left
            .min(edge_ratio(r[1] + r[2], height)); // right
        Corners {
            left_top: r[0] * scale,
            right_top: r[1] * scale,
            right_bottom: r[2] * scale,
            left_bottom: r[3] * scale,
            shape: self.shape,
        }
    }

    /// The round corners coming as close to the box's corners as these do,
    /// each radius scaled by its shape's
    /// [`round_equivalent`](CornerShape::round_equivalent): what a shape
    /// drawn blurred, or by a surface that only rounds, draws with.
    pub fn rounded(self) -> Corners {
        if self.shape.is_round() {
            return self;
        }
        let k = self.shape.round_equivalent();
        Corners {
            left_top: self.left_top * k,
            right_top: self.right_top * k,
            right_bottom: self.right_bottom * k,
            left_bottom: self.left_bottom * k,
            shape: CornerShape::ROUND,
        }
    }

    /// Whether every corner is sharp.
    pub fn is_sharp(self) -> bool {
        self.left_top <= 0.0
            && self.right_top <= 0.0
            && self.right_bottom <= 0.0
            && self.left_bottom <= 0.0
    }

    /// Whether the point `(x, y)` lies in `rect` with these corners, as
    /// they are drawn: each as far round as twice its radius, up to half
    /// the shorter side.
    pub fn contains(self, rect: Rect, x: f32, y: f32) -> bool {
        if !rect.contains(x, y) {
            return false;
        }
        let (hx, hy) = (rect.w * 0.5, rect.h * 0.5);
        let (dx, dy) = (x - (rect.x + hx), y - (rect.y + hy));
        let r = match (dx < 0.0, dy < 0.0) {
            (true, true) => self.left_top,
            (false, true) => self.right_top,
            (false, false) => self.right_bottom,
            (true, false) => self.left_bottom,
        };
        let k = (2.0 * r).min(hx.min(hy));
        if k <= 0.0 {
            return true;
        }
        if self.shape.is_smooth() {
            // Its curve fills the square of its reach.
            let corner = crate::SmoothCorner::of(k, [hx, hy]);
            let l = corner.reach;
            let q = [(dx.abs() - (hx - l)) / l, (dy.abs() - (hy - l)) / l];
            return q[0] <= 0.0 || q[1] <= 0.0 || corner.holds(q);
        }
        // How far into the corner's square, in its sides, from its inner
        // corner.
        let qx = (dx.abs() - (hx - k)) / k;
        let qy = (dy.abs() - (hy - k)) / k;
        if qx <= 0.0 || qy <= 0.0 {
            return true;
        }
        let s = self.shape.k();
        let n = s.abs().exp2();
        if s < 0.0 {
            // A concave corner keeps what lies outside the convex curve
            // about the box's corner.
            (1.0 - qx).powf(n) + (1.0 - qy).powf(n) >= 1.0
        } else {
            qx.powf(n) + qy.powf(n) <= 1.0
        }
    }

    /// The radii in shader order: left-top, right-top, right-bottom,
    /// left-bottom.
    pub fn to_array(self) -> [f32; 4] {
        [
            self.left_top,
            self.right_top,
            self.right_bottom,
            self.left_bottom,
        ]
    }
}

/// A rounded rectangle a draw is masked to: what lies outside it is not
/// drawn, its edge antialiased over a device pixel.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct RoundMask {
    /// The mask's box, in points.
    pub rect: Rect,
    /// Its corner radii, normalized to `rect` as they lower.
    pub radius: Corners,
}

/// An analytic rounded rectangle with an independent radius per corner.
///
/// Unlike [`Quad`]'s single scalar radius, each corner rounds by its own amount,
/// evaluated by a per-corner rounded-box SDF (no tessellation). Degenerates to a
/// plain filled rectangle when all radii and the border are `0`.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct AnalyticRRect {
    /// The rectangle, in points.
    pub rect: Rect,
    /// Fill color.
    pub color: Rgba,
    /// Per-corner radii in pixels.
    pub radius: Corners,
    /// Border stroke.
    pub border: Border,
}

impl AnalyticRRect {
    /// Lower this rounded rect to its GPU instance. Per-corner radii are
    /// normalized to the rect so oversized authored radii scale down
    /// proportionally rather than distorting corner by corner.
    pub fn to_instance(&self) -> AnalyticRRectInstance {
        let radius = self.radius.normalized(self.rect.w, self.rect.h);
        AnalyticRRectInstance {
            rect_pos: [self.rect.x, self.rect.y],
            rect_size: [self.rect.w, self.rect.h],
            color: [self.color.r, self.color.g, self.color.b, self.color.a],
            radius: [
                radius.left_top,
                radius.right_top,
                radius.right_bottom,
                radius.left_bottom,
            ],
            border_width: self.border.width,
            border_color: [
                self.border.color.r,
                self.border.color.g,
                self.border.color.b,
                self.border.color.a,
            ],
            shape: radius.shape.k(),
        }
    }
}

/// An analytic axis-aligned ellipse (a circle when the rect is square).
///
/// The ellipse radii are the rect's half-extents, so no radius field is carried;
/// the fill is a scaled-circle SDF (no tessellation). Supports an inner border.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct AnalyticEllipse {
    /// The bounding rectangle, in points. The ellipse touches its edges.
    pub rect: Rect,
    /// Fill color.
    pub color: Rgba,
    /// Border stroke.
    pub border: Border,
}

impl AnalyticEllipse {
    /// Lower this ellipse to its GPU instance.
    pub fn to_instance(&self) -> AnalyticEllipseInstance {
        AnalyticEllipseInstance {
            rect_pos: [self.rect.x, self.rect.y],
            rect_size: [self.rect.w, self.rect.h],
            color: [self.color.r, self.color.g, self.color.b, self.color.a],
            border_width: self.border.width,
            border_color: [
                self.border.color.r,
                self.border.color.g,
                self.border.color.b,
                self.border.color.a,
            ],
        }
    }
}

/// An analytic capsule/stadium: a rounded box whose corner radius is the smaller
/// half-extent.
///
/// The short axis is fully rounded and the long axis stays straight; a square
/// rect degenerates to a circle. Like [`AnalyticEllipse`] the shape carries no
/// radius field — the corner radius is derived in the shader as the smaller
/// half-extent — so its instance layout is byte-identical to the ellipse's. The
/// fill is a capsule SDF (no tessellation). Supports an inner border.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct AnalyticCapsule {
    /// The bounding rectangle, in points. The capsule touches its edges.
    pub rect: Rect,
    /// Fill color.
    pub color: Rgba,
    /// Border stroke.
    pub border: Border,
}

impl AnalyticCapsule {
    /// Lower this capsule to its GPU instance.
    pub fn to_instance(&self) -> AnalyticCapsuleInstance {
        AnalyticCapsuleInstance {
            rect_pos: [self.rect.x, self.rect.y],
            rect_size: [self.rect.w, self.rect.h],
            color: [self.color.r, self.color.g, self.color.b, self.color.a],
            border_width: self.border.width,
            border_color: [
                self.border.color.r,
                self.border.color.g,
                self.border.color.b,
                self.border.color.a,
            ],
        }
    }
}

/// The silhouette an [`AnalyticShadow`] casts, selecting the SDF the fast lane
/// evaluates its Gaussian coverage against.
///
/// Every requested shadow shape folds onto one of three distance functions, matching
/// the shader/headless `shape` discriminator: a rounded box subsumes `Rect`
/// (radius 0) and `RRect` (per-corner radii); an ellipse subsumes `Circle` and
/// `Ellipse`; a capsule is a rounded box whose radius is the smaller half-extent.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ShadowShape {
    /// A (optionally per-corner-rounded) box — covers `Rect` and `RRect`.
    RoundedBox,
    /// An axis-aligned ellipse — covers `Circle` and `Ellipse`.
    Ellipse,
    /// A capsule/stadium — corner radius is the smaller half-extent.
    Capsule,
}

impl ShadowShape {
    /// The `u32` this silhouette maps to (matches the analytic shader/headless
    /// `shadow_sdf` dispatch: 0=rounded box, 1=ellipse, 2=capsule).
    const fn as_u32(self) -> u32 {
        match self {
            ShadowShape::RoundedBox => 0,
            ShadowShape::Ellipse => 1,
            ShadowShape::Capsule => 2,
        }
    }
}

/// A soft drop shadow for an analytic shape, drawn by the shadow fast lane: one extra
/// instanced quad under the shape whose coverage is a closed-form Gaussian ramp
/// over the shape's signed distance — no blur target, no offscreen composite.
///
/// The shadow silhouette is `rect` grown by `spread` and shaped by `shape`
/// (rounded box / ellipse / capsule), blurred with standard deviation `sigma`
/// (blur-radius semantic) and displaced by `offset`. `radius` is the
/// per-corner rounding used only when `shape` is [`ShadowShape::RoundedBox`].
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct AnalyticShadow {
    /// The source shape's rectangle, in points (before spread/offset).
    pub rect: Rect,
    /// Shadow color (straight linear RGBA; `a` scales the whole ramp).
    pub color: Rgba,
    /// Per-corner radii in pixels, used only for [`ShadowShape::RoundedBox`].
    pub radius: Corners,
    /// Shadow displacement in points.
    pub offset: [f32; 2],
    /// Blur standard deviation in pixels (blur-radius semantic).
    pub sigma: f32,
    /// Silhouette grow (`+`) / shrink (`-`) in pixels applied before the blur.
    pub spread: f32,
    /// Which silhouette the shadow casts.
    pub shape: ShadowShape,
    /// `false` for an outer drop shadow (fills the silhouette, fades outward);
    /// `true` for an inner shadow (darkens the interior near the edge, fading
    /// toward the center) — the analytic inner-shadow lane, no mask/blur target.
    pub inner: bool,
}

impl AnalyticShadow {
    /// Lower this shadow to its GPU instance. Per-corner radii are normalized to
    /// the rect exactly as [`AnalyticRRect::to_instance`], so oversized
    /// authored radii scale down proportionally; `offset`/`sigma`/`spread`/`shape`
    /// pass through unchanged.
    pub fn to_instance(&self) -> ShadowInstance {
        // A blur hides a shape's curve: a round corner as close to the box's
        // corner stands in for it.
        let radius = self.radius.rounded().normalized(self.rect.w, self.rect.h);
        ShadowInstance {
            rect_pos: [self.rect.x, self.rect.y],
            rect_size: [self.rect.w, self.rect.h],
            color: [self.color.r, self.color.g, self.color.b, self.color.a],
            radius: [
                radius.left_top,
                radius.right_top,
                radius.right_bottom,
                radius.left_bottom,
            ],
            offset: self.offset,
            sigma: self.sigma,
            spread: self.spread,
            shape: self.shape.as_u32(),
            inner: self.inner as u32,
        }
    }
}

/// An analytic stroked line segment defined by its two endpoints.
///
/// The stroke is centered on the `p0`→`p1` segment with the given `width`; the
/// endpoints are shaped by `cap` and (for future multi-segment use, and to keep
/// the round-endpoint semantics consistent) `join`/`miter_limit`. The fill is a
/// segment SDF evaluated per pixel in the shader (no tessellation), with an
/// optional inner border. Unlike the rect-based analytic families this needs its
/// own [`AnalyticLineInstance`] layout — it is defined by endpoints, not an
/// axis-aligned rect.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct AnalyticLine {
    /// Segment start, in points.
    pub p0: Point,
    /// Segment end, in points.
    pub p1: Point,
    /// Stroke width in points (centered on the segment).
    pub width: f32,
    /// Fill color.
    pub color: Rgba,
    /// End-cap shape.
    pub cap: LineCap,
    /// Corner join shape (for multi-segment / round-endpoint consistency).
    pub join: LineJoin,
    /// Miter length limit as a multiple of the half-width, before a miter join
    /// degenerates to a bevel.
    pub miter_limit: f32,
    /// Border stroke.
    pub border: Border,
}

impl AnalyticLine {
    /// How far past the box over its endpoints the line paints, on every
    /// side: its half-width and border, a square cap's corner reaching a
    /// half-width along the segment and across it.
    pub fn reach(&self) -> f32 {
        let half = 0.5 * self.width;
        let cap = match self.cap {
            LineCap::Square => half * core::f32::consts::SQRT_2,
            LineCap::Butt | LineCap::Round => half,
        };
        cap + self.border.width
    }

    /// Lower this line to its GPU instance.
    pub fn to_instance(&self) -> AnalyticLineInstance {
        AnalyticLineInstance {
            p0: [self.p0.x, self.p0.y],
            p1: [self.p1.x, self.p1.y],
            width: self.width,
            color: [self.color.r, self.color.g, self.color.b, self.color.a],
            cap: self.cap.as_u32(),
            join: self.join.as_u32(),
            miter_limit: self.miter_limit,
            border_width: self.border.width,
            border_color: [
                self.border.color.r,
                self.border.color.g,
                self.border.color.b,
                self.border.color.a,
            ],
        }
    }
}

/// Which gradient parameterization a [`Gradient`] uses.
///
/// The `u32` codes are the wire contract shared by the shader, the derived
/// instance layout, and the headless fill (0=linear, 1=radial, 2=sweep). Each
/// reuses the instance's `p0`/`p1` pair differently — see [`Gradient`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum GradientKind {
    /// A linear gradient: `t` is the projection of the sample point onto the
    /// `p0`→`p1` axis (`0` at `p0`, `1` at `p1`).
    Linear,
    /// A radial gradient centered at `p0` with radius `p1.x`: `t` is the
    /// distance from the center over the radius. A [`GradientPaint`]'s
    /// [`RadialShape`] starts it from a second circle and draws its circles
    /// out to ellipses.
    Radial,
    /// A sweep (angular/conic) gradient centered at `p0` starting at angle
    /// `p1.x` (radians): `t` is the normalized turn `[0, 1)` around the center.
    Sweep,
}

impl GradientKind {
    /// The `u32` the [`GradientInstance`] carries (0=linear, 1=radial,
    /// 2=sweep) — the shader/headless dispatch code.
    pub(crate) const fn as_u32(self) -> u32 {
        match self {
            GradientKind::Linear => 0,
            GradientKind::Radial => 1,
            GradientKind::Sweep => 2,
        }
    }
}

/// One color stop of a [`Gradient`]: a fill color at a normalized position
/// along the ramp.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct GradientStop {
    /// Position along the ramp in `[0, 1]` (`0` = start, `1` = end).
    pub offset: f32,
    /// Straight linear RGBA color at this position.
    pub color: Rgba,
}

/// A gradient fill over an axis-aligned rectangle.
///
/// The fill covers `rect`; the color at each pixel comes from evaluating the
/// gradient parameter `t` (per [`GradientKind`]), applying `extend` for `t`
/// outside `[0, 1]`, then looking up the ramp defined by `stops` interpolated
/// in `interp` space. `p0`/`p1` are in the same point space as `rect`
/// and are reused by kind:
///
/// - **linear**: `p0`→`p1` is the gradient axis.
/// - **radial**: `p0` is the center, `p1.x` the radius (`p1.y` unused).
/// - **sweep**: `p0` is the center, `p1.x` the start angle in radians
///   (`p1.y` unused).
///
/// The instance is *not* finalized here: the ramp's storage (an inline 2-stop
/// pair vs. a baked LUT row) is decided during lowering, so [`to_instance`]
/// takes the resolved `lut_v`/`use_lut` the renderer computes after allocating
/// the LUT atlas row.
///
/// [`to_instance`]: Gradient::to_instance
#[derive(Debug, Clone, PartialEq)]
pub struct Gradient {
    /// The filled rectangle, in points.
    pub rect: Rect,
    /// Which parameterization (linear/radial/sweep).
    pub kind: GradientKind,
    /// How the ramp extends for `t` outside `[0, 1]`.
    pub extend: ExtendMode,
    /// Gradient origin (linear start / radial center / sweep center).
    pub p0: Point,
    /// Kind-dependent second parameter: linear end / `(radius, _)` /
    /// `(start_angle, _)`.
    pub p1: Point,
    /// The color stops, ordered by ascending `offset`. Two stops lower to an
    /// inline instance pair; three or more bake a LUT row.
    pub stops: Vec<GradientStop>,
    /// The color space the stops are interpolated in — an explicit
    /// choice, never inferred from the target format.
    pub interp: InterpolationSpace,
    /// A rounded box the fill is masked to (a rounded box's background
    /// layer), antialiased; `None` fills the whole rect.
    pub mask: Option<RoundMask>,
}

impl Gradient {
    /// Lower this gradient to its GPU instance, given the ramp storage the
    /// renderer resolved during lowering.
    ///
    /// `use_lut` is `1` when the ramp is baked into the LUT atlas (three or more
    /// stops, or a non-linear interpolation space) and `lut_v` is that row's
    /// texture-`v`; `use_lut` is `0` for the inline two-stop fast path, where
    /// `color0`/`color1` carry the two stops **premultiplied** (the shader and
    /// headless fill sample premultiplied and blend without a branch) and
    /// `lut_v` is unused. The single-stop and empty cases are normalized by the
    /// caller before reaching here.
    pub fn to_instance(&self, lut_v: f32, use_lut: bool) -> GradientInstance {
        // Inline path carries the two end stops premultiplied; the LUT path
        // leaves them zeroed (the shader ignores them when use_lut != 0).
        let (color0, color1) = if use_lut {
            ([0.0; 4], [0.0; 4])
        } else {
            let c0 = self
                .stops
                .first()
                .map(|s| s.color)
                .unwrap_or(Rgba::TRANSPARENT);
            let c1 = self
                .stops
                .last()
                .map(|s| s.color)
                .unwrap_or(Rgba::TRANSPARENT);
            let p0 = c0.premultiply();
            let p1 = c1.premultiply();
            ([p0.r, p0.g, p0.b, p0.a], [p1.r, p1.g, p1.b, p1.a])
        };
        let (mask, mask_radius, mask_shape) = match self.mask {
            Some(mask) if !mask.radius.is_sharp() => {
                let rect = mask.rect;
                (
                    [rect.x, rect.y, rect.w, rect.h],
                    mask.radius.normalized(rect.w, rect.h).to_array(),
                    mask.radius.shape.k(),
                )
            }
            _ => ([0.0; 4], [0.0; 4], 1.0),
        };
        let (points, frame) = match self.kind {
            GradientKind::Radial => radial_lanes(self.p0, self.p1.x, None),
            _ => ([self.p0.x, self.p0.y, self.p1.x, self.p1.y], [0.0; 4]),
        };
        GradientInstance {
            rect: [self.rect.x, self.rect.y, self.rect.w, self.rect.h],
            kind: self.kind.as_u32(),
            extend: extend_as_u32(self.extend),
            points,
            lut_v,
            use_lut: use_lut as u32,
            color0,
            color1,
            mask,
            mask_radius,
            cover: [0.0; 4],
            mask_shape,
            frame,
        }
    }
}

/// The `u32` an [`ExtendMode`] maps to in the [`GradientInstance`] wire contract
/// (0=clamp, 1=repeat, 2=mirror) — the shader/headless dispatch code.
pub(crate) const fn extend_as_u32(mode: ExtendMode) -> u32 {
    match mode {
        ExtendMode::Clamp => 0,
        ExtendMode::Repeat => 1,
        ExtendMode::Mirror => 2,
    }
}

/// How a layer's plane is seen ([`Primitive::Project`]): where the
/// homography takes each point of what the layer drew, in the coordinates
/// its content is drawn in.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Projection {
    /// Where each point of the layer lands.
    pub homography: viso_math::Homography,
    /// Whether the plane shows nothing while turned to show its back.
    pub hide_back: bool,
}

impl Projection {
    /// Whether the plane shows anything: every corner of `rect` in front of
    /// the eye, and its face, unless it shows its back too, turned toward it.
    pub fn shows(&self, rect: Rect) -> bool {
        self.homography.bounds(rect).is_some()
            && !(self.hide_back && self.homography.determinant() < 0.0)
    }
}

/// A clip/compositing layer pushed by [`Primitive::Layer`].
///
/// Every following primitive is constrained to `clip` until the matching
/// [`Primitive::LayerEnd`]. `opacity` selects how the layer reaches the screen:
///
/// - `opacity == 1.0`: the layer is a plain rectangular clip container — the
///   subtree draws directly into the current target, bounded by an in-pass
///   hardware scissor. Nested layers intersect their clips.
/// - `opacity < 1.0`: the `Layer..LayerEnd` subtree is rendered into an
///   offscreen texture sized to `clip`, then composited back into the current
///   target as a single textured quad modulated by `opacity`. This makes a
///   whole layer uniformly translucent without double-blending its overlapping
///   contents, at the cost of one offscreen pass per translucent layer.
///
/// `blur_sigma` optionally Gaussian-blurs the layer's own content:
///
/// - `blur_sigma == 0.0` (default): no blur.
/// - `blur_sigma > 0.0`: forces an offscreen pass even at `opacity == 1.0`, and
///   the layer's content is Gaussian-blurred (a separable ladder inserted
///   between the offscreen render and the composite) before compositing.
///
/// `backdrop_sigma` instead blurs what is *behind* the layer (a frosted-glass
/// panel):
///
/// - `backdrop_sigma == 0.0` (default): no backdrop.
/// - `backdrop_sigma > 0.0`: the content already submitted behind this layer is
///   captured into its own render pass over the layer's clip (padded by the
///   blur reach), blurred, and composited under the layer's own content. The
///   capture is an explicit dependency on the producers of that content — never
///   a read of the target this layer draws into — so the layer itself need not
///   go offscreen. Panels that sit over the same backdrop and ask for the same
///   sigma share one capture, one blur ladder, and one set of composites.
///
/// Two backdrop requests are honoured only as far as they can produce a visible
/// difference, and are otherwise silently dropped:
///
/// - a sub-pixel `backdrop_sigma` (at or below the ladder's minimum) plans no
///   blur rung, so the capture would composite the content back unchanged;
/// - a backdrop on a layer nested inside a translucent or blurred layer. Such a
///   layer draws into its parent's offscreen texture, whose pass is closed
///   mid-walk, while a capture's region is only final once the walk ends and no
///   further panel can join its group. The clip and the layer's own content are
///   unaffected; only the frosted backdrop is omitted.
///
/// The offscreen pass is emitted before the main pass (see the render backend's
/// draw-list ordering) and cleared to transparent.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct LayerClip {
    /// The clip rectangle, in points. For a translucent layer this is
    /// also the offscreen texture's extent and world-space origin.
    pub clip: Rect,
    /// Layer opacity in `[0, 1]`. `1.0` clips in-pass; `< 1.0` triggers
    /// offscreen compositing at this opacity.
    pub opacity: f32,
    /// Gaussian blur sigma in points applied to the layer's own
    /// content. `0.0` (default) means no blur; `> 0.0` forces an offscreen pass
    /// even at `opacity == 1.0` and blurs the content before compositing.
    pub blur_sigma: f32,
    /// Gaussian blur sigma in points applied to the content *behind*
    /// this layer. `0.0` (default) means no backdrop; `> 0.0` captures the
    /// already-submitted content under `clip` into a dedicated pass, blurs it,
    /// and composites it beneath this layer's own content. Dropped for a
    /// sub-pixel sigma, or on a layer nested inside a translucent/blurred one.
    pub backdrop_sigma: f32,
}

/// Which realization draws a material surface.
///
/// Two lanes exist because they are good at opposite things, and neither one
/// dominates: the GPU lane is composable and identical everywhere, the native lane
/// is the platform's own material and therefore matches the platform exactly. The
/// choice is a *policy* over the trade-offs in [`MaterialLaneNeeds`], not a quality
/// ranking — see [`MaterialLane::select`].
///
/// This enum is the entire footprint the native lane has in the generic render IR.
/// No platform-private material API, identifier or appearance name appears here or
/// anywhere below it: the renderer reports the region and its generic parameters
/// ([`NativeMaterialRegion`]), and the platform layer maps that to whatever its own
/// material vocabulary calls for.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum MaterialLane {
    /// Viso draws the glass itself, through the material pipeline: one composite
    /// over a shared blurred backdrop capture.
    ///
    /// Composable (Viso content above *and* below the surface participates),
    /// frame-synchronous (it animates with everything else because it *is* a draw),
    /// and pixel-identical on every backend. Costs a backdrop capture and a blur
    /// ladder, shared across panels at the same sigma.
    #[default]
    Gpu,
    /// The platform draws the material behind the Viso surface; Viso reserves the
    /// region and composites over it.
    ///
    /// Matches the system exactly (including appearance changes and effects Viso
    /// does not implement) and costs Viso no capture, no blur and no composite —
    /// but the platform composites *behind* the whole Viso surface, so Viso content
    /// drawn below the surface cannot show through it, and the material animates on
    /// the system's schedule rather than the frame's.
    Native,
}

/// The trade-offs that pick a material lane. Every field is a property of the
/// *use site*, not of a platform, so the decision is portable: a backend that has no
/// native material simply never offers the native lane.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct MaterialLaneNeeds {
    /// The platform offers a native material at all. `false` on any backend without
    /// one, which forces the GPU lane regardless of everything else.
    pub native_available: bool,
    /// The surface must track the system's own material — a sidebar or titlebar that
    /// would look wrong if it did not change with the system appearance.
    pub system_integration: bool,
    /// Viso-drawn content sits *below* the surface and must show through it. A native
    /// material composites behind the whole Viso surface, so it cannot blur Viso
    /// content; this is the hard disqualifier.
    pub viso_content_below: bool,
    /// The surface's parameters animate per frame (a sigma or tint that moves with a
    /// gesture), which needs the material to be a draw in the frame.
    pub animated: bool,
    /// The surface must composite with Viso effects around it — a layer opacity, a
    /// color effect, or a blend mode applied over it.
    pub composability: bool,
}

impl MaterialLane {
    /// Pick a lane from the use site's needs.
    ///
    /// The precedence is deliberate, and it is *correctness before fidelity*: any
    /// requirement the native lane cannot meet rules it out, and only then does
    /// system integration pull toward it. That ordering means a wrong answer here
    /// degrades to "Viso drew the glass itself", never to "the panel does not
    /// composite correctly".
    ///
    /// Performance is not an input. The native lane is cheaper for Viso in every
    /// case it is eligible for, so it would never change an eligible answer, and
    /// treating it as a tiebreak would invite exactly the silent visual regression
    /// the precedence above exists to prevent.
    pub fn select(needs: MaterialLaneNeeds) -> Self {
        let disqualified = needs.viso_content_below || needs.animated || needs.composability;
        if needs.native_available && !disqualified && needs.system_integration {
            MaterialLane::Native
        } else {
            MaterialLane::Gpu
        }
    }
}

/// A region a [`MaterialLane::Native`] surface reserved for the platform's own
/// material, reported to the platform layer after a frame is uploaded.
///
/// Carries geometry plus the *generic* material parameters the surface authored —
/// never a platform material name. The platform layer owns the mapping from these
/// numbers to its own vocabulary, which is what keeps platform-private material APIs
/// out of the render IR; naming and per-platform semantics belong to
/// `Viso_Visual_Materials.md`.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct NativeMaterialRegion {
    /// The surface's rect in points, clipped to what was actually visible.
    pub rect: Rect,
    /// Per-corner mask radii in points, normalized against `rect` exactly
    /// as the GPU lane's mask is, so both lanes round identically.
    pub radius: [f32; 4],
    /// The blur sigma the surface authored, in points — a hint for how
    /// strong a native material to choose, not a kernel to run.
    pub sigma: f32,
    /// The fused color op the surface authored, for a platform that can tint its
    /// material. A platform that cannot simply ignores it.
    pub color: ColorOp,
    /// Grain amplitude the surface authored, in `[0, 1]`.
    pub noise: f32,
    /// Surface opacity in `[0, 1]`, with any enclosing layer opacity already folded
    /// in, so the platform does not have to reconstruct the layer stack.
    pub opacity: f32,
}

/// A frosted material surface: one leaf primitive for the whole material chain
/// `backdrop → blur → saturation/tint → optional noise → material mask →
/// border/highlight`.
///
/// This is a *leaf*, not a container. A frosted panel does not have to enclose its
/// content, and forcing it to would cost an offscreen pass it does not need: the
/// surface only reads what is behind it. Draw it, then draw the panel's content
/// over it like any other content.
///
/// Every stage reuses a frozen lower layer. The backdrop capture and its blur
/// ladder are exactly the ones [`LayerClip::backdrop_sigma`] uses — panels at the
/// same sigma over the same background join one capture and one ladder, so N panels
/// cost one capture, one ladder, and N composites rather than N of each. The tint
/// is a [`ColorOp`](crate::color_effect::ColorOp), the same fused 4×5 matrix + gamma
/// the color-effect chain produces, so saturation/tint/brightness are free here.
/// The mask is the same per-corner signed distance an [`AnalyticRRect`] uses, and
/// the border/highlight is drawn as an ordinary [`AnalyticRRect`] over the surface,
/// batching with every other rounded rect on screen.
///
/// `backdrop_sigma` at or below the ladder's minimum plans no blur rung, so no
/// capture is opened at all: the surface then contributes only its border, which is
/// the honest rendering of glass with nothing behind it to blur.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct FrostedMaterial {
    /// The surface's rect in points.
    pub rect: Rect,
    /// Per-corner mask radii in points (normalized against `rect`).
    pub radius: Corners,
    /// Gaussian blur sigma in points applied to the captured backdrop.
    /// At or below the ladder's minimum no capture is made.
    pub backdrop_sigma: f32,
    /// The fused color op applied to the blurred backdrop — saturation, tint,
    /// brightness and their kin, already multiplied down to one matrix plus gamma.
    /// [`ColorOp::IDENTITY`](crate::color_effect::ColorOp::IDENTITY) leaves it alone.
    pub color: ColorOp,
    /// Grain amplitude in `[0, 1]`; `0.0` = none. The grain is a hash of the integer
    /// device pixel, so a static surface renders identically every frame.
    pub noise: f32,
    /// Surface opacity in `[0, 1]`, applied to the finished composite.
    pub opacity: f32,
    /// The border/highlight ring, drawn as an analytic rounded rect over the
    /// surface. [`Border::NONE`] for none.
    pub border: Border,
    /// The rim's bend; [`Lens::NONE`] is flat glass.
    pub lens: Lens,
    /// The light the rim catches; [`Glint::NONE`] for none.
    pub glint: Glint,
    /// Acrylic's luminosity layer; [`Luminosity::NONE`] keeps the backdrop's.
    pub luminosity: Luminosity,
    /// A tint whose tone follows what lies behind: its hue kept, its light
    /// dark over a dark backdrop and light over a light one, laid over by
    /// its alpha after `color`. `None` for none.
    pub adaptive_tint: Option<Rgba>,
    /// A press's light inside it; `None` for none.
    pub glow: Option<Glow>,
    /// The shapes it is, melted into one, in place of its own rounded
    /// `rect`, which then is the box they lie in ([`GlassUnion::bounds`]).
    pub merged: Option<GlassUnion>,
    /// Which realization draws the surface. [`MaterialLane::Gpu`] by default —
    /// the portable answer; [`MaterialLane::Native`] reserves the region for the
    /// platform's own material instead of capturing and blurring a backdrop.
    pub lane: MaterialLane,
}

impl FrostedMaterial {
    /// Plain glass over `rect`: the given blur, no tint, no grain, fully opaque and
    /// unbordered.
    pub fn new(rect: Rect, radius: Corners, backdrop_sigma: f32) -> Self {
        Self {
            rect,
            radius,
            backdrop_sigma,
            color: ColorOp::IDENTITY,
            noise: 0.0,
            opacity: 1.0,
            border: Border::NONE,
            lens: Lens::NONE,
            glint: Glint::NONE,
            luminosity: Luminosity::NONE,
            adaptive_tint: None,
            glow: None,
            merged: None,
            lane: MaterialLane::Gpu,
        }
    }

    /// The sigma its backdrop blurs by: a surface that bends, glints or
    /// relights what lies behind it reads it even unblurred, so it blurs by
    /// just over `least`, the least a capture is opened for.
    pub fn backdrop_sigma(&self, least: f32) -> f32 {
        let shaded = self.lens.is_on() || self.glint.is_on() || self.luminosity.is_on();
        match shaded || self.adaptive_tint.is_some_and(|t| t.a > 0.0) {
            true => self.backdrop_sigma.max(least + 0.25),
            false => self.backdrop_sigma,
        }
    }

    /// The surface's mask radii, normalized against the rect exactly as
    /// [`AnalyticRRect::to_instance`] does, so the mask and the border ring round
    /// identically, their curves [`radius.shape`](Corners::shape).
    pub fn radii(&self) -> [f32; 4] {
        let radius = self.radius.normalized(self.rect.w, self.rect.h);
        [
            radius.left_top,
            radius.right_top,
            radius.right_bottom,
            radius.left_bottom,
        ]
    }

    /// The border/highlight ring as an ordinary analytic rounded rect: same rect and
    /// radii, transparent fill (the material composite already painted the surface),
    /// the authored border. `None` when there is no border to draw.
    ///
    /// Reusing the analytic shape rather than folding a ring into the material
    /// fragment is what lets a panel's border batch with every other rounded rect on
    /// screen instead of paying its own draw.
    pub fn border_rrect(&self) -> Option<AnalyticRRect> {
        (self.border.width > 0.0 && self.border.color.a > 0.0).then_some(AnalyticRRect {
            rect: self.rect,
            color: Rgba::TRANSPARENT,
            radius: self.radius,
            border: self.border,
        })
    }
}

/// Liquid glass's bend: the backdrop seen through a rounded bevel along the
/// rim, flat across the middle. The bend samples inward, within the capture
/// the surface already reads, so it widens nothing and never magnifies. A
/// faint shade lies in a band inside the bevel, on the walls away from the
/// light. Light glass leaves it out.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Lens {
    /// How far, in points, the backdrop shifts inward at the very edge.
    pub refraction: f32,
    /// How deep, in points, the bevel reaches in from the edge: a quarter
    /// circle, steep at the edge and level where it meets the flat middle.
    pub bevel: f32,
    /// How far the bend splits the colors, as a share of it in `0..1`.
    pub dispersion: f32,
}

impl Lens {
    /// Flat glass: no bend.
    pub const NONE: Lens = Lens {
        refraction: 0.0,
        bevel: 0.0,
        dispersion: 0.0,
    };

    pub fn is_on(&self) -> bool {
        self.refraction > 0.0 && self.bevel > 0.0
    }
}

/// The light a glass rim catches: a thin bright line along the edge, on the
/// two walls that face along the light's axis, brightest on the one facing
/// the light. It recolors the backdrop toward a bright tone of its own hue
/// rather than laying white over it. A faint sheen falls across the face from
/// the light's side.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Glint {
    /// Its strength in `0..1`.
    pub strength: f32,
    /// Where the light comes from, in radians: CSS's angle, `0` up and
    /// clockwise.
    pub light: f32,
    /// The line's width in points; a faint bleed reaches four times as deep.
    pub width: f32,
}

impl Glint {
    /// No glint.
    pub const NONE: Glint = Glint {
        strength: 0.0,
        light: 0.0,
        width: 0.0,
    };

    pub fn is_on(&self) -> bool {
        self.strength > 0.0 && self.width > 0.0
    }
}

/// A press's light inside glass: brightest at `at`, fading out to
/// `radius` from it, by `strength` in `0..1`. It ripples the backdrop too.
/// A ring 0.7 of `radius` out pushes what lies behind outward, and the glass
/// is dented inside it. For a strength of 0.35 the push is about six points.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Glow {
    pub at: Point,
    pub radius: f32,
    pub strength: f32,
}

/// Glass shapes melted into one surface: up to [`GlassUnion::MAX`] rounded
/// boxes whose outlines blend into one another where they come within
/// `spacing` of each other — a smooth union of their distance fields, worked
/// out in the one composite.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct GlassUnion {
    /// Each shape and its corner radius (one for every corner).
    pub shapes: [(Rect, f32); GlassUnion::MAX],
    /// How many of `shapes` are in it, `1..=MAX`.
    pub count: u8,
    /// How near two shapes come before they blend, in points.
    pub spacing: f32,
}

impl GlassUnion {
    /// The most shapes one surface melts.
    pub const MAX: usize = 4;

    /// The union of `shapes`, at most [`MAX`](Self::MAX) of them; `None`
    /// for none.
    pub fn of(shapes: &[(Rect, f32)], spacing: f32) -> Option<GlassUnion> {
        let count = shapes.len().min(Self::MAX);
        if count == 0 {
            return None;
        }
        let mut all = [(Rect::new(0.0, 0.0, 0.0, 0.0), 0.0); Self::MAX];
        all[..count].copy_from_slice(&shapes[..count]);
        Some(GlassUnion {
            shapes: all,
            count: count as u8,
            spacing: spacing.max(0.0),
        })
    }

    /// The box all its shapes lie in, the blend's swell included.
    pub fn bounds(&self) -> Rect {
        let shapes = &self.shapes[..self.count as usize];
        let (mut x0, mut y0) = (f32::INFINITY, f32::INFINITY);
        let (mut x1, mut y1) = (f32::NEG_INFINITY, f32::NEG_INFINITY);
        for (r, _) in shapes {
            x0 = x0.min(r.x);
            y0 = y0.min(r.y);
            x1 = x1.max(r.x + r.w);
            y1 = y1.max(r.y + r.h);
        }
        // A smooth union swells by at most a quarter of its blend.
        let swell = if self.count > 1 {
            self.spacing * 0.25
        } else {
            0.0
        };
        Rect::new(
            x0 - swell,
            y0 - swell,
            x1 - x0 + 2.0 * swell,
            y1 - y0 + 2.0 * swell,
        )
    }
}

/// Acrylic's luminosity layer: the backdrop's light gives way to a fixed
/// one, so what lies on the glass reads the same over light and dark.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Luminosity {
    /// How much of the backdrop's light gives way, `0..1`.
    pub amount: f32,
    /// The luminance it gives way to, `0..1`.
    pub luminance: f32,
}

impl Luminosity {
    /// The backdrop's own light.
    pub const NONE: Luminosity = Luminosity {
        amount: 0.0,
        luminance: 0.0,
    };

    pub fn is_on(&self) -> bool {
        self.amount > 0.0
    }
}

/// A textured image: sample a sub-rect of `texture` into a destination `rect`,
/// modulated by `tint` (a = opacity), or painted in it where `recolor` says.
///
/// `uv` is in **normalized** texture coordinates (`0..1` over the full texture),
/// so an atlas caller passes the sub-region occupied by its image; a whole-image
/// draw passes `Rect { x: 0, y: 0, w: 1, h: 1 }`. Carrying an explicit UV
/// sub-rect (rather than deriving it from a corner) is what lets the same
/// path serve glyph/atlas sub-regions in the text step.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct ImageDraw {
    /// Destination rectangle, in points.
    pub rect: Rect,
    /// Source sub-rect in normalized texture coordinates (`0..1`).
    pub uv: Rect,
    /// Straight linear RGBA tint (a = opacity); `Rgba` white/1.0 = unmodified.
    pub tint: Rgba,
    /// The texture to sample.
    pub texture: TextureId,
    /// How the texture is sampled (filter + address). The renderer interns this
    /// to a shared sampler; it selects the bind group, not GPU instance data.
    pub sampler: SamplerDesc,
    /// The rounded rectangle the image is masked to: a box's rounded corners
    /// over the image it shows. `None` draws the whole `rect`.
    ///
    /// The mask is laid out in the image's own frame: a turned image carries
    /// its mask round with it.
    pub mask: Option<RoundMask>,
    /// How far the image is turned about the centre of `rect`, in radians;
    /// `0` draws it upright. A positive turn is clockwise on screen (y grows
    /// down): a quarter turn `π/2` carries the rect's right edge to its
    /// bottom. `uv` stays fixed to the rect, so the texture turns with it.
    pub turn: f32,
    /// Whether `tint` paints the image in its color, each texel's alpha
    /// scaled by the tint's, rather than multiplying the texels: an icon
    /// drawn in any color takes the tint's.
    pub recolor: bool,
}

impl ImageDraw {
    /// A whole-image draw with the default sampler (bilinear, clamp-to-edge):
    /// `uv` covers the full texture and the tint is unmodified white.
    pub fn new(rect: Rect, texture: TextureId) -> Self {
        Self {
            rect,
            uv: Rect {
                x: 0.0,
                y: 0.0,
                w: 1.0,
                h: 1.0,
            },
            tint: Rgba {
                r: 1.0,
                g: 1.0,
                b: 1.0,
                a: 1.0,
            },
            texture,
            sampler: SamplerDesc::LINEAR_CLAMP,
            mask: None,
            turn: 0.0,
            recolor: false,
        }
    }

    /// Lower this image to its GPU instance.
    pub fn to_instance(&self) -> ImageInstance {
        ImageInstance {
            rect_pos: [self.rect.x, self.rect.y],
            rect_size: [self.rect.w, self.rect.h],
            uv_pos: [self.uv.x, self.uv.y],
            uv_size: [self.uv.w, self.uv.h],
            color: [self.tint.r, self.tint.g, self.tint.b, self.tint.a],
            turn: turn_of(self.turn),
            recolor: if self.recolor { 1.0 } else { 0.0 },
            ..ImageInstance::UNMASKED
        }
        .masked(self.mask)
    }

    /// The axis-aligned box the image covers, in points: `rect`, or where it
    /// is turned, the box around the turned rect.
    pub fn bounds(&self) -> Rect {
        turned_bounds(self.rect, turn_of(self.turn))
    }
}

/// `(cos, sin)` of a turn of `radians`; exactly `[1, 0]` for none.
#[inline]
pub(crate) fn turn_of(radians: f32) -> [f32; 2] {
    if radians == 0.0 {
        return [1.0, 0.0];
    }
    let (sin, cos) = radians.sin_cos();
    [cos, sin]
}

/// The axis-aligned box around `rect` turned by `(cos, sin)` about its
/// centre; `rect` itself, bit for bit, when unturned.
fn turned_bounds(rect: Rect, [cos, sin]: [f32; 2]) -> Rect {
    if cos == 1.0 && sin == 0.0 {
        return rect;
    }
    let half = [rect.w * 0.5, rect.h * 0.5];
    let center = [rect.x + half[0], rect.y + half[1]];
    let reach = [
        cos.abs() * half[0].abs() + sin.abs() * half[1].abs(),
        sin.abs() * half[0].abs() + cos.abs() * half[1].abs(),
    ];
    Rect {
        x: center[0] - reach[0],
        y: center[1] - reach[1],
        w: 2.0 * reach[0],
        h: 2.0 * reach[1],
    }
}

/// How a source image is scaled into its destination rect when their aspect
/// ratios differ. The solve is pure geometry, done on the CPU at
/// lowering; the GPU only ever sees the resulting [`ImageDraw`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Fit {
    /// Stretch to fill the destination exactly, ignoring aspect ratio.
    Fill,
    /// Scale uniformly to fit *inside* the destination (letterbox/pillarbox):
    /// the whole image is visible, `align` positions it in the leftover space.
    Contain,
    /// Scale uniformly to *cover* the destination (crop): no empty space, the
    /// overflow is cropped and `align` chooses which part of the source shows.
    Cover,
    /// No scaling (1:1 source pixels); `align` positions the source in the
    /// destination, cropping any overflow.
    None,
}

/// One axis' alignment of a scaled/positioned image within its destination
/// (used by [`Fit::Contain`]/[`Fit::None`] for leftover space, and by
/// [`Fit::Cover`]/[`Fit::None`] to choose the cropped-away side).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Align {
    /// Left / top.
    Start,
    /// Centered.
    Center,
    /// Right / bottom.
    End,
}

impl Align {
    /// Fraction of the leftover (`free`) space placed *before* the content:
    /// `Start` → 0, `Center` → 0.5, `End` → 1. `free` may be negative (content
    /// larger than the box, i.e. a crop), in which case this is the fraction of
    /// the overflow cropped off the leading edge.
    #[inline]
    fn offset(self, free: f32) -> f32 {
        match self {
            Align::Start => 0.0,
            Align::Center => free * 0.5,
            Align::End => free,
        }
    }
}

/// Two-axis alignment: `x` horizontal, `y` vertical.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Align2 {
    /// Horizontal alignment.
    pub x: Align,
    /// Vertical alignment.
    pub y: Align,
}

impl Align2 {
    /// Centered on both axes — the common default.
    pub const CENTER: Align2 = Align2 {
        x: Align::Center,
        y: Align::Center,
    };
}

/// The author-facing image: a source region of a texture drawn into a
/// destination rect with a scaling policy, alignment, opacity, and sampler
///. It carries pixel-space inputs and solves fit/align (and, for
/// an atlas sub-region, half-texel bleed) on the CPU into a single low-level
/// [`ImageDraw`]; [`ImageInstance`]'s frozen GPU layout is unchanged.
///
/// `src` is the source sub-region in **texture pixels** (`None` = the whole
/// texture). When `src` is a proper sub-region it is treated as an atlas cell:
/// its normalized UV rect is inset by half a texel on every side so bilinear
/// sampling never bleeds a neighbouring cell. A `None`/full-texture
/// source is never inset.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct ImageRect {
    /// Source sub-region in texture pixels; `None` = the whole texture.
    pub src: Option<Rect>,
    /// Destination rectangle on screen, in points.
    pub dest: Rect,
    /// How the source scales into `dest`.
    pub fit: Fit,
    /// Alignment used by `Contain`/`Cover`/`None` to place/crop the source.
    pub align: Align2,
    /// Multiplied into the tint alpha (`1.0` = fully opaque).
    pub opacity: f32,
    /// The texture to sample.
    pub texture: TextureId,
    /// The texture's full dimensions in texels — needed to normalize `src` and
    /// to size the half-texel bleed inset.
    pub tex_size: [u32; 2],
    /// How the texture is sampled.
    pub sampler: SamplerDesc,
}

impl ImageRect {
    /// A whole-texture image drawn into `dest` with `Fill`, centered, opaque,
    /// and the default (bilinear clamp) sampler.
    pub fn new(dest: Rect, texture: TextureId, tex_size: [u32; 2]) -> Self {
        Self {
            src: None,
            dest,
            fit: Fit::Fill,
            align: Align2::CENTER,
            opacity: 1.0,
            texture,
            tex_size,
            sampler: SamplerDesc::LINEAR_CLAMP,
        }
    }

    /// The source region in texture pixels, defaulting to the whole texture.
    fn src_px(&self) -> Rect {
        self.src.unwrap_or(Rect {
            x: 0.0,
            y: 0.0,
            w: self.tex_size[0] as f32,
            h: self.tex_size[1] as f32,
        })
    }

    /// Solve fit/align/bleed into a single low-level [`ImageDraw`] (pure CPU).
    ///
    /// `Fill` maps the source region to `dest` directly. `Contain`/`Cover`/`None`
    /// keep the source aspect ratio and instead move the *drawn rect* (Contain,
    /// which shrinks it inside `dest`) or the *sampled sub-region* (Cover/None,
    /// which crop the source), positioning the leftover/cropped extent by
    /// `align`. The UV rect is then normalized against `tex_size`, with a
    /// half-texel inset applied when `src` is a real atlas sub-region.
    pub fn to_image_draw(&self) -> ImageDraw {
        let src = self.src_px();
        let (tw, th) = (self.tex_size[0] as f32, self.tex_size[1] as f32);

        // Solve the on-screen rect and the sampled source rect (both still in
        // their native units: dest in px, uv_px in texels).
        let (rect, uv_px) = match self.fit {
            Fit::Fill => (self.dest, src),
            Fit::Contain => {
                // Uniform scale to fit inside dest; shrink the drawn rect,
                // sample the full source.
                let scale = (self.dest.w / src.w).min(self.dest.h / src.h);
                let (w, h) = (src.w * scale, src.h * scale);
                let x = self.dest.x + self.align.x.offset(self.dest.w - w);
                let y = self.dest.y + self.align.y.offset(self.dest.h - h);
                (Rect { x, y, w, h }, src)
            }
            Fit::Cover => {
                // Uniform scale to cover dest; fill the rect, crop the source.
                let scale = (self.dest.w / src.w).max(self.dest.h / src.h);
                let (sw, sh) = (self.dest.w / scale, self.dest.h / scale);
                let sx = src.x + self.align.x.offset(src.w - sw);
                let sy = src.y + self.align.y.offset(src.h - sh);
                (
                    self.dest,
                    Rect {
                        x: sx,
                        y: sy,
                        w: sw,
                        h: sh,
                    },
                )
            }
            Fit::None => {
                // 1:1 source pixels; fill the rect, crop/position the source by
                // the destination extent measured in texels.
                let sx = src.x + self.align.x.offset(src.w - self.dest.w);
                let sy = src.y + self.align.y.offset(src.h - self.dest.h);
                (
                    self.dest,
                    Rect {
                        x: sx,
                        y: sy,
                        w: self.dest.w,
                        h: self.dest.h,
                    },
                )
            }
        };

        // Normalize the sampled rect to 0..1, insetting half a texel per side
        // for a real atlas sub-region so bilinear taps never reach a neighbour.
        let mut u0 = uv_px.x / tw;
        let mut v0 = uv_px.y / th;
        let mut uw = uv_px.w / tw;
        let mut vh = uv_px.h / th;
        if self.src.is_some() {
            let (hx, hy) = (0.5 / tw, 0.5 / th);
            u0 += hx;
            v0 += hy;
            uw -= 2.0 * hx;
            vh -= 2.0 * hy;
        }

        ImageDraw {
            rect,
            uv: Rect {
                x: u0,
                y: v0,
                w: uw,
                h: vh,
            },
            tint: Rgba {
                r: 1.0,
                g: 1.0,
                b: 1.0,
                a: self.opacity,
            },
            texture: self.texture,
            sampler: self.sampler,
            mask: None,
            turn: 0.0,
            recolor: false,
        }
    }
}

/// A single sprite lifted from an atlas: the `region` (in atlas texels) drawn
/// into `dest`. This is just the ergonomic name for an [`ImageRect`]
/// whose source is an atlas cell — it carries the same fit/align/opacity and
/// inherits the half-texel bleed guard, so it never samples a neighbour.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct SpriteRegion {
    /// The atlas texture.
    pub atlas: TextureId,
    /// The atlas' full dimensions in texels.
    pub tex_size: [u32; 2],
    /// The sprite's cell within the atlas, in texels.
    pub region: Rect,
    /// Destination rectangle on screen, in points.
    pub dest: Rect,
    /// How the sprite scales into `dest`.
    pub fit: Fit,
    /// Alignment used by `Contain`/`Cover`/`None`.
    pub align: Align2,
    /// Multiplied into the tint alpha.
    pub opacity: f32,
    /// How the atlas is sampled.
    pub sampler: SamplerDesc,
}

impl SpriteRegion {
    /// A sprite cell stretched to fill `dest`, opaque, bilinear-clamped.
    pub fn new(atlas: TextureId, tex_size: [u32; 2], region: Rect, dest: Rect) -> Self {
        Self {
            atlas,
            tex_size,
            region,
            dest,
            fit: Fit::Fill,
            align: Align2::CENTER,
            opacity: 1.0,
            sampler: SamplerDesc::LINEAR_CLAMP,
        }
    }

    /// The equivalent [`ImageRect`] (`src = region`), from which the low-level
    /// draw and bleed guard follow.
    pub fn to_image_rect(&self) -> ImageRect {
        ImageRect {
            src: Some(self.region),
            dest: self.dest,
            fit: self.fit,
            align: self.align,
            opacity: self.opacity,
            texture: self.atlas,
            tex_size: self.tex_size,
            sampler: self.sampler,
        }
    }

    /// Solve straight to a low-level [`ImageDraw`].
    pub fn to_image_draw(&self) -> ImageDraw {
        self.to_image_rect().to_image_draw()
    }
}

/// A nine-patch image: a `region` split by `insets` into 4 fixed corners, 4
/// single-axis-stretched edges, and a two-axis-stretched center, drawn into
/// `dest`. Expanded on the CPU into 9 [`ImageDraw`]s over the Image
/// family — no new pipeline. `insets` is `[left, top, right, bottom]` in the
/// source's own texels; the same absolute inset widths are preserved on screen
/// (corners never scale), and only the interior stretches.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct NineSlice {
    /// The texture.
    pub texture: TextureId,
    /// The texture's full dimensions in texels.
    pub tex_size: [u32; 2],
    /// The source region to slice, in texels.
    pub region: Rect,
    /// Border insets `[left, top, right, bottom]` in source texels.
    pub insets: [f32; 4],
    /// Destination rectangle on screen, in points.
    pub dest: Rect,
    /// How the texture is sampled.
    pub sampler: SamplerDesc,
}

impl NineSlice {
    /// A nine-patch over the whole texture with uniform `inset` on all sides.
    pub fn new(texture: TextureId, tex_size: [u32; 2], dest: Rect, inset: f32) -> Self {
        Self {
            texture,
            tex_size,
            region: Rect {
                x: 0.0,
                y: 0.0,
                w: tex_size[0] as f32,
                h: tex_size[1] as f32,
            },
            insets: [inset; 4],
            dest,
            sampler: SamplerDesc::LINEAR_CLAMP,
        }
    }

    /// Expand into the 9 patches (row-major: top row, middle row, bottom row).
    ///
    /// Each patch is a [`SpriteRegion`] with `Fit::Fill`, so every source
    /// sub-cell carries the atlas half-texel bleed guard independently. Patches
    /// with a zero-sized source or destination are skipped, so a degenerate
    /// inset (edge wider than the region/dest) simply drops that patch rather
    /// than producing a flipped rect.
    pub fn to_image_draws(&self) -> Vec<ImageDraw> {
        let [il, it, ir, ib] = self.insets;
        let r = self.region;
        let d = self.dest;

        // Source column x-edges and row y-edges (texels).
        let sx = [r.x, r.x + il, r.x + r.w - ir, r.x + r.w];
        let sy = [r.y, r.y + it, r.y + r.h - ib, r.y + r.h];
        // Destination edges: corners keep the source inset size, the center
        // absorbs the remaining space.
        let dx = [d.x, d.x + il, d.x + d.w - ir, d.x + d.w];
        let dy = [d.y, d.y + it, d.y + d.h - ib, d.y + d.h];

        let mut out = Vec::with_capacity(9);
        for row in 0..3 {
            for col in 0..3 {
                let (sw, sh) = (sx[col + 1] - sx[col], sy[row + 1] - sy[row]);
                let (dw, dh) = (dx[col + 1] - dx[col], dy[row + 1] - dy[row]);
                if sw <= 0.0 || sh <= 0.0 || dw <= 0.0 || dh <= 0.0 {
                    continue;
                }
                out.push(
                    SpriteRegion {
                        atlas: self.texture,
                        tex_size: self.tex_size,
                        region: Rect {
                            x: sx[col],
                            y: sy[row],
                            w: sw,
                            h: sh,
                        },
                        dest: Rect {
                            x: dx[col],
                            y: dy[row],
                            w: dw,
                            h: dh,
                        },
                        fit: Fit::Fill,
                        align: Align2::CENTER,
                        opacity: 1.0,
                        sampler: self.sampler,
                    }
                    .to_image_draw(),
                );
            }
        }
        out
    }
}

/// A repeating tile: `tile` (a source cell in texels) laid out across `dest`
///. The fast path is a **single** [`ImageDraw`] whose UV rect exceeds
/// `0..1` and relies on a `Repeat`/`Mirror` sampler to wrap — one instance, no
/// CPU expansion. That fast path only holds for a whole-texture tile (`tile`
/// covering the full texture); an atlas sub-cell cannot use wrap-around
/// sampling without bleeding into neighbours, so it expands on the CPU into one
/// [`ImageDraw`] per repetition instead.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct TiledImage {
    /// The texture.
    pub texture: TextureId,
    /// The texture's full dimensions in texels.
    pub tex_size: [u32; 2],
    /// The tile cell within the texture, in texels.
    pub tile: Rect,
    /// Destination rectangle on screen, in points.
    pub dest: Rect,
    /// How the texture is sampled — `address` should be `Repeat` or `Mirror`
    /// for the single-instance fast path to wrap correctly.
    pub sampler: SamplerDesc,
}

impl TiledImage {
    /// Tile the whole texture across `dest` at 1:1 source size, wrapping with a
    /// `Repeat` sampler.
    pub fn new(texture: TextureId, tex_size: [u32; 2], dest: Rect) -> Self {
        Self {
            texture,
            tex_size,
            tile: Rect {
                x: 0.0,
                y: 0.0,
                w: tex_size[0] as f32,
                h: tex_size[1] as f32,
            },
            dest,
            sampler: SamplerDesc {
                filter: FilterMode::Linear,
                address: AddressMode::Repeat,
            },
        }
    }

    /// Whether the tile is the whole texture — the condition for the
    /// single-instance wrap fast path.
    fn tile_is_whole_texture(&self) -> bool {
        let (tw, th) = (self.tex_size[0] as f32, self.tex_size[1] as f32);
        self.tile.x == 0.0 && self.tile.y == 0.0 && self.tile.w == tw && self.tile.h == th
    }

    /// Expand into the draws that fill `dest`.
    ///
    /// Whole-texture tiles take the one-instance wrap fast path: a single
    /// [`ImageDraw`] whose UV rect is `dest / tile` so the sampler's
    /// `Repeat`/`Mirror` address replicates it. An atlas sub-cell instead
    /// expands to one draw per whole/partial repetition (the trailing
    /// row/column is UV-cropped) so it never wraps into a neighbouring cell.
    pub fn to_image_draws(&self) -> Vec<ImageDraw> {
        let (tw, th) = (self.tex_size[0] as f32, self.tex_size[1] as f32);
        if self.tile_is_whole_texture() {
            // Fast path: sampler wraps a UV rect larger than 0..1.
            return vec![ImageDraw {
                rect: self.dest,
                uv: Rect {
                    x: 0.0,
                    y: 0.0,
                    w: self.dest.w / self.tile.w,
                    h: self.dest.h / self.tile.h,
                },
                tint: Rgba {
                    r: 1.0,
                    g: 1.0,
                    b: 1.0,
                    a: 1.0,
                },
                texture: self.texture,
                sampler: self.sampler,
                mask: None,
                turn: 0.0,
                recolor: false,
            }];
        }

        // Atlas sub-cell: CPU-expand, cropping the trailing partial tiles.
        let (u0, v0) = (self.tile.x / tw, self.tile.y / th);
        let (uw, vh) = (self.tile.w / tw, self.tile.h / th);
        let cols = (self.dest.w / self.tile.w).ceil() as usize;
        let rows = (self.dest.h / self.tile.h).ceil() as usize;
        let mut out = Vec::with_capacity(cols.saturating_mul(rows));
        for row in 0..rows {
            for col in 0..cols {
                let px = self.dest.x + col as f32 * self.tile.w;
                let py = self.dest.y + row as f32 * self.tile.h;
                // Clip the trailing tile to the destination edge.
                let dw = (self.dest.x + self.dest.w - px).min(self.tile.w);
                let dh = (self.dest.y + self.dest.h - py).min(self.tile.h);
                if dw <= 0.0 || dh <= 0.0 {
                    continue;
                }
                let frac_w = dw / self.tile.w;
                let frac_h = dh / self.tile.h;
                out.push(ImageDraw {
                    rect: Rect {
                        x: px,
                        y: py,
                        w: dw,
                        h: dh,
                    },
                    uv: Rect {
                        x: u0,
                        y: v0,
                        w: uw * frac_w,
                        h: vh * frac_h,
                    },
                    tint: Rgba {
                        r: 1.0,
                        g: 1.0,
                        b: 1.0,
                        a: 1.0,
                    },
                    texture: self.texture,
                    sampler: self.sampler,
                    mask: None,
                    turn: 0.0,
                    recolor: false,
                });
            }
        }
        out
    }
}

/// How the renderer should back an image's texels: a caller/upper-layer
/// hint that selects the texture-resource strategy, resolved on the cold
/// upload path (never per frame).
///
/// This round carries the hint and its dispatch surface; the actual atlas
/// packer and external-image platform paths are follow-ups. `External` is a
/// declared-but-unbuilt path — [`ResourcePolicy::resolve`] returns an explicit
/// error for it rather than silently dropping the draw.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ResourcePolicy {
    /// Small, immutable UI art — a candidate for atlas packing so many such
    /// images share one texture and one draw. `mipmap` requests a mip chain
    /// (worthwhile when the image is drawn heavily minified).
    AtlasCandidate {
        /// Whether to build/sample a mip chain for this image.
        mipmap: bool,
    },
    /// Large or frequently replaced content — kept in its own texture rather
    /// than packed into an atlas.
    Standalone {
        /// Whether to build/sample a mip chain for this image.
        mipmap: bool,
    },
    /// Platform-provided image (video frame, camera feed). The platform image
    /// path is not built this round; resolving this policy is an explicit
    /// error, never a silent no-op.
    External,
}

/// The texture-resource route [`ResourcePolicy`] resolves to. Consumed by the
/// renderer's cold upload path to choose how an image is backed.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ResourceRoute {
    /// Pack into a shared atlas when possible; `mipmap` carries the mip hint.
    Atlas {
        /// Whether a mip chain was requested.
        mipmap: bool,
    },
    /// Give the image its own texture; `mipmap` carries the mip hint.
    Standalone {
        /// Whether a mip chain was requested.
        mipmap: bool,
    },
}

/// Why a [`ResourcePolicy`] could not be resolved to a [`ResourceRoute`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ResourceRouteError {
    /// [`ResourcePolicy::External`] was requested but the platform external-image
    /// path is not implemented yet.
    ExternalUnsupported,
}

impl ResourcePolicy {
    /// The default for author-facing images: an atlas candidate without mips.
    pub const DEFAULT: ResourcePolicy = ResourcePolicy::AtlasCandidate { mipmap: false };

    /// Resolve to a concrete texture route, or an error for a route that is
    /// declared but not built this round.
    pub fn resolve(self) -> Result<ResourceRoute, ResourceRouteError> {
        match self {
            ResourcePolicy::AtlasCandidate { mipmap } => Ok(ResourceRoute::Atlas { mipmap }),
            ResourcePolicy::Standalone { mipmap } => Ok(ResourceRoute::Standalone { mipmap }),
            ResourcePolicy::External => Err(ResourceRouteError::ExternalUnsupported),
        }
    }
}

impl Default for ResourcePolicy {
    fn default() -> Self {
        ResourcePolicy::DEFAULT
    }
}

/// One raster-backed glyph of a [`GlyphRunDraw`]: where it lands on screen and
/// which representation-pool sub-rect holds its pixels.
///
/// The text subsystem ([`viso_text`]) computes these — screen rect and atlas UV
/// are already resolved — so the renderer never re-runs layout. Which atlas the
/// UV indexes is the run's [`GlyphLane`]; vector and color representations are
/// retained in their own pools and lower through their matching primitives.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct GlyphInstanceData {
    /// Destination rectangle on screen, in points.
    pub rect: Rect,
    /// Source sub-rect in the atlas, in normalized texture coordinates (`0..1`).
    pub uv: Rect,
    /// How far the glyph is turned about the centre of `rect`, in radians,
    /// clockwise on screen; `0` draws it upright. Text set along a path or
    /// moved glyph by glyph turns each one.
    pub turn: f32,
    /// The font smoothing a field glyph grows by, in points at its layout's
    /// size: on screen it grows by this, scaled as the glyph is, at most
    /// 0.3 device pixels, and moves up as far. `0` draws the bare glyph;
    /// coverage is grown as it is rasterized, and curves draw bare.
    pub grow: f32,
}

/// Which representation a [`GlyphRunDraw`]'s atlas holds, and therefore which
/// fragment decode the run needs.
///
/// The two lanes share the whole quad path — one instance ABI, one buffer, the
/// same screen rects and UVs — and differ only in how the fragment turns a texel
/// into coverage. Viso 1.0 has exactly these two raster lanes: there is no plain
/// single-channel SDF lane, because a single channel cannot hold a sharp corner
/// and the exact-coverage lane is strictly better wherever a fixed size is known
///.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum GlyphLane {
    /// Exact single-channel A8 coverage: the texel *is* the coverage. The
    /// default, and correct for any glyph rasterized at the size it is drawn.
    #[default]
    CoverageA8,
    /// A multi-channel distance field ([`MtsdfAtlas`](crate::mtsdf_atlas)): the
    /// median of three per-edge channels reconstructs the edge, with the true
    /// distance breaking a sign clash. Resolution-independent within its quality
    /// window, which is what lets one field serve a glyph under a sustained
    /// scale or rotation instead of re-rasterizing it every frame.
    Mtsdf,
    /// Each glyph's quadratic curves ([`glyph_curves`](viso_gpu::glyph_curves)):
    /// exact coverage at any size, for type past every field's window.
    Curves,
}

/// A run of shaped glyphs sharing one atlas texture and one color.
///
/// The glyphs are pre-laid-out by [`viso_text`]; the run carries them as flat
/// per-glyph instance data plus the atlas [`TextureId`] they sample. The whole
/// run is a single color (`color`); per-glyph color is not supported. The
/// glyphs are shared: runs drawing the same quads at other places hold the
/// same slice, each moved by its own `origin`.
#[derive(Debug, Clone, PartialEq)]
pub struct GlyphRunDraw {
    /// The positioned glyphs, one quad each, `origin` away from where they
    /// draw.
    pub glyphs: GlyphQuads,
    /// What moves each glyph to where it draws.
    pub origin: Point,
    /// The atlas the glyphs sample. Its content must match `lane`.
    pub atlas: TextureId,
    /// Straight linear RGBA color applied to the entire run (a = opacity).
    pub color: Rgba,
    /// Which representation `atlas` holds, and so which pipeline draws this run.
    pub lane: GlyphLane,
}

/// A run's glyph quads, shared by every run and text drawing them: a clone
/// is a count, and two compare equal at once when they are the same.
#[derive(Debug, Clone, Default)]
pub struct GlyphQuads(Arc<[GlyphInstanceData]>);

impl GlyphQuads {
    /// Whether `self` and `other` are the same quads, not only equal ones.
    pub fn ptr_eq(&self, other: &GlyphQuads) -> bool {
        Arc::ptr_eq(&self.0, &other.0)
    }
}

impl std::ops::Deref for GlyphQuads {
    type Target = [GlyphInstanceData];

    fn deref(&self) -> &[GlyphInstanceData] {
        &self.0
    }
}

impl PartialEq for GlyphQuads {
    /// Compared from the end: an edit most often changes a text's last
    /// glyphs, so unequal runs tell soonest there.
    fn eq(&self, other: &GlyphQuads) -> bool {
        self.ptr_eq(other)
            || (self.len() == other.len()
                && self
                    .iter()
                    .rev()
                    .zip(other.iter().rev())
                    .all(|(a, b)| a == b))
    }
}

impl From<Vec<GlyphInstanceData>> for GlyphQuads {
    fn from(glyphs: Vec<GlyphInstanceData>) -> GlyphQuads {
        GlyphQuads(glyphs.into())
    }
}

impl From<&[GlyphInstanceData]> for GlyphQuads {
    fn from(glyphs: &[GlyphInstanceData]) -> GlyphQuads {
        GlyphQuads(glyphs.into())
    }
}

impl<const N: usize> From<[GlyphInstanceData; N]> for GlyphQuads {
    fn from(glyphs: [GlyphInstanceData; N]) -> GlyphQuads {
        GlyphQuads(Arc::new(glyphs))
    }
}

impl FromIterator<GlyphInstanceData> for GlyphQuads {
    fn from_iter<I: IntoIterator<Item = GlyphInstanceData>>(iter: I) -> GlyphQuads {
        GlyphQuads(iter.into_iter().collect())
    }
}

/// Lower `glyph` to its GPU instance, `origin` moving it to where it draws,
/// in `color`.
pub(crate) fn glyph_instance(
    glyph: &GlyphInstanceData,
    origin: Point,
    color: Rgba,
) -> GlyphInstance {
    GlyphInstance {
        rect_pos: [glyph.rect.x + origin.x, glyph.rect.y + origin.y],
        rect_size: [glyph.rect.w, glyph.rect.h],
        uv_pos: [glyph.uv.x, glyph.uv.y],
        uv_size: [glyph.uv.w, glyph.uv.h],
        color: [color.r, color.g, color.b, color.a],
        turn: turn_of(glyph.turn),
        grow: glyph.grow,
    }
}

impl GlyphRunDraw {
    /// Lower one glyph to its GPU instance where it draws, applying the
    /// run's color.
    pub fn instance(&self, glyph: &GlyphInstanceData) -> GlyphInstance {
        glyph_instance(glyph, self.origin, self.color)
    }

    /// Each glyph's GPU instance, in order.
    pub fn instances(&self) -> impl ExactSizeIterator<Item = GlyphInstance> + '_ {
        self.glyphs.iter().map(|g| self.instance(g))
    }

    /// Glyph `i` where it draws.
    pub fn placed(&self, i: usize) -> Option<GlyphInstanceData> {
        let g = *self.glyphs.get(i)?;
        Some(GlyphInstanceData {
            rect: Rect::new(
                g.rect.x + self.origin.x,
                g.rect.y + self.origin.y,
                g.rect.w,
                g.rect.h,
            ),
            ..g
        })
    }
}

/// One command of a [`Path`] outline. Curves are flattened to line segments by
/// the tessellator (De Casteljau, `tolerance`-bounded). Coordinates are points,
/// top-left origin.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum PathCmd {
    /// Begin a new subpath at this point.
    MoveTo(Point),
    /// Straight line from the current point.
    LineTo(Point),
    /// Quadratic Bézier: one control point, then the endpoint.
    QuadTo(Point, Point),
    /// Cubic Bézier: two control points, then the endpoint.
    CubicTo(Point, Point, Point),
    /// Close the current subpath (line back to its start).
    Close,
}

/// How consecutive stroke segments are joined at a corner.
///
/// A miter join extends the outer edges to a sharp point, falling back to a
/// bevel when the miter length exceeds `miter_limit × half_width`; a bevel join
/// always cuts the corner flat.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LineJoin {
    /// Sharp corner, bevel fallback past the miter limit.
    Miter,
    /// Flat-cut corner.
    Bevel,
    /// Rounded corner (arc between the outer edges).
    Round,
}

/// How a stroked line's endpoints are shaped.
///
/// A butt cap ends flush at the endpoint; a square cap projects the stroke half
/// its width past the endpoint; a round cap adds a semicircle of that radius.
/// Applies to the open endpoints of a [`Path`] stroke and to each dash segment.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LineCap {
    /// Flush end at the endpoint.
    Butt,
    /// Squared end projecting half the width past the endpoint.
    Square,
    /// Semicircular end of radius half the width.
    Round,
}

impl LineCap {
    /// The `u32` a stroke cap maps to (matches the analytic shader/headless
    /// dispatch: 0=butt, 1=square, 2=round).
    const fn as_u32(self) -> u32 {
        match self {
            LineCap::Butt => 0,
            LineCap::Square => 1,
            LineCap::Round => 2,
        }
    }
}

impl LineJoin {
    /// The `u32` a stroke join maps to (0=miter, 1=bevel, 2=round).
    const fn as_u32(self) -> u32 {
        match self {
            LineJoin::Miter => 0,
            LineJoin::Bevel => 1,
            LineJoin::Round => 2,
        }
    }
}

/// Where a stroke sits relative to the outline it traces.
///
/// Only meaningful for closed subpaths, which have a defined inside/outside; an
/// open subpath has no such distinction and is always stroked centered.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum StrokeAlign {
    /// Centered on the outline: half the width falls on each side.
    #[default]
    Center,
    /// Entirely inside a closed outline.
    Inner,
    /// Entirely outside a closed outline.
    Outer,
}

impl StrokeAlign {
    /// A stable discriminant for structural fingerprinting.
    const fn as_u32(self) -> u32 {
        match self {
            StrokeAlign::Center => 0,
            StrokeAlign::Inner => 1,
            StrokeAlign::Outer => 2,
        }
    }

    /// The stroke rail offsets `(left, right)` along the left normal for this
    /// alignment and half-width, given whether the subpath is closed. Open
    /// subpaths have no inside/outside and always stroke centered.
    fn rails(self, hw: f32, closed: bool) -> (f32, f32) {
        match self {
            StrokeAlign::Center => (hw, -hw),
            StrokeAlign::Inner if closed => (0.0, -2.0 * hw),
            StrokeAlign::Outer if closed => (2.0 * hw, 0.0),
            _ => (hw, -hw),
        }
    }
}

/// The maximum number of dash on/off lengths carried inline: an odd list of
/// up to four repeated twice fits.
pub const DASH_SEGMENTS_MAX: usize = 8;

/// A dash pattern: alternating on/off run lengths (in points) that the
/// stroke is chopped into, plus a phase offset.
///
/// Lengths are kept inline (up to [`DASH_SEGMENTS_MAX`]) so [`Stroke`] stays
/// `Copy`; `len` is how many of `segments` are used (`1..=DASH_SEGMENTS_MAX`).
/// An odd-length list dashes as itself twice, so `[a]` is `[a, a]` and
/// `[a, b, c]` is `[a, b, c, a, b, c]`.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct DashPattern {
    /// On/off run lengths; the first is an "on" run.
    pub segments: [f32; DASH_SEGMENTS_MAX],
    /// How many entries of `segments` are valid (`1..=DASH_SEGMENTS_MAX`).
    pub len: u8,
    /// Phase offset into the pattern before the first dash.
    pub offset: f32,
}

impl DashPattern {
    /// Build a dash pattern from a slice of run lengths and a phase offset.
    ///
    /// A list longer than [`DASH_SEGMENTS_MAX`] keeps one pass of the shortest
    /// list it repeats when that fits, which dashes the same; otherwise it
    /// keeps its first [`DASH_SEGMENTS_MAX`] lengths, whole on/off pairs.
    pub fn new(lengths: &[f32], offset: f32) -> Self {
        let lengths = fit_dash(lengths, DASH_SEGMENTS_MAX);
        let mut segments = [0.0; DASH_SEGMENTS_MAX];
        let len = lengths.len();
        segments[..len].copy_from_slice(lengths);
        DashPattern {
            segments,
            len: len as u8,
            offset,
        }
    }

    /// The valid run lengths.
    fn runs(&self) -> &[f32] {
        &self.segments[..self.len as usize]
    }
}

/// The lengths of `lengths` a pattern of at most `max` entries keeps: all of
/// them when they fit; else one pass of the shortest list they repeat, when it
/// fits (an odd pass dashes as itself twice, so the pattern is unchanged); else
/// the longest prefix of whole on/off pairs.
fn fit_dash(lengths: &[f32], max: usize) -> &[f32] {
    let n = lengths.len();
    if n <= max {
        return lengths;
    }
    let pass = (1..=max)
        .find(|&p| n.is_multiple_of(p) && lengths[p..].iter().zip(lengths).all(|(a, b)| a == b));
    &lengths[..pass.unwrap_or(max & !1)]
}

/// A stroke (outline) applied to a [`Path`].
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Stroke {
    /// Stroke width in points.
    pub width: f32,
    /// Straight linear RGBA stroke color.
    pub color: Rgba,
    /// How open endpoints (and dash-segment ends) are shaped.
    pub cap: LineCap,
    /// How corners are joined.
    pub join: LineJoin,
    /// Miter length limit as a multiple of the half-width; past it a miter join
    /// falls back to a bevel.
    pub miter_limit: f32,
    /// Where the stroke sits relative to the outline (closed subpaths only).
    pub align: StrokeAlign,
    /// Optional dash pattern; `None` is a solid stroke.
    pub dash: Option<DashPattern>,
    /// When set, ignore `width` and draw a one-device-pixel hairline.
    pub hairline: bool,
}

impl Stroke {
    /// A solid, centered, butt-capped, miter-joined stroke of the given width
    /// and color (miter limit 4.0, no dash, not a hairline).
    pub fn new(width: f32, color: Rgba) -> Self {
        Stroke {
            width,
            color,
            cap: LineCap::Butt,
            join: LineJoin::Miter,
            miter_limit: DEFAULT_MITER_LIMIT,
            align: StrokeAlign::Center,
            dash: None,
            hairline: false,
        }
    }
}

/// A filled and/or stroked vector path.
///
/// The CPU tessellator flattens curves and fills the outline under the
/// non-zero rule whatever its shape: a convex one as a fan, any other
/// (concave, holed, crossing itself) resolved into loops that never cross and
/// cut into monotone pieces by a sweep. The fill's coverage ramp is one device
/// pixel wide, centered on the outline, at any scale. The stroke expands into
/// segment quads with miter/bevel/round joins and butt/square/round caps and
/// its own antialiasing fringe.
#[derive(Debug, Clone, PartialEq)]
pub struct Path {
    /// The outline commands.
    pub cmds: Vec<PathCmd>,
    /// Fill color, if the interior is painted.
    pub fill: Option<Rgba>,
    /// Stroke, if the outline is painted (drawn over the fill).
    pub stroke: Option<Stroke>,
    /// A soft shadow cast by this path's silhouette, if any: its coverage
    /// grown, blurred and tinted through the mask lane, a drop shadow under
    /// the path and an inner one over its fill.
    pub shadow: Option<PathShadow>,
    /// Gradients the fill and the stroke paint with in place of their colors.
    pub paint: PathPaint,
}

/// The gradients a [`Path`] paints with in place of its fill's and its
/// stroke's colors; the default paints both with their colors.
///
/// A painted part draws through the path's own coverage: its shape is
/// rasterized once into a mask page (kept while the outline holds still) and
/// the gradient fills it there, so a recolor, a ramp change or a moved
/// gradient never re-rasterizes the shape.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct PathPaint {
    /// The fill's gradient, the fill color's alpha scaling it; `None` fills
    /// with the color.
    pub fill: Option<Arc<GradientPaint>>,
    /// The stroke's gradient, the stroke color's alpha scaling it; `None`
    /// strokes with the color.
    pub stroke: Option<Arc<GradientPaint>>,
    /// Whether the fill is text, glyph outlines drawn as a path: its edge is
    /// weighed by its ink as a glyph's is, so dark text on a light ground
    /// keeps the weight it has blended in encoded space. A solid fill only.
    pub text: bool,
}

impl PathPaint {
    /// Whether neither part paints with a gradient.
    pub fn is_solid(&self) -> bool {
        self.fill.is_none() && self.stroke.is_none()
    }
}

/// How a [`GradientPaint`]'s radial ramp lies past its end circle: that
/// circle drawn out to an ellipse, the ramp started from a second circle.
///
/// The ramp's own space has the end circle about its origin, of the
/// paint's radius `p1.x`; `axes` takes it into the paint's space about
/// `p0`, its columns where the own x and y axes land, so axes that stretch
/// or skew draw ellipses. The ramp runs from the circle about `focus` of
/// radius `focus_radius` (`t = 0`) to the end circle (`t = 1`) through the
/// circles between and past them, a sample taking the largest `t` whose
/// circle has a radius and passes through it: a start circle reaching past
/// the end one draws only the cone the two span.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct RadialShape {
    /// The start circle's center, from the end circle's, in the own space.
    pub focus: Point,
    /// The start circle's radius, in the own space.
    pub focus_radius: f32,
    /// The own space's axes in the paint's, column-major.
    pub axes: Mat2,
}

impl RadialShape {
    /// Circles as they are, the ramp starting at the center.
    pub const CIRCLE: RadialShape = RadialShape {
        focus: Point { x: 0.0, y: 0.0 },
        focus_radius: 0.0,
        axes: Mat2::IDENTITY,
    };

    /// Circles as they are, the ramp starting at the circle about `focus`
    /// (from the end circle's center) of `radius`.
    pub const fn focused(focus: Point, radius: f32) -> RadialShape {
        RadialShape {
            focus,
            focus_radius: radius,
            axes: Mat2::IDENTITY,
        }
    }
}

/// A radial ramp's [`GradientInstance`] lanes, its end circle about
/// `center` of `radius` and lying as `shape` has it: `points`, the start
/// circle's center in points, then the end circle's distance from it and
/// the start circle's radius; and `frame`, column-major, taking a point's
/// offset from that center to the frame where the end circle is the unit
/// circle, its center along +x.
pub(crate) fn radial_lanes(
    center: Point,
    radius: f32,
    shape: Option<&RadialShape>,
) -> ([f32; 4], [f32; 4]) {
    let s = shape.copied().unwrap_or(RadialShape::CIRCLE);
    let r = radius.max(1e-6);
    let a = s.axes.v;
    let det = s.axes.determinant();
    if det.is_nan() || det.abs() <= 1e-12 {
        // A flat ellipse: circles that match leave every sample uncovered.
        return ([center.x, center.y, 0.0, 1.0], [0.0; 4]);
    }
    let inv = [a[3] / det, -a[1] / det, -a[2] / det, a[0] / det];
    let (fx, fy) = (s.focus.x / r, s.focus.y / r);
    let d = fx.hypot(fy);
    // Turns the end circle's center, seen from the start circle's, onto +x.
    let (c, sn) = if d > 1e-6 {
        (-fx / d, -fy / d)
    } else {
        (1.0, 0.0)
    };
    let frame = [
        (c * inv[0] + sn * inv[1]) / r,
        (c * inv[1] - sn * inv[0]) / r,
        (c * inv[2] + sn * inv[3]) / r,
        (c * inv[3] - sn * inv[2]) / r,
    ];
    let origin = [
        center.x + a[0] * s.focus.x + a[2] * s.focus.y,
        center.y + a[1] * s.focus.x + a[3] * s.focus.y,
    ];
    (
        [origin[0], origin[1], d, s.focus_radius.max(0.0) / r],
        frame,
    )
}

/// The largest `t` whose circle passes through `q`, in the frame where the
/// end circle is the unit circle `d` along +x from the center of the start
/// circle, of radius `r0`; `None` where no circle with a radius does.
pub(crate) fn conic_t(q: [f32; 2], d: f32, r0: f32) -> Option<f32> {
    if d == 0.0 && r0 == 0.0 {
        return Some((q[0] * q[0] + q[1] * q[1]).sqrt());
    }
    let dr = 1.0 - r0;
    let a = d * d - dr * dr;
    let b = q[0] * d + r0 * dr;
    let c = q[0] * q[0] + q[1] * q[1] - r0 * r0;
    let t = if a.abs() < 1e-5 {
        // The circles' radii grow as fast as their centers move: one root.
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

/// A gradient a [`Path`] part paints with, in the path's space: a
/// [`Gradient`] with no rect, the shape it paints being the path's.
#[derive(Debug, Clone, PartialEq)]
pub struct GradientPaint {
    /// Which parameterization (linear/radial/sweep).
    pub kind: GradientKind,
    /// How the ramp extends for `t` outside `[0, 1]`.
    pub extend: ExtendMode,
    /// Gradient origin (linear start / radial center / sweep center).
    pub p0: Point,
    /// Linear end / `(radius, _)` / `(start_angle, _)`.
    pub p1: Point,
    /// The color stops, ordered by ascending `offset`.
    pub stops: Vec<GradientStop>,
    /// The color space the stops are interpolated in.
    pub interp: InterpolationSpace,
    /// A radial ramp's start circle and ellipse; `None` runs it from the
    /// center out to the circle. Linear and sweep ramps take none.
    pub radial: Option<RadialShape>,
}

impl GradientPaint {
    /// A linear ramp from `p0` to `p1` through `stops`, interpolated in
    /// linear light and clamped past its ends.
    pub fn linear(p0: Point, p1: Point, stops: Vec<GradientStop>) -> Self {
        GradientPaint {
            kind: GradientKind::Linear,
            extend: ExtendMode::Clamp,
            p0,
            p1,
            stops,
            interp: InterpolationSpace::LinearRgb,
            radial: None,
        }
    }

    /// A radial ramp about `center` out to `radius` through `stops`.
    pub fn radial(center: Point, radius: f32, stops: Vec<GradientStop>) -> Self {
        GradientPaint {
            kind: GradientKind::Radial,
            p1: Point::new(radius, 0.0),
            ..GradientPaint::linear(center, center, stops)
        }
    }

    /// A sweep about `center` starting at `start` radians through `stops`.
    pub fn sweep(center: Point, start: f32, stops: Vec<GradientStop>) -> Self {
        GradientPaint {
            kind: GradientKind::Sweep,
            p1: Point::new(start, 0.0),
            ..GradientPaint::linear(center, center, stops)
        }
    }

    /// The color the ramp averages to across `[0, 1]`, in straight linear
    /// light, its alpha scaled by `alpha`: what a part draws in when its
    /// gradient cannot.
    pub fn mean(&self, alpha: f32) -> Rgba {
        let mut sum = [0.0f32; 4];
        let mut add = |c: Rgba, w: f32| {
            for (s, v) in sum.iter_mut().zip([c.r, c.g, c.b, c.a]) {
                *s += v * w;
            }
        };
        let (Some(first), Some(last)) = (self.stops.first(), self.stops.last()) else {
            return Rgba::new(0.0, 0.0, 0.0, 0.0);
        };
        add(first.color, first.offset.clamp(0.0, 1.0));
        add(last.color, 1.0 - last.offset.clamp(0.0, 1.0));
        for pair in self.stops.windows(2) {
            let (a, b) = (&pair[0], &pair[1]);
            let span = b.offset.clamp(0.0, 1.0) - a.offset.clamp(0.0, 1.0);
            add(a.color, span * 0.5);
            add(b.color, span * 0.5);
        }
        Rgba::new(sum[0], sum[1], sum[2], sum[3] * alpha.max(0.0))
    }

    /// This paint seen through `m`, a map of the paint's space: its points
    /// carried, a linear ramp's isolines kept parallel where they land, a
    /// radial ramp's circles drawn as the ellipses `m` makes of them.
    #[must_use]
    pub fn placed(&self, m: &Affine2) -> GradientPaint {
        let at = |p: Point| {
            let q = m.transform_point(Vec2::new(p.x, p.y));
            Point::new(q.x, q.y)
        };
        let mut g = self.clone();
        g.p0 = at(self.p0);
        match self.kind {
            GradientKind::Linear => {
                // `t = (p - p0) · w`: `w` is carried by the inverse transpose.
                let (dx, dy) = (self.p1.x - self.p0.x, self.p1.y - self.p0.y);
                let len2 = dx * dx + dy * dy;
                g.p1 = match m.invert() {
                    Some(inv) if len2 > 0.0 => {
                        let w = [
                            (inv.a * dx + inv.b * dy) / len2,
                            (inv.c * dx + inv.d * dy) / len2,
                        ];
                        let w2 = w[0] * w[0] + w[1] * w[1];
                        if w2 > 0.0 {
                            Point::new(g.p0.x + w[0] / w2, g.p0.y + w[1] / w2)
                        } else {
                            g.p0
                        }
                    }
                    _ => at(self.p1),
                };
            }
            GradientKind::Radial => {
                let (x, y) = (m.a * m.a + m.b * m.b, m.c * m.c + m.d * m.d);
                let tol = 1e-5 * x.max(y);
                let similar = (x - y).abs() <= tol && (m.a * m.c + m.b * m.d).abs() <= tol;
                match self.radial {
                    // A circle stays a circle under a turn, a mirror and an
                    // even scale.
                    None if similar => g.p1.x *= x.sqrt(),
                    shape => {
                        let s = shape.unwrap_or(RadialShape::CIRCLE);
                        let lin = Mat2::from_cols_array([m.a, m.b, m.c, m.d]);
                        g.radial = Some(RadialShape {
                            axes: lin.mul(&s.axes),
                            ..s
                        });
                    }
                }
            }
            GradientKind::Sweep => {
                let (sin, cos) = self.p1.x.sin_cos();
                let v = m.transform_vector(Vec2::new(cos, sin));
                g.p1.x = v.y.atan2(v.x);
            }
        }
        g
    }

    /// The ramp's parameter at `p`, before its extend folds it; `None`
    /// where a radial ramp's circles do not reach.
    pub fn t_at(&self, p: Point) -> Option<f32> {
        let (dx, dy) = (p.x - self.p0.x, p.y - self.p0.y);
        match self.kind {
            GradientKind::Linear => {
                let (ax, ay) = (self.p1.x - self.p0.x, self.p1.y - self.p0.y);
                Some((dx * ax + dy * ay) / (ax * ax + ay * ay).max(1e-12))
            }
            GradientKind::Radial => {
                let (points, f) = radial_lanes(self.p0, self.p1.x, self.radial.as_ref());
                let (rx, ry) = (p.x - points[0], p.y - points[1]);
                let q = [f[0] * rx + f[2] * ry, f[1] * rx + f[3] * ry];
                conic_t(q, points[2], points[3])
            }
            GradientKind::Sweep => {
                let turn = (dy.atan2(dx) - self.p1.x) / std::f32::consts::TAU;
                Some(turn - turn.floor())
            }
        }
    }

    /// Where each point lies in this paint's ramp, as the affine map
    /// `[a, b, c, d, e, f]` taking `(x, y)` to `(a·x + c·y + e, b·x + d·y + f)`,
    /// and the ramp's constants: a radial ramp's start circle, a sweep's
    /// start angle.
    pub(crate) fn ramp_map(&self) -> ([f32; 6], [f32; 2]) {
        let (x0, y0) = (self.p0.x, self.p0.y);
        match self.kind {
            GradientKind::Linear => {
                let (dx, dy) = (self.p1.x - x0, self.p1.y - y0);
                let len2 = (dx * dx + dy * dy).max(1e-12);
                let (ax, ay) = (dx / len2, dy / len2);
                ([ax, 0.0, ay, 0.0, -(ax * x0 + ay * y0), 0.0], [0.0; 2])
            }
            GradientKind::Radial => {
                let (points, f) = radial_lanes(self.p0, self.p1.x, self.radial.as_ref());
                let (ox, oy) = (points[0], points[1]);
                (
                    [
                        f[0],
                        f[1],
                        f[2],
                        f[3],
                        -(f[0] * ox + f[2] * oy),
                        -(f[1] * ox + f[3] * oy),
                    ],
                    [points[2], points[3]],
                )
            }
            GradientKind::Sweep => ([1.0, 0.0, 0.0, 1.0, -x0, -y0], [self.p1.x, 0.0]),
        }
    }

    /// This paint's instance lanes put on `inst`, the instance of
    /// [`over`](Self::over): a radial ramp's start circle and ellipse.
    pub(crate) fn shape(&self, inst: &mut GradientInstance) {
        if self.kind == GradientKind::Radial {
            (inst.points, inst.frame) = radial_lanes(self.p0, self.p1.x, self.radial.as_ref());
        }
    }

    /// This gradient over `rect`, its stops' alpha scaled by `alpha`.
    pub fn over(&self, rect: Rect, alpha: f32) -> Gradient {
        let mut stops = self.stops.clone();
        if alpha < 1.0 {
            for stop in &mut stops {
                stop.color.a *= alpha.max(0.0);
            }
        }
        Gradient {
            rect,
            kind: self.kind,
            extend: self.extend,
            p0: self.p0,
            p1: self.p1,
            stops,
            interp: self.interp,
            mask: None,
        }
    }
}

/// A soft shadow cast by an arbitrary [`Path`] silhouette.
///
/// There is no closed form for a general outline, so the shadow is the
/// path's own coverage rasterized into a mask page: grown or shrunk by
/// `spread`, blurred by `sigma` (three box blurs, near the Gaussian the
/// analytic shadows integrate), tinted by `color`. The mask is kept while
/// the outline, the blur and the spread hold still; a drop shadow's
/// `offset` and `color` move and tint it without rasterizing again. An
/// inner shadow is the part of the shape outside its hole (the outline
/// shrunk by `spread`, moved by `offset`, blurred), drawn over the fill.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct PathShadow {
    /// Shadow color (straight linear RGBA; `a` scales the whole ramp).
    pub color: Rgba,
    /// Shadow displacement in points.
    pub offset: [f32; 2],
    /// Blur standard deviation in points.
    pub sigma: f32,
    /// Silhouette grow (`+`) / shrink (`-`) in points, its corners rounded.
    pub spread: f32,
    /// `false` = drop shadow under the path; `true` = inner shadow.
    pub inner: bool,
}

/// A colored triangle mesh supplied directly by the caller (no tessellation).
///
/// `vertices`/`indices` are consumed as-is: each vertex carries a position, a
/// straight linear color, and an AA `edge` weight (`1` interior, `0` fringe),
/// exactly matching [`MeshVertex`]. This is the escape hatch for geometry Viso's
/// higher-level primitives don't cover; [`Path`] lowers into the same buffers.
///
/// The buffers are shared: a mesh drawn again, or drawn somewhere else
/// through its `place`, is neither copied nor diffed vertex by vertex.
#[derive(Debug, Clone, PartialEq)]
pub struct Mesh {
    /// The mesh vertices.
    pub vertices: Arc<[MeshVertex]>,
    /// Triangle-list indices into `vertices` (3 per triangle).
    pub indices: Arc<[u32]>,
    /// Where the vertices' positions go when drawn.
    pub place: MeshPlace,
    /// Whether its colors take the target's ordered dither, as a gradient's
    /// do, so a slow blend across a byte target does not band.
    pub dither: bool,
}

impl Mesh {
    /// A mesh of `vertices` and triangle-list `indices`, drawn where its
    /// positions say.
    pub fn new(vertices: impl Into<Arc<[MeshVertex]>>, indices: impl Into<Arc<[u32]>>) -> Self {
        Self {
            vertices: vertices.into(),
            indices: indices.into(),
            place: MeshPlace::IDENTITY,
            dither: false,
        }
    }

    /// The mesh drawn with its positions mapped by `place` after its own.
    pub fn placed(mut self, place: MeshPlace) -> Self {
        self.place = self.place.then(place);
        self
    }

    /// The mesh drawn through the target's ordered dither.
    pub fn dithered(mut self) -> Self {
        self.dither = true;
        self
    }
}

/// A stroked line's triangles from packed vertices: the line lane.
///
/// Each vertex holds its position as two unorm16 steps of `frame`, its
/// screen extrusion, its color in sRGB bytes and its distance along the
/// line, so a vertex is 24 bytes; the fragment antialiases the line's sides
/// from each vertex's offset across it and cuts its dashes from the
/// distance along it, so a dashed line is one strip of two vertices a
/// station, however many dashes it holds.
///
/// The buffers are shared, as a [`Mesh`]'s are: drawn again, or placed
/// elsewhere, nothing is copied.
#[derive(Debug, Clone, PartialEq)]
pub struct LineMesh {
    pub vertices: Arc<[LineVertex]>,
    /// Triangle-list indices into `vertices`.
    pub indices: Arc<[u32]>,
    /// Where a vertex's unorm16 position lands, before `place`.
    pub frame: MeshPlace,
    /// Where the framed positions go when drawn.
    pub place: MeshPlace,
}

impl LineMesh {
    /// The triangles `indices` of `vertices`, their positions in `frame`.
    pub fn new(
        vertices: impl Into<Arc<[LineVertex]>>,
        indices: impl Into<Arc<[u32]>>,
        frame: MeshPlace,
    ) -> Self {
        Self {
            vertices: vertices.into(),
            indices: indices.into(),
            frame,
            place: MeshPlace::IDENTITY,
        }
    }

    /// The frame whose unorm16 steps span `lo` to `hi`; a span under one
    /// unit (a level line, a lone point) is widened to one, so the frame
    /// stays invertible.
    pub fn frame_over(lo: [f32; 2], hi: [f32; 2]) -> MeshPlace {
        let step = |a: f32, b: f32| (b - a).max(1.0) / 65535.0;
        MeshPlace {
            scale: [step(lo[0], hi[0]), step(lo[1], hi[1])],
            offset: lo,
        }
    }

    /// Point `p` as the nearest unorm16 steps of `frame`.
    pub fn quantize(frame: MeshPlace, p: [f32; 2]) -> [u16; 2] {
        let q = |v: f32, k: usize| {
            ((v - frame.offset[k]) / frame.scale[k])
                .round()
                .clamp(0.0, 65535.0) as u16
        };
        [q(p[0], 0), q(p[1], 1)]
    }

    /// The lines drawn with their positions mapped by `place` after their own.
    pub fn placed(mut self, place: MeshPlace) -> Self {
        self.place = self.place.then(place);
        self
    }

    /// Where vertex `v` lies, before its extrusion: its frame and its place.
    pub fn position(&self, v: &LineVertex) -> [f32; 2] {
        let [x, y] = v.at();
        self.place
            .apply(self.frame.apply([f32::from(x), f32::from(y)]))
    }
}

/// A line's dash pattern as a vertex holds it: dash, gap, dash, gap, each in
/// quarters of the pattern's unit, up to 63.75 units; zero draws solid.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Hash)]
pub struct LineDash(pub u32);

impl LineDash {
    /// No dashes.
    pub const SOLID: LineDash = LineDash(0);

    /// The pattern of dash and gap lengths `lengths` (dash first, two or
    /// four of them), or solid when it has no gap or no dash.
    pub fn new(lengths: &[f32]) -> LineDash {
        let quarter = |v: f32| (v * 4.0).round().clamp(0.0, 255.0) as u32;
        let q: [u32; 4] = match lengths {
            [d, g] => [quarter(*d), quarter(*g), 0, 0],
            [d0, g0, d1, g1, ..] => [quarter(*d0), quarter(*g0), quarter(*d1), quarter(*g1)],
            _ => return LineDash::SOLID,
        };
        if q[0] + q[2] == 0 || q[1] + q[3] == 0 {
            return LineDash::SOLID;
        }
        LineDash(q[0] | (q[1] << 8) | (q[2] << 16) | (q[3] << 24))
    }

    /// Points `gap` units apart, drawn as round dots when the line rounds
    /// its dash ends; solid when `gap` is under a quarter.
    pub fn dots(gap: f32) -> LineDash {
        let quarters = (gap * 4.0).round().clamp(0.0, 255.0) as u32;
        LineDash(quarters << 8)
    }

    /// Its lengths, in pattern units.
    pub fn lengths(self) -> [f32; 4] {
        std::array::from_fn(|i| ((self.0 >> (i * 8)) & 255) as f32 * 0.25)
    }

    /// Whether it draws the line solid.
    pub fn is_solid(self) -> bool {
        self.0 == 0
    }
}

/// A mesh's positions mapped into place: scaled on each axis, then shifted.
/// Extrusions are screen offsets and are left alone.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct MeshPlace {
    pub scale: [f32; 2],
    pub offset: [f32; 2],
}

impl MeshPlace {
    /// Positions as they are.
    pub const IDENTITY: MeshPlace = MeshPlace {
        scale: [1.0, 1.0],
        offset: [0.0, 0.0],
    };

    /// `p` mapped.
    #[inline]
    pub fn apply(self, p: [f32; 2]) -> [f32; 2] {
        [
            p[0] * self.scale[0] + self.offset[0],
            p[1] * self.scale[1] + self.offset[1],
        ]
    }

    /// This mapping, then `next`.
    pub fn then(self, next: MeshPlace) -> MeshPlace {
        MeshPlace {
            scale: [self.scale[0] * next.scale[0], self.scale[1] * next.scale[1]],
            offset: next.apply(self.offset),
        }
    }

    /// Whether it maps nothing.
    pub fn is_identity(self) -> bool {
        self == MeshPlace::IDENTITY
    }
}

/// A 3D scene's slot in a [`Renderer`](crate::Renderer): where
/// [`Renderer::swap_scene`](crate::Renderer::swap_scene) hands it a frame and
/// a [`SceneDraw`] names it.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct SceneSlot(pub u32);

/// A 3D scene drawn into a rect: the slot's frame rendered at the
/// rect's device-pixel size and composited like an image.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct SceneDraw {
    /// Destination rectangle, in points.
    pub rect: Rect,
    pub slot: SceneSlot,
    /// The revision of the frame the slot holds. A new revision redraws the
    /// rect, so a draw that shows a new frame must carry a new revision.
    pub revision: u64,
    /// The rounded rectangle the scene is masked to; `None` shows all of
    /// `rect`.
    pub mask: Option<RoundMask>,
}

/// A user program's slot in a [`Renderer`](crate::Renderer): where
/// [`Renderer::set_program`](crate::Renderer::set_program) installs it and a
/// [`ShaderDraw`] names it.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct ProgramSlot(pub u32);

/// The images a [`ShaderDraw`] binds, by its program's texture slots: slot
/// `i` holds the program's texture parameter `i`, the slots past the
/// program's textures `None`.
pub type ProgramTextures = [Option<TextureId>; PROGRAM_TEXTURES as usize];

/// A box painted by a user program of the brush profile.
///
/// `params` is one instance of the program with its parameters encoded
/// (`BrushLayout::encode`); the renderer copies it, writes the box into its
/// `rect_pos`/`rect_size` — in the space of the target it draws into, so an
/// offscreen layer's origin is already subtracted — and the target's size into
/// `viewport_size`. Shared, so re-emitting an unchanged node clones a pointer.
/// `textures` are the images it samples, bound with the program's samplers; a
/// draw missing one of its program's draws nothing.
///
/// The program's output is opaque to the renderer, so a group opacity around it
/// is never folded into it: the group renders offscreen instead.
#[derive(Debug, Clone, PartialEq)]
pub struct ShaderDraw {
    pub rect: Rect,
    pub program: ProgramSlot,
    pub params: Arc<[u8]>,
    pub textures: ProgramTextures,
}

/// Renderer-facing primitive. This expresses *only* what the renderer needs —
/// it is neither a component nor a node. One node may emit several
/// primitives; primitives of the same kind may batch into one draw call.
///
/// The primitive stream is **flat**: [`Primitive::Layer`] pushes a clip and
/// [`Primitive::LayerEnd`] pops it (a push/pop clip stack). Nested layers intersect their
/// clip rects. This keeps `Vec<Primitive>` batchable rather than a recursive
/// tree.
///
/// Every variant carries its draw data; the few large, rare ones out of line,
/// so every other primitive in a stream takes what a leaf needs.
#[derive(Debug, Clone, PartialEq)]
pub enum Primitive {
    /// A rounded/bordered rectangle.
    Quad(Quad),
    /// Many rounded/bordered rectangles drawn as one.
    Quads(QuadBatch),
    /// A rounded rectangle with an independent radius per corner.
    AnalyticRRect(AnalyticRRect),
    /// An axis-aligned ellipse/circle.
    AnalyticEllipse(AnalyticEllipse),
    /// A capsule/stadium (rounded box, corner radius = smaller half-extent).
    AnalyticCapsule(AnalyticCapsule),
    /// A stroked line segment defined by two endpoints, with cap/join.
    AnalyticLine(AnalyticLine),
    /// A run of shaped glyphs sampling a single-channel A8 coverage atlas.
    GlyphRun(GlyphRunDraw),
    /// A textured image sampled into a rect.
    Image(ImageDraw),
    /// A linear/radial/sweep gradient fill over an axis-aligned rect.
    Gradient(Gradient),
    /// A soft drop shadow for an analytic shape, drawn by the shadow fast lane.
    AnalyticShadow(AnalyticShadow),
    /// A frosted material surface: a blurred backdrop, tinted, grained and masked
    /// to the surface's own rounded rect, plus its border ring.
    Frosted(Box<FrostedMaterial>),
    /// A filled/stroked vector path.
    Path(Box<Path>),
    /// A colored triangle mesh.
    Mesh(Mesh),
    /// A grid of colored points over a box, the colors running smoothly
    /// between them.
    MeshGradient(crate::mesh_gradient::MeshGradient),
    /// A box's border beyond one width and one color: each side its own,
    /// dashed or dotted, laid inside, astride or outside the edge, painted
    /// with a gradient. A plain one draws as an [`AnalyticRRect`]'s border.
    Border(Box<crate::border::BoxBorder>),
    /// A stroked line's strip of packed vertices, dashed per fragment.
    Lines(LineMesh),
    /// A box painted by a user program.
    Shader(Box<ShaderDraw>),
    /// A 3D scene, rendered into its own target and composited into a rect.
    Scene(SceneDraw),
    /// Push a clip/compositing layer. Following primitives are constrained to
    /// its clip (intersected with any enclosing layer's clip) until the matching
    /// [`Primitive::LayerEnd`]. A `LayerClip::opacity < 1` layer additionally
    /// renders its subtree offscreen and composites it back at that opacity.
    Layer(LayerClip),
    /// Attach one per-pixel color effect to the layer just opened.
    ///
    /// Valid only immediately after [`Primitive::Layer`], before that layer's
    /// content: a run of these markers is the layer's effect chain, applied in
    /// stream order. Consecutive matrix-expressible effects fuse into one op, so
    /// a chain costs render-target passes only where the math genuinely cannot
    /// merge (see [`fuse`](crate::color_effect::fuse)). Anywhere else in the
    /// stream the marker is ignored.
    ColorEffect(Box<ColorEffect>),
    /// Set the blend mode the layer just opened composites with.
    ///
    /// Same placement rule as [`Primitive::ColorEffect`]: valid only in the marker
    /// run immediately after [`Primitive::Layer`], and ignored anywhere else. The
    /// markers may interleave freely; the *last* `Blend` in the run wins, and the
    /// default without one is [`Blend::SrcOver`](crate::blend::Blend::SrcOver).
    ///
    /// Anything but `SrcOver` isolates: the layer is composited as a unit through
    /// the dedicated advanced-blend pipeline against a bounded snapshot of what is
    /// behind it, so the common `SrcOver` pipeline stays untouched.
    Blend(Blend),
    /// Draw the layer just opened as ink that reads whatever lies behind it:
    /// its coverage in the light color over dark, in the dark one over light.
    ///
    /// Same placement rule as [`Primitive::ColorEffect`], the last one in the
    /// run winning over it and over a [`Primitive::Blend`]. The layer is
    /// isolated and composited against a bounded snapshot of what is behind
    /// it, as an advanced blend is, the choice made from the snapshot's mean
    /// light, so the ink of one layer is one color. A layer that cannot
    /// snapshot (nested in another offscreen one) draws as it is.
    Ink(Ink),
    /// Round the clip of the layer just opened: its clip rect with these
    /// corners.
    ///
    /// Same placement rule as [`Primitive::ColorEffect`]: valid only in the
    /// marker run immediately after [`Primitive::Layer`], ignored anywhere
    /// else, the last one in the run winning. Sharp corners clip by scissor as
    /// a plain layer does. A rounded layer that asks for nothing else, two
    /// deep at most in a pass, is drawn in its parent's pass with every draw
    /// under it covering only what the rounded box keeps; otherwise it renders
    /// offscreen and composites through the rounded mask.
    ClipCorners(Corners),
    /// Draw the layer just opened offscreen, whatever else it asks for, so
    /// what composites into it — an erasing layer's cut — lands on its own
    /// content and never on what lies behind it.
    ///
    /// Same placement rule as [`Primitive::ColorEffect`]: valid only in the
    /// marker run immediately after [`Primitive::Layer`], ignored anywhere
    /// else.
    Isolate,
    /// Draw the layer just opened offscreen, whatever else it asks for, and
    /// keep what it draws from frame to frame while its content holds still:
    /// a subtree costly to draw composites as the image it drew.
    ///
    /// Same placement rule as [`Primitive::ColorEffect`]: valid only in the
    /// marker run immediately after [`Primitive::Layer`], ignored anywhere
    /// else.
    Snapshot,
    /// Draw the layer just opened offscreen and composite it through a
    /// homography: the plane it drew seen in perspective, a card turned
    /// about an axis in its own plane.
    ///
    /// Same placement rule as [`Primitive::ColorEffect`]: valid only in the
    /// marker run immediately after [`Primitive::Layer`], ignored anywhere
    /// else, the last one in the run winning. A projected layer composites
    /// source-over at its opacity, through its rounded clip; a blend mode, an
    /// erase or a program it asks for besides is not drawn. A projected layer
    /// in another flattens into it: there is no shared depth between planes.
    Project(Projection),
    /// Draw the layer just opened offscreen and composite it through a
    /// program: `draw`'s brush paints over the layer's content box, its
    /// first texture left `None` bound to what the layer drew (sampled with
    /// the `uv` the box gives it). A paint hook for any content (text, paths,
    /// SVG) and a brush's second pass over what an earlier one drew.
    ///
    /// The draw's `rect` is not read: it covers the layer's content. A
    /// program that samples no texture, or whose textures are all given,
    /// leaves the marker unread. Same placement rule as
    /// [`Primitive::ColorEffect`], the last one in the run winning; a
    /// layer composited through a program takes no blend mode and not its
    /// own opacity (a translucent layer around it fades it).
    LayerProgram(Box<ShaderDraw>),
    /// Run a filter over what the layer just opened draws, before its blur
    /// and its color effects: an erosion or dilation, turbulence over its
    /// shape, the content displaced by turbulence.
    ///
    /// Same placement rule as [`Primitive::ColorEffect`]: valid only in the
    /// marker run immediately after [`Primitive::Layer`], ignored anywhere
    /// else. Several run in stream order. The layer draws offscreen, and its
    /// content is held as far as a dilation or a displacement reaches.
    LayerFilter(Box<crate::layer_filter::LayerFilter>),
    /// Pop the most recent [`Primitive::Layer`] clip (and, for a translucent
    /// layer, close its offscreen pass and emit the composite).
    LayerEnd,
    /// Open transform root `slot`: what follows, up to the matching
    /// [`Primitive::TransformEnd`], moves with that root. Geometry is
    /// written as of the frame it was painted; when only the roots' places
    /// change, [`Renderer::set_transforms`] maps the draws of each root to its
    /// place, so a scroll, slide, zoom or spin re-encodes draws and rewrites no
    /// instance. Roots nest; a clip opened inside a root moves with it.
    ///
    /// [`Renderer::set_transforms`]: crate::Renderer::set_transforms
    Transform(TransformSlot),
    /// Close the most recent [`Primitive::Transform`].
    TransformEnd,
}

/// A transform root's index in the place table handed to
/// [`Renderer::set_transforms`](crate::Renderer::set_transforms).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct TransformSlot(pub u32);

impl From<FrostedMaterial> for Primitive {
    fn from(material: FrostedMaterial) -> Self {
        Primitive::Frosted(Box::new(material))
    }
}

impl From<Path> for Primitive {
    fn from(path: Path) -> Self {
        Primitive::Path(Box::new(path))
    }
}

impl From<ShaderDraw> for Primitive {
    fn from(draw: ShaderDraw) -> Self {
        Primitive::Shader(Box::new(draw))
    }
}

impl From<ColorEffect> for Primitive {
    fn from(effect: ColorEffect) -> Self {
        Primitive::ColorEffect(Box::new(effect))
    }
}

impl Primitive {
    /// Whether it annotates the layer it follows rather than drawing: a color
    /// effect, blend, rounded clip, isolation, snapshot, projection, program
    /// or filter, read as how the layer is drawn.
    pub(crate) fn is_layer_marker(&self) -> bool {
        matches!(
            self,
            Primitive::ColorEffect(_)
                | Primitive::Blend(_)
                | Primitive::Ink(_)
                | Primitive::ClipCorners(_)
                | Primitive::Isolate
                | Primitive::Snapshot
                | Primitive::Project(_)
                | Primitive::LayerProgram(_)
                | Primitive::LayerFilter(_)
        )
    }

    /// Whether it draws a color an sRGB surface cannot show: a channel
    /// below 0 (a color outside sRGB's gamut, as linear sRGB holds a Display
    /// P3 one) or past 1 (light past SDR white). A frame holding one asks for
    /// an extended-range surface.
    pub fn extends_range(&self) -> bool {
        // A sign bit set, or the largest channel past 1: one test each.
        let wide = |c: &Rgba| {
            (c.r.to_bits() | c.g.to_bits() | c.b.to_bits()) >> 31 != 0
                || c.r.max(c.g).max(c.b) > 1.0
        };
        let quad = |q: &Quad| wide(&q.color) || (q.border.width > 0.0 && wide(&q.border.color));
        match self {
            Primitive::Quad(q) => quad(q),
            Primitive::Quads(b) => b.quads.iter().any(quad),
            Primitive::AnalyticRRect(r) => wide(&r.color),
            Primitive::AnalyticEllipse(e) => wide(&e.color),
            Primitive::AnalyticCapsule(c) => wide(&c.color),
            Primitive::AnalyticLine(l) => wide(&l.color),
            Primitive::AnalyticShadow(s) => wide(&s.color),
            Primitive::GlyphRun(g) => wide(&g.color),
            Primitive::Gradient(g) => g.stops.iter().any(|s| wide(&s.color)),
            Primitive::Path(p) => {
                p.fill.as_ref().is_some_and(wide)
                    || p.stroke.as_ref().is_some_and(|s| wide(&s.color))
            }
            Primitive::Border(b) => b.colors.iter().any(wide),
            _ => false,
        }
    }

    /// The brightest any color [`extends_range`](Self::extends_range) looks
    /// at reaches, relative to SDR white; `0` where it draws none.
    pub fn peak(&self) -> f32 {
        let quad = |q: &Quad| {
            let border = match q.border.width > 0.0 {
                true => q.border.color.peak(),
                false => 0.0,
            };
            q.color.peak().max(border)
        };
        let most = |colors: &mut dyn Iterator<Item = f32>| colors.fold(0.0, f32::max);
        match self {
            Primitive::Quad(q) => quad(q),
            Primitive::Quads(b) => most(&mut b.quads.iter().map(quad)),
            Primitive::AnalyticRRect(r) => r.color.peak(),
            Primitive::AnalyticEllipse(e) => e.color.peak(),
            Primitive::AnalyticCapsule(c) => c.color.peak(),
            Primitive::AnalyticLine(l) => l.color.peak(),
            Primitive::AnalyticShadow(s) => s.color.peak(),
            Primitive::GlyphRun(g) => g.color.peak(),
            Primitive::Gradient(g) => most(&mut g.stops.iter().map(|s| s.color.peak())),
            Primitive::Path(p) => {
                let fill = p.fill.as_ref().map_or(0.0, |c| c.peak());
                fill.max(p.stroke.as_ref().map_or(0.0, |s| s.color.peak()))
            }
            Primitive::Border(b) => most(&mut b.colors.iter().map(|c| c.peak())),
            _ => 0.0,
        }
    }

    /// It drawn as an sRGB display can show it: each color
    /// [`extends_range`](Self::extends_range) looks at mapped into sRGB
    /// ([`Rgba::gamut_mapped`]).
    pub fn gamut_mapped(&self) -> Primitive {
        self.colors_mapped(Rgba::gamut_mapped)
    }

    /// It drawn as a display lighting at most `headroom` times SDR white
    /// can show it: each color [`extends_range`](Self::extends_range) looks
    /// at with its light past that scaled down to it
    /// ([`Rgba::light_mapped`]).
    pub fn light_mapped(&self, headroom: f32) -> Primitive {
        self.colors_mapped(|c| c.light_mapped(headroom))
    }

    /// It with each color [`extends_range`](Self::extends_range) looks at
    /// mapped by `f`.
    fn colors_mapped(&self, f: impl Fn(Rgba) -> Rgba) -> Primitive {
        let map = |c: &mut Rgba| *c = f(*c);
        let quad = |q: &mut Quad| {
            map(&mut q.color);
            map(&mut q.border.color);
        };
        let mut out = self.clone();
        match &mut out {
            Primitive::Quad(q) => quad(q),
            Primitive::Quads(b) => {
                let mut quads = b.quads.to_vec();
                quads.iter_mut().for_each(quad);
                b.quads = quads.into();
            }
            Primitive::AnalyticRRect(r) => map(&mut r.color),
            Primitive::AnalyticEllipse(e) => map(&mut e.color),
            Primitive::AnalyticCapsule(c) => map(&mut c.color),
            Primitive::AnalyticLine(l) => map(&mut l.color),
            Primitive::AnalyticShadow(s) => map(&mut s.color),
            Primitive::GlyphRun(g) => map(&mut g.color),
            Primitive::Gradient(g) => g.stops.iter_mut().for_each(|s| map(&mut s.color)),
            Primitive::Path(p) => {
                let p = &mut **p;
                p.fill.iter_mut().for_each(map);
                p.stroke.iter_mut().for_each(|s| map(&mut s.color));
            }
            Primitive::Border(b) => b.colors.iter_mut().for_each(map),
            _ => {}
        }
        out
    }

    /// What it draws, lowercase, for an inspector's readout.
    pub fn label(&self) -> &'static str {
        match self {
            Primitive::Quad(_) => "quad",
            Primitive::AnalyticRRect(_) => "rrect",
            Primitive::AnalyticEllipse(_) => "ellipse",
            Primitive::AnalyticCapsule(_) => "capsule",
            Primitive::AnalyticLine(_) => "line",
            Primitive::GlyphRun(_) => "glyphs",
            Primitive::Image(_) => "image",
            Primitive::Gradient(_) => "gradient",
            Primitive::AnalyticShadow(_) => "shadow",
            Primitive::Frosted(_) => "material",
            Primitive::Path(_) => "path",
            Primitive::Mesh(_) => "mesh",
            Primitive::MeshGradient(_) => "mesh gradient",
            Primitive::Border(_) => "border",
            Primitive::Lines(_) => "lines",
            Primitive::Quads(_) => "quads",
            Primitive::Shader(_) => "shader",
            Primitive::Scene(_) => "scene",
            Primitive::Layer(_) => "layer",
            Primitive::ColorEffect(_) => "color_effect",
            Primitive::Blend(_) => "blend",
            Primitive::Ink(_) => "ink",
            Primitive::ClipCorners(_) => "clip_corners",
            Primitive::Isolate => "isolate",
            Primitive::Snapshot => "snapshot",
            Primitive::Project(_) => "project",
            Primitive::LayerEnd => "layer_end",
            Primitive::Transform(_) => "transform",
            Primitive::TransformEnd => "transform_end",
            Primitive::LayerProgram(_) => "layer_program",
            Primitive::LayerFilter(_) => "layer_filter",
        }
    }
}

/// GPU instance for the Quad built-in shader.
///
/// Field names/formats match [`quad_schema`] and the headless `fill_quad`
/// reader. Colors are **straight** (non-premultiplied) linear RGBA — the
/// backend premultiplies. `#[repr(C)]` with only 4-byte-aligned scalars, so the
/// derive's `offset_of!`-based layout has no padding surprises.
#[repr(C)]
#[derive(Debug, Clone, Copy, PartialEq, GpuPod)]
pub struct QuadInstance {
    /// Top-left corner in points.
    pub rect_pos: [f32; 2],
    /// Width/height in points.
    pub rect_size: [f32; 2],
    /// Straight linear RGBA fill.
    pub color: [f32; 4],
    /// Corner radius in points.
    pub radius: f32,
    /// Border stroke width in points (0 = none).
    pub border_width: f32,
    /// Straight linear RGBA border color.
    pub border_color: [f32; 4],
}

/// GPU instance for the AnalyticRRect built-in shader.
///
/// Field names/formats match [`analytic_rrect_schema`] and the headless
/// `fill_analytic_rrect` reader. Identical to [`QuadInstance`] except `radius` is
/// a per-corner `[f32; 4]` (`left_top`, `right_top`, `right_bottom`,
/// `left_bottom`) rather than a scalar. Colors are **straight** (non-premultiplied)
/// linear RGBA — the backend premultiplies. `#[repr(C)]` with only 4-byte-aligned
/// scalars/vectors, so the derive's `offset_of!`-based layout has no padding
/// surprises.
#[repr(C)]
#[derive(Debug, Clone, Copy, PartialEq, GpuPod)]
pub struct AnalyticRRectInstance {
    /// Top-left corner in points.
    pub rect_pos: [f32; 2],
    /// Width/height in points.
    pub rect_size: [f32; 2],
    /// Straight linear RGBA fill.
    pub color: [f32; 4],
    /// Per-corner radii in pixels (`left_top`, `right_top`, `right_bottom`,
    /// `left_bottom`).
    pub radius: [f32; 4],
    /// Border stroke width in pixels (0 = none).
    pub border_width: f32,
    /// Straight linear RGBA border color.
    pub border_color: [f32; 4],
    /// The corners' [`CornerShape`] parameter.
    pub shape: f32,
}

/// GPU instance for the AnalyticEllipse built-in shader.
///
/// Field names/formats match [`analytic_ellipse_schema`] and the headless
/// `fill_analytic_ellipse` reader. The ellipse radii are derived from
/// `rect_size * 0.5` in the vertex stage, so there is no radius field. Colors are
/// **straight** (non-premultiplied) linear RGBA — the backend premultiplies.
/// `#[repr(C)]` with only 4-byte-aligned scalars/vectors, so the derive's
/// `offset_of!`-based layout has no padding surprises.
#[repr(C)]
#[derive(Debug, Clone, Copy, PartialEq, GpuPod)]
pub struct AnalyticEllipseInstance {
    /// Top-left corner in points.
    pub rect_pos: [f32; 2],
    /// Width/height in points.
    pub rect_size: [f32; 2],
    /// Straight linear RGBA fill.
    pub color: [f32; 4],
    /// Border stroke width in pixels (0 = none).
    pub border_width: f32,
    /// Straight linear RGBA border color.
    pub border_color: [f32; 4],
}

/// GPU instance for the AnalyticCapsule built-in shader.
///
/// Field names/formats match [`analytic_capsule_schema`] and the headless
/// `fill_analytic_capsule` reader. Byte-identical to [`AnalyticEllipseInstance`]:
/// the corner radius is derived as the smaller half-extent in the shader, so
/// there is no radius field. Colors are **straight** (non-premultiplied) linear
/// RGBA — the backend premultiplies. `#[repr(C)]` with only 4-byte-aligned
/// scalars/vectors, so the derive's `offset_of!`-based layout has no padding
/// surprises.
#[repr(C)]
#[derive(Debug, Clone, Copy, PartialEq, GpuPod)]
pub struct AnalyticCapsuleInstance {
    /// Top-left corner in points.
    pub rect_pos: [f32; 2],
    /// Width/height in points.
    pub rect_size: [f32; 2],
    /// Straight linear RGBA fill.
    pub color: [f32; 4],
    /// Border stroke width in pixels (0 = none).
    pub border_width: f32,
    /// Straight linear RGBA border color.
    pub border_color: [f32; 4],
}

/// GPU instance for the AnalyticLine built-in shader.
///
/// Field names/formats match [`analytic_line_schema`] and the headless
/// `fill_analytic_line` reader. `cap`/`join` are scalar `u32` enum codes
/// (cap: 0=butt 1=square 2=round; join: 0=miter 1=bevel 2=round). Colors are
/// **straight** (non-premultiplied) linear RGBA — the backend premultiplies.
/// `#[repr(C)]` with only 4-byte-aligned scalars/vectors, so the derive's
/// `offset_of!`-based layout has no padding: `p0`@0, `p1`@8, `width`@16,
/// `color`@20, `cap`@36, `join`@40, `miter_limit`@44, `border_width`@48,
/// `border_color`@52, stride 68.
#[repr(C)]
#[derive(Debug, Clone, Copy, PartialEq, GpuPod)]
pub struct AnalyticLineInstance {
    /// Segment start in points.
    pub p0: [f32; 2],
    /// Segment end in points.
    pub p1: [f32; 2],
    /// Stroke width in pixels.
    pub width: f32,
    /// Straight linear RGBA fill.
    pub color: [f32; 4],
    /// Cap code: 0=butt, 1=square, 2=round.
    pub cap: u32,
    /// Join code: 0=miter, 1=bevel, 2=round.
    pub join: u32,
    /// Miter limit as a multiple of the half-width.
    pub miter_limit: f32,
    /// Border stroke width in pixels (0 = none).
    pub border_width: f32,
    /// Straight linear RGBA border color.
    pub border_color: [f32; 4],
}

/// GPU instance for the AnalyticShadow built-in shader.
///
/// Field names/formats match [`analytic_shadow_schema`] and the headless
/// `fill_analytic_shadow` reader. `rect_pos`/`rect_size` are the source shape's
/// rect; `radius` is the per-corner rounding used only when `shape == 0`
/// (rounded box). `offset` displaces the shadow, `sigma` is the blur standard
/// deviation, `spread` grows/shrinks the silhouette, and `shape` selects the SDF
/// (0=rounded box, 1=ellipse, 2=capsule). `inner` selects the shadow side
/// (0=outer drop shadow, 1=inner shadow). `color` is **straight**
/// (non-premultiplied) linear RGBA — the backend premultiplies. `#[repr(C)]` with
/// only 4-byte-aligned scalars/vectors, so the derive's `offset_of!`-based layout
/// has no padding surprises.
#[repr(C)]
#[derive(Debug, Clone, Copy, PartialEq, GpuPod)]
pub struct ShadowInstance {
    /// Source shape top-left corner in points.
    pub rect_pos: [f32; 2],
    /// Source shape width/height in points.
    pub rect_size: [f32; 2],
    /// Straight linear RGBA shadow color.
    pub color: [f32; 4],
    /// Per-corner radii in pixels (`left_top`, `right_top`, `right_bottom`,
    /// `left_bottom`); used only when `shape == 0`.
    pub radius: [f32; 4],
    /// Shadow displacement in points.
    pub offset: [f32; 2],
    /// Blur standard deviation in pixels.
    pub sigma: f32,
    /// Silhouette grow/shrink in pixels.
    pub spread: f32,
    /// Silhouette code: 0=rounded box, 1=ellipse, 2=capsule.
    pub shape: u32,
    /// Shadow side: 0=outer drop shadow, 1=inner shadow.
    pub inner: u32,
}

/// GPU instance for the Gradient built-in shader.
///
/// Field names/formats match [`gradient_schema`] and the headless
/// `fill_gradient` reader. `kind` is the [`GradientKind`] code (0=linear,
/// 1=radial, 2=sweep) and `extend` the [`ExtendMode`] code (0=clamp, 1=repeat,
/// 2=mirror). `points` holds `p0` then `p1`, reused by kind — linear axis
/// endpoints, sweep `(center, (start_angle, _))`; a radial ramp's start
/// circle's center, then the end circle's distance from it and the start
/// circle's radius, in the frame `frame` takes an offset from that center
/// to, where the end circle is the unit circle. A position and a size go in
/// one four-lane field (`rect`, `mask`, `cover`), so the instance is 13
/// attributes: a GLES driver that counts `gl_VertexID` and `gl_InstanceID`
/// against its 16 still links it.
///
/// The ramp is resolved during lowering: when `use_lut != 0` the fragment stage
/// samples the LUT-atlas row at `(t, lut_v)`; when `use_lut == 0` it lerps the
/// two inline stops `color0`/`color1`, which — unlike every other instance's
/// straight-linear color — are stored **premultiplied** so the LUT and inline
/// paths blend identically with no branch. `#[repr(C)]` with only 4-byte-aligned
/// scalars/vectors, so the derive's `offset_of!`-based layout has no padding:
/// `rect`@0, `kind`@16, `extend`@20, `points`@24, `lut_v`@40, `use_lut`@44,
/// `color0`@48, `color1`@64, `mask`@80, `mask_radius`@96, `cover`@112,
/// `mask_shape`@128, `frame`@132, stride 148.
#[repr(C)]
#[derive(Debug, Clone, Copy, PartialEq, GpuPod)]
pub struct GradientInstance {
    /// The filled rect in points: its top-left, then its width and height.
    pub rect: [f32; 4],
    /// Kind code: 0=linear, 1=radial, 2=sweep.
    pub kind: u32,
    /// Extend code in the low byte: 0=clamp, 1=repeat, 2=mirror. Above it,
    /// how the target stores color, for the ordered dither that keeps a ramp
    /// from banding: 0 a float target (no dither), 1 sRGB bytes, 2 linear
    /// bytes, 3 sRGB 5:6:5.
    pub extend: u32,
    /// The gradient origin (linear start / radial start circle's center /
    /// sweep center), in points, then the kind's second parameter: linear
    /// end / the end circle's distance and the start circle's radius in
    /// `frame` / `(start_angle, _)`.
    pub points: [f32; 4],
    /// The LUT-atlas row's texture-`v` (used only when `use_lut != 0`).
    pub lut_v: f32,
    /// Whether the ramp is a baked LUT row (`1`) or the inline two-stop pair
    /// (`0`).
    pub use_lut: u32,
    /// First inline stop, **premultiplied** linear RGBA (used only when
    /// `use_lut == 0`).
    pub color0: [f32; 4],
    /// Last inline stop, **premultiplied** linear RGBA (used only when
    /// `use_lut == 0`).
    pub color1: [f32; 4],
    /// The rounded mask in points: its top-left, then its size.
    pub mask: [f32; 4],
    /// The mask's corner radii (left-top, right-top, right-bottom,
    /// left-bottom); all zero leaves the fill unmasked.
    pub mask_radius: [f32; 4],
    /// The coverage-page slot spanning the rect, as uv: its top-left, then
    /// its size, zero for a fill no coverage page shapes.
    pub cover: [f32; 4],
    /// The mask's corners' [`CornerShape`] parameter.
    pub mask_shape: f32,
    /// A radial ramp's frame, column-major: a point's offset from the start
    /// circle's center taken to where the end circle is the unit circle,
    /// its center along +x. Zero for the other kinds.
    pub frame: [f32; 4],
}

impl GradientInstance {
    /// One color over `rect`: a ramp whose two ends are `color`.
    pub(crate) fn flat(rect: Rect, color: Rgba) -> GradientInstance {
        let c = color.premultiply();
        GradientInstance {
            rect: [rect.x, rect.y, rect.w, rect.h],
            kind: GradientKind::Linear.as_u32(),
            extend: extend_as_u32(ExtendMode::Clamp),
            points: [rect.x, rect.y, rect.x + rect.w, rect.y],
            lut_v: 0.0,
            use_lut: 0,
            color0: [c.r, c.g, c.b, c.a],
            color1: [c.r, c.g, c.b, c.a],
            mask: [0.0; 4],
            mask_radius: [0.0; 4],
            cover: [0.0; 4],
            mask_shape: 1.0,
            frame: [0.0; 4],
        }
    }

    /// The same fill, its ramp and its mask, `by` points further up and
    /// left: where it lands in a pass whose origin is `by`. A radius or an
    /// angle does not move.
    #[must_use]
    pub fn rebased(mut self, by: [f32; 2]) -> GradientInstance {
        for pos in [&mut self.rect, &mut self.points, &mut self.mask] {
            pos[0] -= by[0];
            pos[1] -= by[1];
        }
        if self.kind == GradientKind::Linear.as_u32() {
            self.points[2] -= by[0];
            self.points[3] -= by[1];
        }
        self
    }
}

/// GPU instance for the Image built-in shader.
///
/// Field names/formats match [`image_schema`] and the headless `fill_image`
/// reader. `color` is a **straight** (non-premultiplied) linear RGBA tint;
/// the sampled texel is premultiplied (Viso texture convention) and the shader
/// combines them. `#[repr(C)]` with only 8-byte `[f32; 2]`/`[f32; 4]` fields, so
/// the derive's `offset_of!`-based layout has no padding surprises.
#[repr(C)]
#[derive(Debug, Clone, Copy, PartialEq, GpuPod)]
pub struct ImageInstance {
    /// Destination top-left in points.
    pub rect_pos: [f32; 2],
    /// Destination width/height in points.
    pub rect_size: [f32; 2],
    /// Source sub-rect origin in normalized texture coords.
    pub uv_pos: [f32; 2],
    /// Source sub-rect size in normalized texture coords.
    pub uv_size: [f32; 2],
    /// Straight linear RGBA tint (a = opacity).
    pub color: [f32; 4],
    /// Top-left of the rounded rect the draw is masked to, in points.
    pub mask_pos: [f32; 2],
    /// Width/height of the mask.
    pub mask_size: [f32; 2],
    /// The mask's corner radii (left-top, right-top, right-bottom,
    /// left-bottom); all `0` draws unmasked.
    pub mask_radius: [f32; 4],
    /// `(cos, sin)` of the turn about the rect's centre, clockwise on screen
    /// for a positive sine; `[1, 0]` draws it upright. The mask sits in the
    /// rect's unturned frame.
    pub turn: [f32; 2],
    /// The mask's corners' [`CornerShape`] parameter.
    pub mask_shape: f32,
    /// An HDR texture's peak and the light it is rolled off into, both
    /// relative to SDR white; `[0, 0]` shows the texels as they are.
    pub tone: [f32; 2],
    /// The texture's entry in the texture table the draw binds, where it
    /// binds one; unread by a draw that binds the texture itself.
    pub slot: f32,
    /// `1` paints the image in `color`, each texel's alpha scaled by its
    /// alpha; `0` multiplies the texels by it.
    pub recolor: f32,
}

impl ImageInstance {
    /// The same draw, and its mask, `by` points further up and left: where
    /// it lands in a pass whose origin is `by`.
    #[must_use]
    pub fn rebased(mut self, by: [f32; 2]) -> ImageInstance {
        for pos in [&mut self.rect_pos, &mut self.mask_pos] {
            pos[0] -= by[0];
            pos[1] -= by[1];
        }
        self
    }

    /// An unmasked draw of nothing, the base the other fields fill in.
    pub const UNMASKED: ImageInstance = ImageInstance {
        rect_pos: [0.0; 2],
        rect_size: [0.0; 2],
        uv_pos: [0.0; 2],
        uv_size: [0.0; 2],
        color: [0.0; 4],
        mask_pos: [0.0; 2],
        mask_size: [0.0; 2],
        mask_radius: [0.0; 4],
        turn: [1.0, 0.0],
        mask_shape: 1.0,
        tone: [0.0; 2],
        slot: 0.0,
        recolor: 0.0,
    };

    /// The axis-aligned box the draw covers, in points: its rect, or where it
    /// is turned, the box around the turned rect.
    pub fn bounds(&self) -> Rect {
        turned_bounds(
            Rect {
                x: self.rect_pos[0],
                y: self.rect_pos[1],
                w: self.rect_size[0],
                h: self.rect_size[1],
            },
            self.turn,
        )
    }

    /// This draw masked to `mask`, or unmasked for `None` or sharp corners
    /// — a sharp box masks nothing a clip does not already.
    pub fn masked(mut self, mask: Option<RoundMask>) -> ImageInstance {
        match mask {
            Some(mask) if !mask.radius.is_sharp() => {
                let rect = mask.rect;
                self.mask_pos = [rect.x, rect.y];
                self.mask_size = [rect.w, rect.h];
                self.mask_radius = mask.radius.normalized(rect.w, rect.h).to_array();
                self.mask_shape = mask.radius.shape.k();
            }
            _ => {
                self.mask_pos = [0.0; 2];
                self.mask_size = [0.0; 2];
                self.mask_radius = [0.0; 4];
                self.mask_shape = 1.0;
            }
        }
        self
    }
}

/// GPU instance for the Blur built-in shader.
///
/// Field names/formats match [`blur_schema`](viso_shader::blur_schema) and the
/// headless `fill_blur` reader. Like [`ImageInstance`] it draws one
/// `vertex_id`-generated full-target quad that samples a source texture, but
/// instead of a single tap it walks a separable Gaussian ladder: `dir` is the
/// per-tap step in normalized source uv (one axis, `(step, 0)` horizontal or
/// `(0, step)` vertical), `sigma` is the Gaussian standard deviation in source
/// texels, and `radius` is the tap count on each side of center. `#[repr(C)]`
/// with only 4-byte-aligned scalars/vectors, so the derive's `offset_of!`-based
/// layout has no padding — five `[f32; 2]` plus two `f32`, stride 48.
#[repr(C)]
#[derive(Debug, Clone, Copy, PartialEq, GpuPod)]
pub struct BlurInstance {
    /// Destination top-left in points.
    pub rect_pos: [f32; 2],
    /// Destination width/height in points.
    pub rect_size: [f32; 2],
    /// Source sub-rect origin in normalized texture coords.
    pub uv_pos: [f32; 2],
    /// Source sub-rect size in normalized texture coords.
    pub uv_size: [f32; 2],
    /// Per-tap step in normalized source uv along the blur axis.
    pub dir: [f32; 2],
    /// Gaussian standard deviation, in source texels.
    pub sigma: f32,
    /// Tap count on each side of the center sample.
    pub radius: f32,
}

/// GPU instance for the OutputEncode built-in shader: the quad covering the
/// surface, the sub-rect of the working target it samples, the dither step
/// (`0` for an 8-bit surface) and whether it encodes. Field names/formats
/// match `output_encode_schema` and the headless reader; stride 44.
#[repr(C)]
#[derive(Debug, Clone, Copy, PartialEq, GpuPod)]
pub struct OutputEncodeInstance {
    /// Destination top-left in points.
    pub rect_pos: [f32; 2],
    /// Destination width/height in points.
    pub rect_size: [f32; 2],
    /// Source sub-rect origin in normalized texture coords.
    pub uv_pos: [f32; 2],
    /// Source sub-rect size in normalized texture coords.
    pub uv_size: [f32; 2],
    /// One output step of ordered dither; `0` is none.
    pub dither: f32,
    /// `1` writes the sRGB encoding of each texel, into a surface that
    /// cannot encode; `2` extended sRGB's, unclamped, into a surface that
    /// holds it; `0` writes it as sampled, into one that encodes.
    pub encode: f32,
    /// What a texel written as sampled is scaled by: `1`, or for an extended
    /// surface whose SDR white is stored above 1 (scRGB), that value.
    pub gain: f32,
}

/// GPU instance for the ColorTransform built-in shader.
///
/// Field names/formats match [`color_transform_schema`] and the headless
/// `fill_color_transform` reader. This is the realization of one fused
/// [`ColorOp`](crate::color_effect::ColorOp): like [`ImageInstance`] it draws a
/// `vertex_id`-generated quad sampling a source texture, then maps each texel's
/// straight linear RGBA through the affine matrix (`row0..row3` times
/// `(r, g, b, a)` plus `offset`) and, when `gamma != 1`, raises RGB to that
/// power. One instance therefore carries a whole run of merged color effects.
/// `#[repr(C)]` with only 4-byte-aligned scalars/vectors, so the derive's
/// `offset_of!`-based layout has no padding — stride 116.
#[repr(C)]
#[derive(Debug, Clone, Copy, PartialEq, GpuPod)]
pub struct ColorTransformInstance {
    /// Destination top-left in points.
    pub rect_pos: [f32; 2],
    /// Destination width/height in points.
    pub rect_size: [f32; 2],
    /// Source sub-rect origin in normalized texture coords.
    pub uv_pos: [f32; 2],
    /// Source sub-rect size in normalized texture coords.
    pub uv_size: [f32; 2],
    /// Red output row: coefficients over `(r, g, b, a)`.
    pub row0: [f32; 4],
    /// Green output row.
    pub row1: [f32; 4],
    /// Blue output row.
    pub row2: [f32; 4],
    /// Alpha output row.
    pub row3: [f32; 4],
    /// Constant term per output channel (the matrix's fifth column).
    pub offset: [f32; 4],
    /// Per-channel RGB exponent applied after the matrix; `1.0` = none.
    pub gamma: f32,
}

/// GPU instance for the LayerFilter built-in shader: one pass of a layer's
/// [`LayerFilter`](crate::layer_filter::LayerFilter) or of a color op's
/// lookup, a full-target quad over the content.
///
/// Field names/formats match `layer_filter_schema` and the headless
/// `layer_filter` reader. `kind` is `0` lookup, `1` erode, `2` dilate, `3`
/// turbulence, `4` displacement; `flags` bit 0 fractal, bit 1 stitched, bit 2
/// noise in sRGB, bit 3 lookup or displacement in sRGB, bits 8..10 and 10..12
/// the displacement's channels. Stride 124, no padding.
#[repr(C)]
#[derive(Debug, Clone, Copy, PartialEq, GpuPod)]
pub struct LayerFilterInstance {
    /// Destination top-left in target texels.
    pub rect_pos: [f32; 2],
    /// Destination width/height in target texels.
    pub rect_size: [f32; 2],
    /// Source sub-rect origin in normalized texture coords.
    pub uv_pos: [f32; 2],
    /// Source sub-rect size in normalized texture coords.
    pub uv_size: [f32; 2],
    pub kind: u32,
    pub octaves: u32,
    pub flags: u32,
    /// A target texel to the noise's x: `dot(xy, texel) + z`.
    pub noise_x: [f32; 3],
    /// A target texel to the noise's y.
    pub noise_y: [f32; 3],
    /// Lattice cells a noise unit.
    pub frequency: [f32; 2],
    /// The stitched tile at the first octave: width, height, wrap x, wrap y.
    pub stitch: [f32; 4],
    /// Texels a pixel moves a channel unit past ½: x from the x channel, y
    /// from it, x from the y channel, y from it.
    pub displace: [f32; 4],
    /// A morphology's step between taps in uv, and its taps each side.
    pub taps: [f32; 3],
}

/// GPU instance for the Material built-in shader.
///
/// Field names/formats match [`material_schema`] and the headless `fill_material`
/// reader. The quad samples the shared blurred backdrop through `uv`, tints it
/// with the color rows of the fused color op and its gamma, adds the noise × a
/// grain hashed from the integer device pixel, multiplies by the coverage of the
/// glass's distance, and scales by the opacity.
///
/// One instance is therefore a whole frosted surface — no extra pass, target or
/// capture beyond the blurred-backdrop layer it replaces. Fourteen fields, so it
/// fits the sixteen vertex attributes GLES and WebGPU promise. `#[repr(C)]` with
/// only 4-byte-aligned scalars/vectors, so the derive's `offset_of!`-based layout
/// has no padding — stride 216.
#[repr(C)]
#[derive(Debug, Clone, Copy, PartialEq, GpuPod)]
pub struct MaterialInstance {
    /// Destination top-left and size in points.
    pub rect: [f32; 4],
    /// Backdrop sub-rect origin and size in normalized texture coords.
    pub uv: [f32; 4],
    /// The red output: coefficients over the straight `(r, g, b)`, then the
    /// constant.
    pub red: [f32; 4],
    /// The green output.
    pub green: [f32; 4],
    /// The blue output.
    pub blue: [f32; 4],
    /// Mask radii in points, ordered left-top, right-top, right-bottom,
    /// left-bottom — already normalized against the rect; when shapes melt,
    /// each shape's radius.
    pub radius: [f32; 4],
    /// The lens: refraction and bevel depth in points, already held within
    /// the surface, and dispersion; then the RGB exponent applied after the
    /// color rows (`1.0` = none).
    pub lens: [f32; 4],
    /// The glint: the light's direction (a unit vector), strength, and line
    /// width in points.
    pub glint: [f32; 4],
    /// The luminosity layer's amount and the luminance it gives way to, the
    /// grain amplitude (`0` = none) and the surface opacity, applied last.
    pub tone: [f32; 4],
    /// The adaptive tint: straight linear color and alpha, `0` alpha for
    /// none.
    pub adapt: [f32; 4],
    /// The glow: where (in the instance's space), how far, how strong; `0`
    /// strength for none.
    pub glow: [f32; 4],
    /// The first two melted shapes, each `x | y << 16, w | h << 16` in
    /// 16-bit fractions of the rect; a shape with no extent is none, and
    /// with none the rect is the glass alone.
    pub shapes01: [u32; 4],
    /// The last two.
    pub shapes23: [u32; 4],
    /// The corners' [`CornerShape`] parameter, and how near melted shapes
    /// blend.
    pub outline: [f32; 2],
}

/// The two colors of ink that reads what lies behind it: `light` over dark,
/// `dark` over light, each with its own alpha. Black and white read about
/// alike over a mean light near 0.46, so dark ink shows from 0.5 up, light
/// ink below 0.42, the two blending between.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Ink {
    pub light: Rgba,
    pub dark: Rgba,
}

/// GPU instance for the AdvancedBlend built-in shader.
///
/// Field names/formats match [`advanced_blend_schema`] and the headless
/// `fill_advanced_blend` reader. This is the realization of an isolated
/// [`Blend`](crate::blend::Blend) the fixed-function blender cannot express: the
/// quad samples *two* textures — the isolated layer at slot 0 through
/// `uv_pos`/`uv_size`, and a bounded snapshot of what is behind it at slot 1
/// through `dst_uv_pos`/`dst_uv_size` — evaluates the mode's compositing math in
/// the fragment, and writes the finished result with
/// [`BlendMode::Replace`](viso_gpu::BlendMode::Replace).
///
/// The two uv sub-rects are independent because the two textures are pooled
/// separately and cover different world rects. `mode` is
/// [`Blend::mode`](crate::blend::Blend::mode) — the whole 28-mode set shares one
/// pipeline and one draw, so an advanced blend costs no extra pass beyond the
/// layer's own offscreen and the shared destination snapshot. `opacity` is the
/// layer opacity folded into the source, which on premultiplied data is exactly a
/// coverage scale. An [`Ink`] layer composites as mode [`INK_MODE`], its two
/// colors in `light` and `dark`, through a pipeline that draws over the
/// target: it reads what lies behind it from a snapshot of its own or from the
/// capture of the glass it lies on, taken through the glass's look (`red` …
/// `tone`) to what the glass shows. Any other mode leaves those zero.
/// `#[repr(C)]` with only 4-byte-aligned scalars/vectors, so the derive's
/// `offset_of!`-based layout has no padding — six `[f32; 2]`, a `u32`, an
/// `f32` and eight `[f32; 4]`, stride 184.
#[repr(C)]
#[derive(Debug, Clone, Copy, PartialEq, Default, GpuPod)]
pub struct AdvancedBlendInstance {
    /// Destination top-left in points.
    pub rect_pos: [f32; 2],
    /// Destination width/height in points.
    pub rect_size: [f32; 2],
    /// Source (isolated layer) sub-rect origin in normalized texture coords.
    pub uv_pos: [f32; 2],
    /// Source sub-rect size in normalized texture coords.
    pub uv_size: [f32; 2],
    /// Destination (snapshot) sub-rect origin in normalized texture coords.
    pub dst_uv_pos: [f32; 2],
    /// Destination sub-rect size in normalized texture coords.
    pub dst_uv_size: [f32; 2],
    /// The blend discriminant — [`Blend::mode`](crate::blend::Blend::mode).
    pub mode: u32,
    /// Layer opacity folded into the source before blending.
    pub opacity: f32,
    /// An ink layer's color over dark, straight.
    pub light: [f32; 4],
    /// An ink layer's color over light, straight.
    pub dark: [f32; 4],
    /// The red output of the glass under an ink layer: coefficients over the
    /// straight `(r, g, b)`, then the constant.
    pub red: [f32; 4],
    /// Its green output.
    pub green: [f32; 4],
    /// Its blue output.
    pub blue: [f32; 4],
    /// Its adaptive tint: straight linear color and alpha, `0` alpha for
    /// none.
    pub adapt: [f32; 4],
    /// Where the whole glass lies in the capture, origin and size in
    /// normalized texture coords: what its adaptive tint reads.
    pub glass: [f32; 4],
    /// Its RGB exponent, its luminosity layer's amount and the luminance it
    /// gives way to, and its opacity: `0` opacity for no glass, the snapshot
    /// read as it is.
    pub tone: [f32; 4],
}

/// The [`AdvancedBlendInstance::mode`] of an [`Ink`] layer: past the 28 blend
/// modes.
pub const INK_MODE: u32 = 28;

/// GPU instance for the Projected built-in shader.
///
/// Field names/formats match [`projected_schema`] and the headless
/// `projected` reader: an offscreen layer's box and the sub-rect of its target
/// it drew into, taken through a homography (`hx`, `hy`, `ho`: where the x
/// axis, the y axis and the origin go, homogeneous) to where its plane is
/// seen, through its rounded mask (the box itself, with no radius, for
/// none), at the layer's opacity. `pad` grows the drawn box so the edge's
/// one-pixel ramp has room. `#[repr(C)]` with only 4-byte-aligned fields, so
/// the derive's `offset_of!`-based layout has no padding.
#[repr(C)]
#[derive(Debug, Clone, Copy, PartialEq, GpuPod)]
pub struct ProjectedInstance {
    /// The layer's box, top-left, in the coordinates its content is drawn in.
    pub rect_pos: [f32; 2],
    /// The layer's box, width/height.
    pub rect_size: [f32; 2],
    /// The sub-rect of the target it drew into, origin, in normalized texture
    /// coords.
    pub uv_pos: [f32; 2],
    /// That sub-rect's size.
    pub uv_size: [f32; 2],
    /// Where the homography takes the x axis.
    pub hx: [f32; 3],
    /// Where it takes the y axis.
    pub hy: [f32; 3],
    /// Where it takes the origin.
    pub ho: [f32; 3],
    /// Top-left of the rounded rect the layer is masked to, on its plane.
    pub mask_pos: [f32; 2],
    /// Width/height of the mask.
    pub mask_size: [f32; 2],
    /// The mask's corner radii (left-top, right-top, right-bottom,
    /// left-bottom).
    pub mask_radius: [f32; 4],
    /// The mask's corners' [`CornerShape`] parameter.
    pub mask_shape: f32,
    /// The layer's opacity.
    pub opacity: f32,
    /// How far the drawn box reaches past the layer's, on its plane.
    pub pad: f32,
}

/// GPU instance for the GlyphRun built-in shader.
///
/// Field names/formats match [`glyphrun_schema`] and the headless `fill_glyph`
/// reader. Structurally identical to [`ImageInstance`]: the sampled texel is
/// exact per-pixel coverage (the single-channel A8 atlas's R channel), which the
/// shader multiplies the run color by directly — no decode factor. `color` is a
/// **straight** (non-premultiplied) linear RGBA; the shader premultiplies.
/// `#[repr(C)]` with `f32` arrays and one trailing `f32`, so the derive's
/// `offset_of!`-based layout has no padding surprises.
#[repr(C)]
#[derive(Debug, Clone, Copy, PartialEq, GpuPod)]
pub struct GlyphInstance {
    /// Destination top-left in points.
    pub rect_pos: [f32; 2],
    /// Destination width/height in points.
    pub rect_size: [f32; 2],
    /// Atlas sub-rect origin in normalized texture coords.
    pub uv_pos: [f32; 2],
    /// Atlas sub-rect size in normalized texture coords.
    pub uv_size: [f32; 2],
    /// Straight linear RGBA color for the whole run (a = opacity).
    pub color: [f32; 4],
    /// The glyph's turn about its rect's centre, `(cos, sin)`; `(1, 0)`
    /// upright.
    pub turn: [f32; 2],
    /// The font smoothing a field glyph grows by
    /// ([`GlyphInstanceData::grow`]).
    pub grow: f32,
}

impl GlyphInstance {
    /// The axis-aligned box the glyph covers: its rect, or around it turned.
    pub fn bounds(&self) -> Rect {
        let rect = Rect::new(
            self.rect_pos[0],
            self.rect_pos[1],
            self.rect_size[0],
            self.rect_size[1],
        );
        turned_bounds(rect, self.turn)
    }
}

/// One vertex of the general triangle mesh built-in (shared by [`Path`] and
/// [`Mesh`]).
///
/// Field names/formats match [`mesh_schema`] and the headless mesh reader.
/// `color` is a **straight** (non-premultiplied) linear RGBA; the shader
/// premultiplies. `edge` is a coverage weight — `1` at interior vertices,
/// ramping to `0` at antialiased fringe vertices — interpolated across the
/// triangle and clamped to `[0, 1]` per fragment, so a vertex may weigh more
/// than `1` to put full coverage partway across a triangle. Unlike the
/// quad/image instance structs this is *per-vertex* data drawn as an indexed
/// triangle list, not a `vertex_id`-generated quad. `#[repr(C)]`, stride 36.
///
/// `extrude` is an offset in screen points added after the draw's place: the
/// place's rotation turns it, its scale never stretches it. A line built as a
/// centerline whose vertices extrude by its half-width keeps that width, and
/// a fringe extruded by half a point stays one point wide, under any zoom of
/// the transform root it moves with. Zero for ordinary geometry.
#[repr(C)]
#[derive(Debug, Clone, Copy, PartialEq, GpuPod)]
pub struct MeshVertex {
    /// Position in points, top-left origin.
    pub pos: [f32; 2],
    /// Straight linear RGBA.
    pub color: [f32; 4],
    /// Coverage-AA weight (`1` interior, `0` fringe; clamped per fragment).
    pub edge: f32,
    /// Screen offset in points, turned but never scaled by the draw's place.
    pub extrude: [f32; 2],
}

impl MeshVertex {
    /// A vertex at `pos` of straight linear `color` with coverage weight
    /// `edge`, not extruded.
    pub const fn new(pos: [f32; 2], color: [f32; 4], edge: f32) -> Self {
        Self {
            pos,
            color,
            edge,
            extrude: [0.0, 0.0],
        }
    }
}

/// A vertex of a path a gradient paints, 48 bytes: where it lies, its
/// coverage weight and screen offset as a [`MeshVertex`] has them, its place
/// in the ramp, and the ramp's constants, the same at every vertex of a draw.
#[repr(C)]
#[derive(Debug, Clone, Copy, PartialEq, GpuPod)]
pub(crate) struct PaintVertex {
    /// Position in points, top-left origin.
    pub pos: [f32; 2],
    /// Coverage-AA weight (`1` interior, `0` fringe; clamped per fragment).
    pub edge: f32,
    /// Screen offset in points, turned but never scaled by the draw's place.
    pub extrude: [f32; 2],
    /// The place in the ramp: a linear ramp's parameter in `x`, else the
    /// point the radial or sweep ramp is read at.
    pub ramp: [f32; 2],
    /// A radial ramp's start circle `(d, r0)`, or a sweep's start angle.
    pub conic: [f32; 2],
    /// The ramp's row in the gradient atlas.
    pub lut_v: f32,
    /// The alpha the ramp is scaled by.
    pub alpha: f32,
    /// The kind, the extend, then how the target stores color, a byte each.
    pub mode: u32,
}

/// A vertex of a [`LineMesh`], 24 bytes, its fields packed as the line
/// shader reads them; see [`LineVertex::new`].
#[repr(C)]
#[derive(Debug, Clone, Copy, PartialEq, GpuPod)]
pub struct LineVertex {
    /// The position's unorm16 steps of the mesh's frame, `x` in the low half.
    pub pos: u32,
    /// The screen offset in points, as two half floats.
    pub extrude: u32,
    /// Straight RGBA, the color sRGB-encoded, red in the low byte.
    pub color: u32,
    /// The distance along the line, in units of its dash pattern.
    pub dist: f32,
    /// Half the line's width and the vertex's offset across it, in points,
    /// as two half floats; a negative half width rounds the dash ends.
    pub shape: u32,
    /// The dash pattern, a [`LineDash`].
    pub dash: u32,
}

impl LineVertex {
    /// A vertex at frame steps `at`, extruded `extrude` points, of straight
    /// linear `color`, `dist` along its line, `across` points from its middle
    /// (signed), on a line `half_width` points wide each side dashed by
    /// `dash`, its dash ends round if `round`.
    #[allow(clippy::too_many_arguments)]
    pub fn new(
        at: [u16; 2],
        extrude: [f32; 2],
        color: [f32; 4],
        dist: f32,
        half_width: f32,
        across: f32,
        dash: LineDash,
        round: bool,
    ) -> Self {
        let halves = |a: f32, b: f32| {
            u32::from(viso_gpu::f32_to_f16(a)) | (u32::from(viso_gpu::f32_to_f16(b)) << 16)
        };
        // Eight bits a channel hold sRGB alone: a color past it is mapped
        // into it, its hue kept, rather than clipped channel by channel.
        let color = if color[..3].iter().any(|c| !(0.0..=1.0).contains(c)) {
            let m = Rgba::new(color[0], color[1], color[2], color[3]).gamut_mapped();
            [m.r, m.g, m.b, m.a]
        } else {
            color
        };
        let alpha = (color[3].clamp(0.0, 1.0) * 255.0).round() as u32;
        let rgb = |c: f32| u32::from(viso_gpu::srgb::encode(c));
        let half = if round {
            -half_width.abs()
        } else {
            half_width.abs()
        };
        Self {
            pos: u32::from(at[0]) | (u32::from(at[1]) << 16),
            extrude: halves(extrude[0], extrude[1]),
            color: rgb(color[0]) | (rgb(color[1]) << 8) | (rgb(color[2]) << 16) | (alpha << 24),
            dist,
            shape: halves(half, across),
            dash: dash.0,
        }
    }

    /// Its frame steps.
    pub fn at(&self) -> [u16; 2] {
        [self.pos as u16, (self.pos >> 16) as u16]
    }

    fn halves(word: u32) -> [f32; 2] {
        [
            viso_gpu::f16_to_f32(word as u16),
            viso_gpu::f16_to_f32((word >> 16) as u16),
        ]
    }

    /// Its screen offset, in points.
    pub fn extrude(&self) -> [f32; 2] {
        Self::halves(self.extrude)
    }

    /// Its straight linear RGBA.
    pub fn color(&self) -> [f32; 4] {
        let byte = |s: u32| ((self.color >> s) & 255) as u8;
        [
            viso_gpu::srgb::decode(byte(0)),
            viso_gpu::srgb::decode(byte(8)),
            viso_gpu::srgb::decode(byte(16)),
            f32::from(byte(24)) / 255.0,
        ]
    }

    /// Half its line's width, in points.
    pub fn half_width(&self) -> f32 {
        Self::halves(self.shape)[0].abs()
    }

    /// How far across its line it lies, in points, signed.
    pub fn across(&self) -> f32 {
        Self::halves(self.shape)[1]
    }

    /// Whether its line's dash ends are round.
    pub fn round_ends(&self) -> bool {
        Self::halves(self.shape)[0] < 0.0
    }

    /// Its line's dash pattern.
    pub fn dash(&self) -> LineDash {
        LineDash(self.dash)
    }
}

/// A colorless tessellated vertex: position + AA coverage weight, in the path's
/// own local space. This is the retained-geometry vertex — the part of a
/// [`MeshVertex`] that survives a recolor or a transform-only change. Color is
/// applied at lowering time (per-primitive paint), never baked into the cached
/// geometry, so a recolor never re-tessellates. Internal to the tessellator and
/// the path store; not a GPU ABI type.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct GeoVertex {
    /// Position in the path's local space (points before transform).
    pub pos: [f32; 2],
    /// Coverage-AA weight: `0` on the outline of what is drawn, interpolated
    /// across each triangle and clamped to `[0, 1]`. A stroke's centerline
    /// weighs more than `1`, so its coverage is full until half a fringe
    /// inside the stroke's edge and ramps to `0` half a fringe past it.
    pub edge: f32,
    /// How far a fill's fringe moves this vertex off `pos` on screen, in
    /// device pixels, whatever the scale it is drawn at: so the fill's ramp is
    /// one pixel wide at any scale or zoom. Zero for every other vertex.
    pub dir: [f32; 2],
}

/// A triangle-list index buffer at the narrowest width that addresses its mesh:
/// `U16` when the vertex count fits in `u16`, else `U32`. Small icon/SVG
/// geometry pays half the index bandwidth and device memory; large geometry
/// stays correct at 32-bit. Chosen once when geometry is built, cached
/// with it, never re-decided per frame.
#[derive(Debug, Clone, PartialEq)]
pub enum IndexBuffer {
    /// 16-bit indices (vertex count ≤ `u16::MAX`).
    U16(Vec<u16>),
    /// 32-bit indices.
    U32(Vec<u32>),
}

impl IndexBuffer {
    /// Set to the narrowest buffer that addresses `vertex_count` vertices
    /// through `indices`, keeping its allocation where the width stays.
    fn set_from_u32(&mut self, indices: &[u32], vertex_count: usize) {
        match self {
            IndexBuffer::U16(v) if vertex_count <= u16::MAX as usize => {
                v.clear();
                v.extend(indices.iter().map(|&i| i as u16));
            }
            IndexBuffer::U32(v) if vertex_count > u16::MAX as usize => {
                v.clear();
                v.extend_from_slice(indices);
            }
            _ => *self = IndexBuffer::from_u32(indices, vertex_count),
        }
    }

    /// Build the narrowest buffer that addresses `vertex_count` vertices from a
    /// slice of `u32` indices produced during tessellation.
    fn from_u32(indices: &[u32], vertex_count: usize) -> IndexBuffer {
        if vertex_count <= u16::MAX as usize {
            IndexBuffer::U16(indices.iter().map(|&i| i as u16).collect())
        } else {
            IndexBuffer::U32(indices.to_vec())
        }
    }

    /// Number of indices (3 per triangle).
    pub fn len(&self) -> usize {
        match self {
            IndexBuffer::U16(v) => v.len(),
            IndexBuffer::U32(v) => v.len(),
        }
    }

    /// Whether the buffer holds no indices.
    pub fn is_empty(&self) -> bool {
        self.len() == 0
    }

    /// Append every index plus `base` to `out` as `u32`, regardless of the
    /// stored width.
    pub fn extend_offset(&self, out: &mut Vec<u32>, base: u32) {
        match self {
            IndexBuffer::U16(v) => out.extend(v.iter().map(|&i| base + i as u32)),
            IndexBuffer::U32(v) => out.extend(v.iter().map(|&i| base + i)),
        }
    }

    /// Write every index plus `base` over `out`, which holds as many, as
    /// `u32`, regardless of the stored width.
    pub fn write_offset(&self, out: &mut [u32], base: u32) {
        match self {
            IndexBuffer::U16(v) => {
                for (o, &i) in out.iter_mut().zip(v) {
                    *o = base + i as u32;
                }
            }
            IndexBuffer::U32(v) => {
                for (o, &i) in out.iter_mut().zip(v) {
                    *o = base + i;
                }
            }
        }
    }

    /// Iterate the indices as `u32` regardless of the stored width.
    pub fn iter_u32(&self) -> impl Iterator<Item = u32> + '_ {
        // Two concrete iterators unified into one enum so callers get a single
        // type without boxing.
        enum Iter<'a> {
            U16(std::slice::Iter<'a, u16>),
            U32(std::slice::Iter<'a, u32>),
        }
        impl Iterator for Iter<'_> {
            type Item = u32;
            fn next(&mut self) -> Option<u32> {
                match self {
                    Iter::U16(it) => it.next().map(|&i| i as u32),
                    Iter::U32(it) => it.next().copied(),
                }
            }
        }
        match self {
            IndexBuffer::U16(v) => Iter::U16(v.iter()),
            IndexBuffer::U32(v) => Iter::U32(v.iter()),
        }
    }
}

/// A retained, **colorless** tessellation of a [`Path`], in the path's local
/// space. Holds only what is invariant under a recolor or a
/// transform-only change: vertex positions, AA coverage, and the triangle-list
/// index buffer. Fill vertices come first, then stroke vertices; `fill_vert_end`
/// marks the boundary so lowering paints each span with its own color.
///
/// This is the object keyed by a geometry fingerprint + quality bucket: two
/// primitives with the same outline at the same quality share it, and neither a
/// paint change nor a translate/uniform-scale re-runs the tessellator.
#[derive(Debug, Clone, PartialEq)]
pub struct PathGeometry {
    /// Colorless vertices: fill span `[0, fill_vert_end)`, then stroke span.
    pub verts: Vec<GeoVertex>,
    /// Triangle-list indices into `verts` (base-zero, narrowest width).
    pub indices: IndexBuffer,
    /// Index into `verts` where the stroke vertices begin (== fill vertex count).
    pub fill_vert_end: u32,
    /// Local-space bounding rect of the tessellated geometry.
    pub bounds: Rect,
}

impl PathGeometry {
    /// Make this `from` moved by `by`: the geometry of the same outline
    /// translated, its buffers reused.
    pub(crate) fn copy_moved(&mut self, from: &PathGeometry, by: [f32; 2]) {
        self.verts.clear();
        self.verts.extend(from.verts.iter().map(|v| GeoVertex {
            pos: [v.pos[0] + by[0], v.pos[1] + by[1]],
            ..*v
        }));
        self.indices.clone_from(&from.indices);
        self.fill_vert_end = from.fill_vert_end;
        self.bounds = if from.verts.is_empty() {
            Rect::ZERO
        } else {
            Rect {
                x: from.bounds.x + by[0],
                y: from.bounds.y + by[1],
                ..from.bounds
            }
        };
    }
}

impl Default for PathGeometry {
    fn default() -> PathGeometry {
        PathGeometry::empty()
    }
}

/// What a tessellation builds on the way, kept per thread so the paths a
/// frame rebuilds reuse it.
#[derive(Default)]
struct Tessellation {
    subpaths: Vec<Subpath>,
    verts: Vec<GeoVertex>,
    indices: Vec<u32>,
    /// The outline one fill or stroke works on.
    line: Vec<Point>,
    /// A stroke's centerline moved to its alignment.
    shifted: Vec<Point>,
    /// The segments of the centerline a stroke works on.
    segs: Vec<Seg>,
    /// A fill of any shape's loops and triangles.
    general: GeneralFill,
    /// Where the path's subpaths of no length lie, for a stroke's caps.
    dots: Vec<Point>,
}

thread_local! {
    static TESSELLATION: std::cell::RefCell<Tessellation> =
        std::cell::RefCell::new(Tessellation::default());
}

impl PathGeometry {
    /// An empty geometry (degenerate/empty path).
    fn empty() -> PathGeometry {
        PathGeometry {
            verts: Vec::new(),
            indices: IndexBuffer::U16(Vec::new()),
            fill_vert_end: 0,
            bounds: Rect::ZERO,
        }
    }
}

/// The tolerance (max chord deviation, points) used when flattening
/// Bézier curves to line segments.
const FLATTEN_TOLERANCE: f32 = 0.25;

/// Width of the antialiasing fringe added around strokes, in points at the
/// identity scale. A quality bucket drawn at a higher device scale narrows it
/// by the bucket's lowest scale ([`fringe_at`]), so the ramp stays about a
/// device pixel wide. The ramp is centered on the shape's edge: coverage `0.5`
/// on it, `1` half a fringe inside and `0` half a fringe out. A fill's ramp is
/// a device pixel exactly: its vertices move by pixels when drawn
/// ([`GeoVertex::dir`]).
const AA_FRINGE: f32 = 1.0;

/// The fringe width, in points, of a tessellation at quality `bucket`.
fn fringe_at(bucket: u16) -> f32 {
    let steps = crate::scene::store::QUALITY_STEPS;
    let scale = match bucket {
        0 => 1.0,
        b => steps[(b as usize - 1).min(steps.len() - 1)],
    };
    AA_FRINGE / scale
}

/// The longest a fill's fringe reaches past a concave corner, as a multiple
/// of the fringe width; a sharper one bevels its fringe.
const FILL_FRINGE_MITER: f32 = 4.0;

/// The longest a fill's fringe reaches past a convex corner, as a multiple of
/// the fringe width: past it the corner bevels, which keeps the pixels about
/// its tip near their exact share rather than miters' far point.
const BEVEL_AT: f32 = 1.1;

/// The furthest a corner's covered side moves in, as a multiple of its
/// fringe inset: a sharper corner moves in no further, as a cusp's edges
/// would carry it across the shape.
const INNER_MITER: f32 = 8.0;

/// How many times a corner whose moved-in side folds a triangle over halves
/// its inset before it gives the inset up.
const HALVINGS: usize = 4;

/// The default miter limit for [`Stroke::new`]: the bevel-fallback threshold
/// for miter joins, as a multiple of the stroke's half-width. Corners sharper
/// than this switch from miter to bevel.
const DEFAULT_MITER_LIMIT: f32 = 4.0;

/// The minimum arc-length step (points) used when flattening round
/// caps and joins into a triangle fan.
const ROUND_STEP: f32 = 0.5;

/// The most steps a round cap or join takes along a half turn.
const MAX_ARC_STEPS: u32 = 256;

impl Path {
    /// Tessellate this path's **geometry** — colorless local-space vertices and
    /// indices. Fill vertices are emitted first (span `[0, fill_vert_end)`),
    /// then stroke vertices, so lowering can paint each span with its own color.
    /// The fill/stroke *colors* are ignored here (only their presence matters):
    /// a recolor reuses this result unchanged. Curves flatten at
    /// [`FLATTEN_TOLERANCE`] (the identity-scale bucket 0); the index width is
    /// picked to fit the vertex count. Use [`tessellate_geometry_at`] to
    /// tessellate at a higher quality bucket.
    ///
    /// [`tessellate_geometry_at`]: Self::tessellate_geometry_at
    pub fn tessellate_geometry(&self) -> PathGeometry {
        self.tessellate_geometry_at(0)
    }

    /// Tessellate this path's geometry at quality `bucket`. A higher
    /// bucket flattens curves finer — the chord tolerance is
    /// `FLATTEN_TOLERANCE / (bucket + 1)` — so a path drawn at a larger device
    /// scale stays smooth, and its antialiasing fringe narrows by the bucket's
    /// lowest scale, so the ramp stays about a device pixel wide. Bucket 0
    /// matches [`tessellate_geometry`].
    ///
    /// [`tessellate_geometry`]: Self::tessellate_geometry
    pub fn tessellate_geometry_at(&self, bucket: u16) -> PathGeometry {
        let mut geometry = PathGeometry::default();
        self.tessellate_geometry_into(bucket, &mut geometry);
        geometry
    }

    /// [`tessellate_geometry_at`](Self::tessellate_geometry_at) into `out`,
    /// reusing its buffers: a path rebuilt every frame allocates nothing once
    /// they have grown to it.
    pub fn tessellate_geometry_into(&self, bucket: u16, out: &mut PathGeometry) {
        self.tessellate_parts(bucket, fringe_at(bucket), self.fill.is_some(), out);
    }

    /// The shape this path's stroke covers at quality `bucket`, without its
    /// fringe or its fill: every vertex has `edge = 1`.
    pub(crate) fn stroke_shape_at(&self, bucket: u16) -> PathGeometry {
        let mut geometry = PathGeometry::default();
        self.tessellate_parts(bucket, 0.0, false, &mut geometry);
        geometry
    }

    /// Tessellate at quality `bucket` with a stroke fringe `fringe` points
    /// wide (none at `0`), the fill only when `fill`.
    fn tessellate_parts(&self, bucket: u16, fringe: f32, fill: bool, out: &mut PathGeometry) {
        TESSELLATION.with_borrow_mut(|scratch| {
            let Tessellation {
                subpaths,
                verts,
                indices,
                line,
                shifted,
                segs,
                general,
                dots,
            } = scratch;
            let tolerance = FLATTEN_TOLERANCE / (bucket as f32 + 1.0);
            let count = flatten_into(&self.cmds, tolerance, subpaths, dots);
            let subpaths = &subpaths[..count];
            verts.clear();
            indices.clear();

            if fill {
                let mut emit = Emit { verts, indices };
                if fans(subpaths, line) {
                    for sub in subpaths {
                        fill_subpath(
                            &sub.points,
                            fringe,
                            line,
                            segs,
                            &mut general.insets,
                            &mut emit,
                        );
                    }
                } else {
                    fill_general(subpaths, fringe, general, &mut emit);
                }
            }
            let fill_vert_end = verts.len() as u32;
            if let Some(stroke) = self.stroke {
                let mut emit = Emit { verts, indices };
                for sub in subpaths {
                    let lines = Lines {
                        line,
                        shifted,
                        segs,
                    };
                    stroke_subpath(&sub.points, sub.closed, stroke, fringe, lines, &mut emit);
                }
                // A subpath of no length draws its caps alone, a dot or a
                // square along the x axis; a butt cap has nothing to draw.
                if stroke.cap != LineCap::Butt {
                    let dot = Stroke {
                        dash: None,
                        ..stroke
                    };
                    for &p in dots.iter() {
                        let lines = Lines {
                            line,
                            shifted,
                            segs,
                        };
                        let points = [p, Point::new(p.x + DOT, p.y)];
                        stroke_subpath(&points, false, dot, fringe, lines, &mut emit);
                    }
                }
            }

            out.verts.clear();
            if verts.is_empty() {
                out.indices.set_from_u32(&[], 0);
                out.fill_vert_end = 0;
                out.bounds = Rect::ZERO;
                return;
            }
            out.verts.extend_from_slice(verts);
            out.indices.set_from_u32(indices, verts.len());
            out.fill_vert_end = fill_vert_end;
            out.bounds = geo_bounds(verts);
        });
    }

    /// Tessellate this path into colored `verts`/`indices` (appended; absolute
    /// indices). Fill is emitted first (so the stroke draws over it). Emitted
    /// vertices use the `MeshVertex` contract: straight color, `edge` coverage.
    /// This is the CPU half of the Path→mesh lowering for callers that bake color
    /// eagerly (the Mesh family and legacy paths); the retained path store keeps
    /// the colorless [`tessellate_geometry`](Self::tessellate_geometry) and paints
    /// at lowering time so a recolor never re-tessellates.
    pub fn tessellate(&self, verts: &mut Vec<MeshVertex>, indices: &mut Vec<u32>) {
        let geo = self.tessellate_geometry();
        let base = verts.len() as u32;
        let fill_col = self.fill.map(rgba_array).unwrap_or([0.0; 4]);
        let stroke_col = self.stroke.map(|s| rgba_array(s.color)).unwrap_or([0.0; 4]);
        for (i, v) in geo.verts.iter().enumerate() {
            let col = if (i as u32) < geo.fill_vert_end {
                fill_col
            } else {
                stroke_col
            };
            verts.push(MeshVertex {
                extrude: v.dir,
                ..MeshVertex::new(v.pos, col, v.edge)
            });
        }
        geo.indices.extend_offset(indices, base);
    }
}

/// Straight linear RGBA as a 4-element array (the `MeshVertex`/shader form).
pub(crate) fn rgba_array(c: Rgba) -> [f32; 4] {
    [c.r, c.g, c.b, c.a]
}

impl Path {
    /// The first anchor point of the outline — the reference the translation-
    /// invariant fingerprint subtracts, and the origin a transform is measured
    /// from. `None` for an empty command list.
    pub(crate) fn anchor(&self) -> Option<Point> {
        self.cmds.iter().find_map(|c| match *c {
            PathCmd::MoveTo(p) | PathCmd::LineTo(p) => Some(p),
            PathCmd::QuadTo(_, p) | PathCmd::CubicTo(_, _, p) => Some(p),
            PathCmd::Close => None,
        })
    }

    /// A translation-invariant structural fingerprint of the outline: the command
    /// kinds and their coordinates relative to [`anchor`](Self::anchor), quantized
    /// to a sub-pixel grid. Two outlines with this same fingerprint are the same
    /// shape up to a pure translation, so they share a tessellation — the offset
    /// between them is carried as a [`PathTransform`], never re-tessellated
    ///. Coordinates quantize at `1/16` px, finer than
    /// [`FLATTEN_TOLERANCE`], so a difference that would change the flattened mesh
    /// always changes the fingerprint.
    pub fn geometry_fingerprint(&self) -> u64 {
        use std::hash::{Hash, Hasher};
        let mut h = Fold(0);
        let (ax, ay) = match self.anchor() {
            Some(p) => (p.x, p.y),
            None => (0.0, 0.0),
        };
        // Whether the interior is painted changes the fill tessellation but not
        // the coordinates; fold presence (not color) into the key.
        self.fill.is_some().hash(&mut h);
        match &self.stroke {
            Some(s) => {
                1u8.hash(&mut h);
                q(s.width).hash(&mut h);
                s.cap.as_u32().hash(&mut h);
                s.join.as_u32().hash(&mut h);
                q(s.miter_limit).hash(&mut h);
                s.align.as_u32().hash(&mut h);
                (s.hairline as u8).hash(&mut h);
                match &s.dash {
                    Some(d) => {
                        1u8.hash(&mut h);
                        d.len.hash(&mut h);
                        for run in d.runs() {
                            q(*run).hash(&mut h);
                        }
                        q(d.offset).hash(&mut h);
                    }
                    None => 0u8.hash(&mut h),
                }
            }
            None => 0u8.hash(&mut h),
        }
        for cmd in &self.cmds {
            match *cmd {
                PathCmd::MoveTo(p) => {
                    0u8.hash(&mut h);
                    q(p.x - ax).hash(&mut h);
                    q(p.y - ay).hash(&mut h);
                }
                PathCmd::LineTo(p) => {
                    1u8.hash(&mut h);
                    q(p.x - ax).hash(&mut h);
                    q(p.y - ay).hash(&mut h);
                }
                PathCmd::QuadTo(c, p) => {
                    2u8.hash(&mut h);
                    q(c.x - ax).hash(&mut h);
                    q(c.y - ay).hash(&mut h);
                    q(p.x - ax).hash(&mut h);
                    q(p.y - ay).hash(&mut h);
                }
                PathCmd::CubicTo(c0, c1, p) => {
                    3u8.hash(&mut h);
                    q(c0.x - ax).hash(&mut h);
                    q(c0.y - ay).hash(&mut h);
                    q(c1.x - ax).hash(&mut h);
                    q(c1.y - ay).hash(&mut h);
                    q(p.x - ax).hash(&mut h);
                    q(p.y - ay).hash(&mut h);
                }
                PathCmd::Close => 4u8.hash(&mut h),
            }
        }
        h.finish()
    }

    /// If `self` is `other` shifted by a pure translation, the offset `self −
    /// other` (the amount to move `other`'s cached geometry to land on `self`);
    /// `None` if the outlines differ by anything but a translation. Requires
    /// identical command sequences and a single constant coordinate delta across
    /// every point (within a sub-pixel epsilon). Uniform scale and rotation are
    /// out of scope this round (they route through a geometry rebuild).
    pub fn translation_from(&self, other: &Path) -> Option<[f32; 2]> {
        if self.cmds.len() != other.cmds.len() {
            return None;
        }
        if self.fill.is_some() != other.fill.is_some() {
            return None;
        }
        match (&self.stroke, &other.stroke) {
            (Some(a), Some(b)) if stroke_geometry_eq(a, b) => {}
            (None, None) => {}
            _ => return None,
        }
        let mut delta: Option<(f32, f32)> = None;
        // A per-coordinate delta must be one constant vector for a pure move.
        let mut check = |sx: f32, sy: f32, ox: f32, oy: f32| -> bool {
            let (dx, dy) = (sx - ox, sy - oy);
            match delta {
                None => {
                    delta = Some((dx, dy));
                    true
                }
                Some((ex, ey)) => (dx - ex).abs() <= 1e-3 && (dy - ey).abs() <= 1e-3,
            }
        };
        for (s, o) in self.cmds.iter().zip(&other.cmds) {
            let ok = match (*s, *o) {
                (PathCmd::MoveTo(sp), PathCmd::MoveTo(op))
                | (PathCmd::LineTo(sp), PathCmd::LineTo(op)) => check(sp.x, sp.y, op.x, op.y),
                (PathCmd::QuadTo(sc, sp), PathCmd::QuadTo(oc, op)) => {
                    check(sc.x, sc.y, oc.x, oc.y) && check(sp.x, sp.y, op.x, op.y)
                }
                (PathCmd::CubicTo(sc0, sc1, sp), PathCmd::CubicTo(oc0, oc1, op)) => {
                    check(sc0.x, sc0.y, oc0.x, oc0.y)
                        && check(sc1.x, sc1.y, oc1.x, oc1.y)
                        && check(sp.x, sp.y, op.x, op.y)
                }
                (PathCmd::Close, PathCmd::Close) => true,
                _ => return None,
            };
            if !ok {
                return None;
            }
        }
        // An outline with no points is every translation of itself: it stays.
        let (dx, dy) = delta.unwrap_or((0.0, 0.0));
        Some([dx, dy])
    }
}

/// Quantize a coordinate to a `1/16`-px grid for structural hashing.
/// The geometry fingerprint's hasher: each word folded in through a full
/// 64 × 64 → 128-bit multiply, a few times quicker than SipHash on the
/// handful of integers a path command gives and as well spread.
struct Fold(u64);

impl Fold {
    #[inline]
    fn word(&mut self, v: u64) {
        let m = u128::from(self.0 ^ 0xa076_1d64_78bd_642f) * u128::from(v ^ 0xe703_7ed1_a0b4_28db);
        self.0 = (m as u64) ^ ((m >> 64) as u64);
    }
}

impl std::hash::Hasher for Fold {
    fn finish(&self) -> u64 {
        let m = u128::from(self.0 ^ 0x8ebc_6af0_9c88_c6e3) * u128::from(0x5899_65cc_7537_4cc3u64);
        (m as u64) ^ ((m >> 64) as u64)
    }

    fn write(&mut self, bytes: &[u8]) {
        let (chunks, rest) = bytes.as_chunks::<8>();
        for c in chunks {
            self.word(u64::from_le_bytes(*c));
        }
        let mut tail = [0u8; 8];
        tail[..rest.len()].copy_from_slice(rest);
        self.word(u64::from_le_bytes(tail) ^ ((bytes.len() as u64) << 56));
    }

    #[inline]
    fn write_u8(&mut self, v: u8) {
        self.word(u64::from(v) | 1 << 40);
    }

    #[inline]
    fn write_u32(&mut self, v: u32) {
        self.word(u64::from(v) | 2 << 40);
    }

    #[inline]
    fn write_i32(&mut self, v: i32) {
        self.write_u32(v as u32);
    }

    #[inline]
    fn write_u64(&mut self, v: u64) {
        self.word(v);
    }

    #[inline]
    fn write_usize(&mut self, v: usize) {
        self.word(v as u64);
    }
}

fn q(v: f32) -> i32 {
    (v * 16.0).round() as i32
}

/// Local-space bounding rect over the tessellated (stroke-widened) vertex ring.
///
/// This folds `GeoVertex` — a strided, non-`repr(C)` struct (position + AA
/// weight) — so it is not a contiguous `[Point]` and is a poor SIMD target
/// (gather-bound, no wide contiguous load). It also must fold the *post*-stroke
/// vertices, whose fringe extends past the centerline, so it cannot be replaced
/// by a bound over the input polyline. The contiguous-`[Point]` min/max fold
/// lives in `viso_math::point_bounds` (SIMD-accelerated) for callers that have a
/// real point array, e.g. the SVG import path; this strided fold stays scalar.
fn geo_bounds(verts: &[GeoVertex]) -> Rect {
    let mut min_x = f32::INFINITY;
    let mut min_y = f32::INFINITY;
    let mut max_x = f32::NEG_INFINITY;
    let mut max_y = f32::NEG_INFINITY;
    // How far a fringe reaches past the vertices: in pixels, so in points at
    // most as far at any scale of one or more.
    let mut reach = 0.0f32;
    for v in verts {
        min_x = min_x.min(v.pos[0]);
        min_y = min_y.min(v.pos[1]);
        max_x = max_x.max(v.pos[0]);
        max_y = max_y.max(v.pos[1]);
        reach = reach.max(v.dir[0].abs()).max(v.dir[1].abs());
    }
    Rect {
        x: min_x - reach,
        y: min_y - reach,
        w: (max_x - min_x).max(0.0) + 2.0 * reach,
        h: (max_y - min_y).max(0.0) + 2.0 * reach,
    }
}

/// The polylines `cmds` flatten to within `tolerance`, one a subpath,
/// without repeated points: what a path's area operations read.
pub(crate) fn flatten_polylines(cmds: &[PathCmd], tolerance: f32) -> Vec<Vec<Point>> {
    let mut subpaths = Vec::new();
    let n = flatten_into(cmds, tolerance, &mut subpaths, &mut Vec::new());
    subpaths.truncate(n);
    subpaths.into_iter().map(|s| s.points).collect()
}

/// [`flatten_polylines`] with whether each subpath is closed, and after them
/// each subpath of no length as one open point, for a stroke's caps.
pub(crate) fn flatten_subpaths(cmds: &[PathCmd], tolerance: f32) -> Vec<(Vec<Point>, bool)> {
    let (mut subpaths, mut dots) = (Vec::new(), Vec::new());
    let n = flatten_into(cmds, tolerance, &mut subpaths, &mut dots);
    subpaths.truncate(n);
    let lines = subpaths.into_iter().map(|s| (s.points, s.closed));
    lines
        .chain(dots.into_iter().map(|p| (vec![p], false)))
        .collect()
}

/// A flattened subpath: a polyline plus whether it is closed.
struct Subpath {
    points: Vec<Point>,
    closed: bool,
}

/// Flatten path commands into subpaths of line segments (De Casteljau, bounded
/// by [`FLATTEN_TOLERANCE`]), into the first subpaths of `out` (their point
/// buffers reused), returning how many. Consecutive duplicate points are
/// dropped so the stroker never sees zero-length segments. A subpath drawn
/// but going nowhere (`M p L p`, `M p Z`) is no subpath: its point goes to
/// `dots`.
fn flatten_into(
    cmds: &[PathCmd],
    tolerance: f32,
    out: &mut Vec<Subpath>,
    dots: &mut Vec<Point>,
) -> usize {
    /// Subpath `n` of `out`, emptied.
    fn open(out: &mut Vec<Subpath>, n: usize) -> &mut Subpath {
        if out.len() == n {
            out.push(Subpath {
                points: Vec::new(),
                closed: false,
            });
        }
        let sub = &mut out[n];
        sub.points.clear();
        sub.closed = false;
        sub
    }
    /// How many subpaths there are once subpath `n` ends: one more when it
    /// runs anywhere; when it was `drawn` but stays at its point, that point
    /// is a dot.
    fn end(sub: &Subpath, n: usize, drawn: bool, dots: &mut Vec<Point>) -> usize {
        match sub.points.first() {
            Some(&p) if sub.points.iter().all(|&q| q == p) => {
                if drawn {
                    dots.push(p);
                }
                n
            }
            Some(_) => n + 1,
            None => n,
        }
    }
    let push = |cur: &mut Vec<Point>, p: Point| {
        if cur.last().map(|&l| l != p).unwrap_or(true) {
            cur.push(p);
        }
    };

    dots.clear();
    let mut n = 0;
    let mut start = Point::new(0.0, 0.0);
    let mut drawn = false;
    open(out, 0);
    for &cmd in cmds {
        if !matches!(cmd, PathCmd::MoveTo(_)) {
            drawn = true;
        }
        match cmd {
            PathCmd::MoveTo(p) => {
                n = end(&out[n], n, drawn, dots);
                drawn = false;
                open(out, n).points.push(p);
                start = p;
            }
            PathCmd::LineTo(p) => push(&mut out[n].points, p),
            PathCmd::QuadTo(c, p) => {
                let cur = &mut out[n].points;
                let from = cur.last().copied().unwrap_or(c);
                flatten_quad(from, c, p, tolerance, cur);
            }
            PathCmd::CubicTo(c0, c1, p) => {
                let cur = &mut out[n].points;
                let from = cur.last().copied().unwrap_or(c0);
                flatten_cubic(from, c0, c1, p, tolerance, cur);
            }
            PathCmd::Close => {
                out[n].closed = true;
                push(&mut out[n].points, start);
            }
        }
    }
    end(&out[n], n, drawn, dots)
}

/// How deep a curve is halved at most: 65 536 pieces, finer than any curve
/// a finite tolerance asks of finite points. A curve with points so large
/// that halving no longer moves them, or with points not finite, stops there
/// instead of recursing until the stack runs out.
const MAX_FLATTEN_DEPTH: u32 = 16;

/// Recursively subdivide a quadratic Bézier until it is flat within tolerance,
/// appending the flattened points (excluding the start) to `out`.
fn flatten_quad(p0: Point, p1: Point, p2: Point, tolerance: f32, out: &mut Vec<Point>) {
    flatten_quad_to(p0, p1, p2, tolerance, out, 0);
}

fn flatten_quad_to(
    p0: Point,
    p1: Point,
    p2: Point,
    tolerance: f32,
    out: &mut Vec<Point>,
    depth: u32,
) {
    // Distance from the control point to the chord; a good flatness proxy.
    // One not above the tolerance (or not a number) is flat.
    let d = point_line_dist(p1, p0, p2);
    if !(d > tolerance) || depth == MAX_FLATTEN_DEPTH {
        out.push(p2);
        return;
    }
    let p01 = midpoint(p0, p1);
    let p12 = midpoint(p1, p2);
    let mid = midpoint(p01, p12);
    flatten_quad_to(p0, p01, mid, tolerance, out, depth + 1);
    flatten_quad_to(mid, p12, p2, tolerance, out, depth + 1);
}

/// Recursively subdivide a cubic Bézier until it is flat within tolerance,
/// appending the flattened points (excluding the start) to `out`.
fn flatten_cubic(p0: Point, p1: Point, p2: Point, p3: Point, tolerance: f32, out: &mut Vec<Point>) {
    flatten_cubic_to(p0, p1, p2, p3, tolerance, out, 0);
}

fn flatten_cubic_to(
    p0: Point,
    p1: Point,
    p2: Point,
    p3: Point,
    tolerance: f32,
    out: &mut Vec<Point>,
    depth: u32,
) {
    let d = point_line_dist(p1, p0, p3).max(point_line_dist(p2, p0, p3));
    if !(d > tolerance) || depth == MAX_FLATTEN_DEPTH {
        out.push(p3);
        return;
    }
    let p01 = midpoint(p0, p1);
    let p12 = midpoint(p1, p2);
    let p23 = midpoint(p2, p3);
    let p012 = midpoint(p01, p12);
    let p123 = midpoint(p12, p23);
    let mid = midpoint(p012, p123);
    flatten_cubic_to(p0, p01, p012, mid, tolerance, out, depth + 1);
    flatten_cubic_to(mid, p123, p23, p3, tolerance, out, depth + 1);
}

fn midpoint(a: Point, b: Point) -> Point {
    Point::new((a.x + b.x) * 0.5, (a.y + b.y) * 0.5)
}

/// Perpendicular distance from point `p` to the line through `a`,`b`.
fn point_line_dist(p: Point, a: Point, b: Point) -> f32 {
    let dx = b.x - a.x;
    let dy = b.y - a.y;
    let len = (dx * dx + dy * dy).sqrt();
    if len < 1e-6 {
        let ex = p.x - a.x;
        let ey = p.y - a.y;
        return (ex * ex + ey * ey).sqrt();
    }
    ((p.x - a.x) * dy - (p.y - a.y) * dx).abs() / len
}

/// The vertices and triangles a tessellation appends to.
struct Emit<'a> {
    verts: &'a mut Vec<GeoVertex>,
    indices: &'a mut Vec<u32>,
}

impl Emit<'_> {
    /// Append a vertex at `p` of coverage weight `edge`; its index.
    fn vert(&mut self, p: Point, edge: f32) -> u32 {
        let at = self.verts.len() as u32;
        self.verts.push(geo_vert(p, edge));
        at
    }

    /// Append a fill's fringe vertex at `p`, moved `dir` device pixels off
    /// it when drawn, of coverage weight `edge`; its index.
    fn fringe(&mut self, p: Point, dir: (f32, f32), edge: f32) -> u32 {
        let at = self.verts.len() as u32;
        self.verts.push(GeoVertex {
            dir: [dir.0, dir.1],
            ..geo_vert(p, edge)
        });
        at
    }

    fn tri(&mut self, a: u32, b: u32, c: u32) {
        self.indices.extend_from_slice(&[a, b, c]);
    }
}

/// `points` without repeats: no point equals the one before it, and a closed
/// outline (`closed`) does not end on its first point.
fn distinct_into(points: &[Point], closed: bool, out: &mut Vec<Point>) {
    out.clear();
    for &p in points {
        if out
            .last()
            .is_none_or(|&q| (p.x - q.x).abs() > 1e-5 || (p.y - q.y).abs() > 1e-5)
        {
            out.push(p);
        }
    }
    while closed
        && out.len() > 1
        && let (Some(&first), Some(&last)) = (out.first(), out.last())
        && (first.x - last.x).abs() <= 1e-5
        && (first.y - last.y).abs() <= 1e-5
    {
        out.pop();
    }
}

/// The closed outline `points` without points the sweep would take as one:
/// none on the 1/256 grid point of the one before it, the last not on the
/// first's.
fn distinct_on_grid_into(points: &[Point], out: &mut Vec<Point>) {
    let grid = |p: Point| ((p.x * 256.0).round(), (p.y * 256.0).round());
    out.clear();
    for &p in points {
        if out.last().is_none_or(|&q| grid(q) != grid(p)) {
            out.push(p);
        }
    }
    while out.len() > 1 && grid(out[0]) == grid(out[out.len() - 1]) {
        out.pop();
    }
}

/// Whether each of `subpaths` fills as a fan of its own: every one convex,
/// and no two whose bounds meet (a few of them; many go the general way).
fn fans(subpaths: &[Subpath], ring: &mut Vec<Point>) -> bool {
    if subpaths.len() > 16 {
        return false;
    }
    let mut boxes: [Rect; 16] = [Rect::ZERO; 16];
    for (k, sub) in subpaths.iter().enumerate() {
        distinct_into(&sub.points, true, ring);
        if !ring_is_convex(ring) {
            return false;
        }
        let (mut x0, mut y0, mut x1, mut y1) = (f32::MAX, f32::MAX, f32::MIN, f32::MIN);
        for p in ring.iter() {
            (x0, y0, x1, y1) = (x0.min(p.x), y0.min(p.y), x1.max(p.x), y1.max(p.y));
        }
        let b = Rect {
            x: x0,
            y: y0,
            w: x1 - x0,
            h: y1 - y0,
        };
        let meets =
            |a: &Rect| a.x <= b.x + b.w && b.x <= a.x + a.w && a.y <= b.y + b.h && b.y <= a.y + a.h;
        if boxes[..k].iter().any(meets) {
            return false;
        }
        boxes[k] = b;
    }
    true
}

/// Fan-triangulate a filled subpath from its centroid, with a coverage fringe
/// (none where `fringe` is zero) a device pixel wide centered on the outline
/// (coverage `0.5` on it). The fan assumes an outline every point of which
/// the centroid sees (convex, or star-shaped about it). The fringe is one ring
/// between the outline moved in and out by half a pixel when drawn, each
/// corner where the edges' moved lines meet; a convex corner sharper than
/// [`BEVEL_AT`] and a concave one sharper than [`FILL_FRINGE_MITER`] bevel
/// their outer side. A shape thinner than a pixel ramps from its outline to
/// its thickness that far in, a trapezoid whose area is its own; a corner
/// whose moved-in side folds a triangle over moves in less. No-op for
/// degenerate outlines (< 3 points).
fn fill_subpath(
    points: &[Point],
    fringe: f32,
    ring: &mut Vec<Point>,
    normals: &mut Vec<Seg>,
    insets: &mut Vec<f32>,
    out: &mut Emit,
) {
    distinct_into(points, true, ring);
    let n = ring.len();
    if n < 3 {
        return;
    }
    let cx = ring.iter().map(|p| p.x).sum::<f32>() / n as f32;
    let cy = ring.iter().map(|p| p.y).sum::<f32>() / n as f32;
    if fringe <= 0.0 {
        let center = out.vert(Point::new(cx, cy), 1.0);
        let inner = out.verts.len() as u32;
        for &p in ring.iter() {
            out.vert(p, 1.0);
        }
        for i in 0..n as u32 {
            out.tri(center, inner + i, inner + (i + 1) % n as u32);
        }
        return;
    }

    // Which side the inside lies on: left of every edge when the signed area
    // is positive.
    let area: f32 = (0..n)
        .map(|i| {
            let (a, b) = (ring[i], ring[(i + 1) % n]);
            a.x * b.y - b.x * a.y
        })
        .sum();
    let outward = if area > 0.0 { -1.0 } else { 1.0 };
    // A shape thinner than a pixel covers a pixel by its width at most, as
    // far as half a pixel less half its width from its middle: its covered
    // vertices sit there, `0.5 - w` out of its outline.
    let thick = (thickness(ring, area.abs() * 0.5) / fringe).max(0.0);
    let (inset, full) = if thick < 1.0 {
        (thick - 0.5, thick)
    } else {
        (0.5, 1.0)
    };
    let center = Point::new(cx, cy);
    // The outward unit normal of each edge `i` (ring[i] -> ring[i + 1]).
    normals.clear();
    normals.extend((0..n).map(|i| {
        let (a, b) = (ring[i], ring[(i + 1) % n]);
        let d = norm(b.x - a.x, b.y - a.y);
        Seg {
            dir: (-d.1 * outward, d.0 * outward),
            len: 0.0,
        }
    }));
    let normal = |i: usize| normals[i % n].dir;
    // A corner moves in no further than leaves its slice of the fan turning
    // as it did, as a general fill's corners do.
    insets.clear();
    insets.resize(n, inset);
    let moved = |i: usize, insets: &[f32]| {
        fringe_inner(ring[i], [normal(i + n - 1), normal(i)], fringe * insets[i])
    };
    let turns =
        |a: Point, b: Point, c: Point| (b.x - a.x) * (c.y - a.y) - (b.y - a.y) * (c.x - a.x);
    if inset > 0.0 {
        let slices = (0..n as u32).map(|i| [i, (i + 1) % n as u32, 0]);
        settle(insets, slices, |[i, j, _], insets| {
            let was = turns(center, ring[i], ring[j]);
            let (a, b) = (moved(i, insets), moved(j, insets));
            let now = turns(center, a, b);
            (was != 0.0 && was * now <= 0.0).then(|| {
                let far = |p: Point, q: Point| (q.x - p.x).hypot(q.y - p.y);
                if far(ring[i], a) >= far(ring[j], b) {
                    i
                } else {
                    j
                }
            })
        });
    }
    let center = out.vert(center, full);

    // Per corner: its covered vertex half a fringe in, and its outer fringe
    // vertices half a fringe out.
    let corner = |i: usize, out: &mut Emit| {
        fringe_corner(
            ring[i],
            [normal(i + n - 1), normal(i)],
            [insets[i], 0.5],
            full,
            area,
            out,
        )
    };
    let first = corner(0, out);
    let mut prev = first;
    for i in 1..=n {
        let next = if i < n { corner(i, out) } else { first };
        let ((a, _, a_start), (b, b_end, _)) = (prev, next);
        out.tri(center, a, b);
        out.tri(a, a_start, b_end);
        out.tri(a, b_end, b);
        prev = next;
    }
}

/// Shrinks `insets` until none of `tris` turns over: `turned` names the
/// corner of a triangle that has to move in less, `None` when it turns as
/// it did. That corner moves half as far, and after a few halvings not at
/// all; past a bound of rounds every corner a turned triangle names stays.
fn settle(
    insets: &mut [f32],
    tris: impl Iterator<Item = [u32; 3]> + Clone,
    mut turned: impl FnMut([usize; 3], &[f32]) -> Option<usize>,
) {
    for round in 0..64 {
        let mut any = false;
        for t in tris.clone() {
            if let Some(i) = turned(t.map(|i| i as usize), insets) {
                any = true;
                insets[i] = if round < HALVINGS && insets[i] > 0.05 {
                    insets[i] * 0.5
                } else {
                    0.0
                };
            }
        }
        if !any {
            return;
        }
    }
    for t in tris {
        if turned(t.map(|i| i as usize), insets).is_some() {
            for i in t {
                insets[i as usize] = 0.0;
            }
        }
    }
}

/// How thin the outline `ring` of `area` is, in its points: the least
/// reach of its points from the line of any one of its edges, its width
/// when it is convex; past `area` over its span, which no outline thinner
/// than that can hold, it is not looked for.
fn thickness(ring: &[Point], area: f32) -> f32 {
    let (mut lo, mut hi) = (ring[0], ring[0]);
    for p in ring {
        lo = Point::new(lo.x.min(p.x), lo.y.min(p.y));
        hi = Point::new(hi.x.max(p.x), hi.y.max(p.y));
    }
    let span = (hi.x - lo.x).hypot(hi.y - lo.y);
    if area >= span {
        return area / span.max(1e-6);
    }
    let n = ring.len();
    (0..n)
        .map(|i| {
            let (a, b) = (ring[i], ring[(i + 1) % n]);
            let (dx, dy) = (b.x - a.x, b.y - a.y);
            let len = dx.hypot(dy);
            if len <= 1e-6 {
                return f32::INFINITY;
            }
            ring.iter()
                .map(|p| ((p.x - a.x) * dy - (p.y - a.y) * dx).abs() / len)
                .fold(0.0f32, f32::max)
        })
        .fold(f32::INFINITY, f32::min)
}

/// Where a fill's fringe moves corner `p`, between edges whose outward unit
/// normals are `u0` (before it) and `u1` (after): along the miter, where the
/// two edges' moved lines meet, at most [`FILL_FRINGE_MITER`] long; `None`
/// for a corner that turns straight back.
fn fringe_miter(u0: (f32, f32), u1: (f32, f32)) -> Option<((f32, f32), f32)> {
    let dot = u0.0 * u1.0 + u0.1 * u1.1;
    (1.0 + dot > 1e-3).then(|| {
        let k = 1.0 / (1.0 + dot);
        let m = ((u0.0 + u1.0) * k, (u0.1 + u1.1) * k);
        (m, (m.0 * m.0 + m.1 * m.1).sqrt())
    })
}

/// The way corner `p`'s fully covered vertex moves in, a unit of it for a
/// unit of fringe: along its miter, clamped.
fn fringe_inward([u0, u1]: [(f32, f32); 2]) -> (f32, f32) {
    match fringe_miter(u0, u1) {
        Some((m, len)) if len > INNER_MITER => (m.0 * INNER_MITER / len, m.1 * INNER_MITER / len),
        Some((m, _)) => m,
        None => (0.0, 0.0),
    }
}

/// Corner `p`'s fully covered vertex moved `inset` points in.
fn fringe_inner(p: Point, normals: [(f32, f32); 2], inset: f32) -> Point {
    let inward = fringe_inward(normals);
    Point::new(p.x - inward.0 * inset, p.y - inward.1 * inset)
}

/// One corner of a fill's fringe: its fully covered vertex `inset` device
/// pixels in, and its uncovered vertices `outset` pixels out — the one that
/// ends the edge before it and the one that starts the edge after, the same
/// unless the corner is sharper than [`FILL_FRINGE_MITER`] and bevels. Each
/// sits on `p`, moved off it by the pixels when drawn. `orient` is positive
/// when the fill turns counterclockwise in its space (a convex corner's
/// `u0 × u1` is then positive). Returns `(inner, end, start)`.
fn fringe_corner(
    p: Point,
    normals: [(f32, f32); 2],
    [inset, outset]: [f32; 2],
    full: f32,
    orient: f32,
    out: &mut Emit,
) -> (u32, u32, u32) {
    let [u0, u1] = normals;
    let inward = fringe_inward(normals);
    let inner = out.fringe(p, (-inward.0 * inset, -inward.1 * inset), full);
    let convex = (u0.0 * u1.1 - u0.1 * u1.0) * orient > 0.0;
    let limit = if convex { BEVEL_AT } else { FILL_FRINGE_MITER };
    if let Some((m, len)) = fringe_miter(u0, u1)
        && len <= limit
    {
        let at = out.fringe(p, (m.0 * outset, m.1 * outset), 0.0);
        return (inner, at, at);
    }
    let end = out.fringe(p, (u0.0 * outset, u0.1 * outset), 0.0);
    let start = out.fringe(p, (u1.0 * outset, u1.1 * outset), 0.0);
    // A convex corner's bevel closes the fringe across its tip.
    if convex {
        out.tri(inner, end, start);
    }
    (inner, end, start)
}

/// Whether the closed outline `ring` (no point repeated) is convex: it turns
/// one way only, and once round.
fn ring_is_convex(ring: &[Point]) -> bool {
    let n = ring.len();
    if n < 3 {
        return true;
    }
    let mut sign = 0.0f32;
    // How often the edges' direction flips along x: twice round a convex
    // outline, more round one that winds again.
    let mut flips = 0;
    let mut last_dx = 0.0f32;
    for i in 0..n {
        let (a, b, c) = (ring[i], ring[(i + 1) % n], ring[(i + 2) % n]);
        let cross = (b.x - a.x) * (c.y - b.y) - (b.y - a.y) * (c.x - b.x);
        if cross != 0.0 {
            if sign == 0.0 {
                sign = cross;
            } else if (cross > 0.0) != (sign > 0.0) {
                return false;
            }
        }
        let dx = b.x - a.x;
        if dx != 0.0 {
            if last_dx != 0.0 && (dx > 0.0) != (last_dx > 0.0) {
                flips += 1;
            }
            last_dx = dx;
        }
    }
    // The wrap from the last direction back to the first.
    let first_dx = (0..n)
        .map(|i| ring[(i + 1) % n].x - ring[i].x)
        .find(|&dx| dx != 0.0);
    if let Some(dx) = first_dx
        && (dx > 0.0) != (last_dx > 0.0)
    {
        flips += 1;
    }
    flips <= 2
}

/// What a fill of any shape builds on the way.
#[derive(Default)]
struct GeneralFill {
    points: Vec<Point>,
    loops: Vec<std::ops::Range<usize>>,
    tris: Vec<[u32; 3]>,
    monotone: crate::path::Monotone,
    earcut: crate::path::Earcut,
    normals: Vec<(f32, f32)>,
    prev_of: Vec<usize>,
    corners: Vec<(u32, u32, u32)>,
    insets: Vec<f32>,
}

/// Fan the closed outline `ring` (no point repeated) from the mean of its
/// points into `tris` when it is star-shaped from there: every edge turns the
/// same way about it, clearly, and the edges go round it once. The mean is
/// pushed onto `ring` as the fan's centre; the fan covers the outline once.
fn star_fan(ring: &mut Vec<Point>, tris: &mut Vec<[u32; 3]>) -> bool {
    let n = ring.len();
    let (mut cx, mut cy) = (0.0f64, 0.0f64);
    let (mut lo, mut hi) = ((f64::MAX, f64::MAX), (f64::MIN, f64::MIN));
    for p in ring.iter() {
        let (x, y) = (f64::from(p.x), f64::from(p.y));
        (cx, cy) = (cx + x, cy + y);
        lo = (lo.0.min(x), lo.1.min(y));
        hi = (hi.0.max(x), hi.1.max(y));
    }
    let (cx, cy) = (cx / n as f64, cy / n as f64);
    let extent = (hi.0 - lo.0).max(hi.1 - lo.1);
    // Well clear of rounding: a turn this small falls to the sweep.
    let clear = extent * extent * 1e-7;
    let mut sign = 0.0f64;
    let mut rounds = 0;
    for i in 0..n {
        let (p, q) = (ring[i], ring[if i + 1 == n { 0 } else { i + 1 }]);
        let (px, py) = (f64::from(p.x) - cx, f64::from(p.y) - cy);
        let (qx, qy) = (f64::from(q.x) - cx, f64::from(q.y) - cy);
        let turn = px * qy - py * qx;
        if turn.abs() <= clear || turn * sign < 0.0 {
            return false;
        }
        sign = turn;
        // Turning one way about the centre, the edges cross the line through
        // it one way to its one side: once for each time round.
        let up = if turn > 0.0 {
            py < 0.0 && qy >= 0.0
        } else {
            qy < 0.0 && py >= 0.0
        };
        rounds += usize::from(up);
    }
    if rounds != 1 {
        return false;
    }
    let c = n as u32;
    ring.push(Point::new(cx as f32, cy as f32));
    for i in 0..n as u32 {
        let j = if i + 1 == c { 0 } else { i + 1 };
        tris.push([c, i, j]);
    }
    true
}

/// Triangulate the filled outline flattened into `subpaths` (non-zero),
/// whatever its shape: resolved into loops that never cross, holes among
/// them ([`boolean`](crate::path::boolean)), and cut
/// into monotone pieces by a sweep ([`Monotone`](crate::path::Monotone)).
/// The fringe (none where `fringe` is zero) is a device pixel wide and
/// centered on every loop, as a convex fill's is; where moving a corner
/// half of it in would fold a triangle (a cusp, or a part thinner than
/// `fringe`, the pixel at the bucket's lowest scale), that corner moves in
/// less.
fn fill_general(subpaths: &[Subpath], fringe: f32, scratch: &mut GeneralFill, out: &mut Emit) {
    use crate::path::union_of_lines;
    let GeneralFill {
        points,
        loops,
        tris,
        monotone,
        earcut,
        normals,
        prev_of,
        corners,
        insets,
    } = scratch;
    tris.clear();
    // One outline that does not cross or touch itself is its own loop: the
    // sweep takes it as it is, and tells where it does not.
    let mut swept = false;
    if let [sub] = subpaths {
        points.clear();
        loops.clear();
        distinct_on_grid_into(&sub.points, points);
        if points.len() >= 3 {
            loops.push(0..points.len());
            swept = star_fan(points, tris) || monotone.triangulate(points, loops, tris);
        }
    }
    if !swept {
        let resolved = union_of_lines(subpaths.iter().map(|s| s.points.as_slice()));
        resolve_loops(&resolved, points, loops);
    }
    if loops.is_empty() {
        return;
    }
    let area = |r: &std::ops::Range<usize>| -> f64 {
        let mut a = 0.0;
        for i in r.clone() {
            let j = if i + 1 == r.end { r.start } else { i + 1 };
            let (p, q) = (points[i], points[j]);
            a += f64::from(p.x) * f64::from(q.y) - f64::from(q.x) * f64::from(p.y);
        }
        a
    };
    // Every loop has the fill on the same hand; the loop of most area is
    // an outer one, so its turn is the fill's.
    let orient = loops
        .iter()
        .map(area)
        .max_by(|a, b| a.abs().total_cmp(&b.abs()))
        .unwrap_or(0.0);
    let orient = if orient > 0.0 { 1.0f32 } else { -1.0 };
    if !swept && !monotone.triangulate(points, loops, tris) {
        earcut_loops(points, loops, orient, area, earcut, tris);
    }

    if fringe <= 0.0 {
        let base = out.verts.len() as u32;
        for &p in points.iter() {
            out.vert(p, 1.0);
        }
        for t in tris.iter() {
            out.tri(base + t[0], base + t[1], base + t[2]);
        }
        return;
    }

    // Points past the loops' are inside the fill (a fan's centre), drawn
    // fully covered without a fringe.
    let rim = loops.last().map_or(0, |r| r.end);
    // The outward unit normal of each loop's edge out of each point.
    normals.clear();
    normals.resize(points.len(), (0.0, 0.0));
    for r in loops.iter() {
        for i in r.clone() {
            let j = if i + 1 == r.end { r.start } else { i + 1 };
            let d = norm(points[j].x - points[i].x, points[j].y - points[i].y);
            normals[i] = if orient > 0.0 {
                (d.1, -d.0)
            } else {
                (-d.1, d.0)
            };
        }
    }
    let turns =
        |a: Point, b: Point, c: Point| (b.x - a.x) * (c.y - a.y) - (b.y - a.y) * (c.x - a.x);
    // Each point's edge in, by the point it leaves.
    prev_of.clear();
    prev_of.resize(points.len(), 0);
    for r in loops.iter() {
        for i in r.clone() {
            prev_of[i] = if i == r.start { r.end - 1 } else { i - 1 };
        }
    }
    // Each corner moves in half a pixel along its miter, unless that turns
    // a triangle over: a cusp, or a part thinner than a pixel. Then the
    // corner of it that moves furthest moves half as far, and so on, so
    // only there does the fringe lie further out.
    insets.clear();
    insets.resize(points.len(), 0.5);
    let moved = |i: usize, insets: &[f32]| {
        if i < rim {
            fringe_inner(
                points[i],
                [normals[prev_of[i]], normals[i]],
                fringe * insets[i],
            )
        } else {
            points[i]
        }
    };
    settle(insets, tris.iter().copied(), |[a, b, c], insets| {
        let was = turns(points[a], points[b], points[c]);
        let at = [a, b, c].map(|i| moved(i, insets));
        let now = turns(at[0], at[1], at[2]);
        (was != 0.0 && was * now <= 0.0).then(|| {
            let far = |k: usize| {
                let (p, q) = (points[[a, b, c][k]], at[k]);
                (q.x - p.x).hypot(q.y - p.y)
            };
            [a, b, c][(0..3)
                .max_by(|&i, &j| far(i).total_cmp(&far(j)))
                .unwrap_or(0)]
        })
    });
    corners.clear();
    for i in 0..rim {
        let c = fringe_corner(
            points[i],
            [normals[prev_of[i]], normals[i]],
            [insets[i], 0.5],
            1.0,
            orient,
            out,
        );
        corners.push(c);
    }
    for &p in &points[rim..] {
        let at = out.vert(p, 1.0);
        corners.push((at, at, at));
    }
    for t in tris.iter() {
        out.tri(
            corners[t[0] as usize].0,
            corners[t[1] as usize].0,
            corners[t[2] as usize].0,
        );
    }
    for r in loops.iter() {
        for i in r.clone() {
            let j = if i + 1 == r.end { r.start } else { i + 1 };
            let ((a, _, a_start), (b, b_end, _)) = (corners[i], corners[j]);
            out.tri(a, a_start, b_end);
            out.tri(a, b_end, b);
        }
    }
}

/// The closed loops of resolved commands into `points`, back to back, each
/// a range of `loops`; a point repeating the one before it dropped.
fn resolve_loops(
    cmds: &[PathCmd],
    points: &mut Vec<Point>,
    loops: &mut Vec<std::ops::Range<usize>>,
) {
    points.clear();
    loops.clear();
    let mut start = 0;
    for cmd in cmds {
        match *cmd {
            PathCmd::MoveTo(p) => {
                start = points.len();
                points.push(p);
            }
            PathCmd::LineTo(p) => {
                if points.last() != Some(&p) {
                    points.push(p);
                }
            }
            PathCmd::Close => {
                // A loop through one point twice can end on its first.
                while points.len() > start + 1 && points.last() == points.get(start) {
                    points.pop();
                }
                if points.len() - start >= 3 {
                    loops.push(start..points.len());
                } else {
                    points.truncate(start);
                }
            }
            PathCmd::QuadTo(..) | PathCmd::CubicTo(..) => {}
        }
    }
}

/// Triangulate the loops by ear clipping instead: each outer loop (turning
/// as `orient`) with the holes whose first point it holds most tightly.
fn earcut_loops(
    points: &[Point],
    loops: &[std::ops::Range<usize>],
    orient: f32,
    area: impl Fn(&std::ops::Range<usize>) -> f64,
    earcut: &mut crate::path::Earcut,
    tris: &mut Vec<[u32; 3]>,
) {
    let outer = |r: &std::ops::Range<usize>| (area(r) > 0.0) == (orient > 0.0);
    let holds = |r: &std::ops::Range<usize>, p: Point| {
        let mut w = 0;
        for i in r.clone() {
            let j = if i + 1 == r.end { r.start } else { i + 1 };
            let (a, b) = (points[i], points[j]);
            let side = (b.x - a.x) * (p.y - a.y) - (p.x - a.x) * (b.y - a.y);
            if a.y <= p.y && b.y > p.y && side > 0.0 {
                w += 1;
            } else if b.y <= p.y && a.y > p.y && side < 0.0 {
                w -= 1;
            }
        }
        w != 0
    };
    let mut flat: Vec<[f32; 2]> = Vec::new();
    let mut map: Vec<u32> = Vec::new();
    let mut holes: Vec<u32> = Vec::new();
    let mut local: Vec<u32> = Vec::new();
    for (k, r) in loops.iter().enumerate() {
        if !outer(r) {
            continue;
        }
        flat.clear();
        map.clear();
        holes.clear();
        for i in r.clone() {
            flat.push([points[i].x, points[i].y]);
            map.push(i as u32);
        }
        for hole in loops.iter() {
            if outer(hole) || !holds(r, points[hole.start]) {
                continue;
            }
            // The tightest outer loop holding it takes it.
            let tighter = loops.iter().enumerate().any(|(o, other)| {
                o != k
                    && outer(other)
                    && holds(other, points[hole.start])
                    && area(other).abs() < area(r).abs()
            });
            if tighter {
                continue;
            }
            holes.push(flat.len() as u32);
            for i in hole.clone() {
                flat.push([points[i].x, points[i].y]);
                map.push(i as u32);
            }
        }
        local.clear();
        earcut.triangulate(&flat, &holes, 0, &mut local);
        tris.extend(
            local
                .as_chunks::<3>()
                .0
                .iter()
                .map(|t| t.map(|i| map[i as usize])),
        );
    }
}

/// Whether two strokes share the geometry-affecting style (everything but
/// color). Used to route a color-only change to the paint plane while any shape
/// change routes to a geometry rebuild.
fn stroke_geometry_eq(a: &Stroke, b: &Stroke) -> bool {
    a.width == b.width
        && a.cap == b.cap
        && a.join == b.join
        && a.miter_limit == b.miter_limit
        && a.align == b.align
        && a.hairline == b.hairline
        && a.dash == b.dash
}

/// Split a centerline (`ring`, optionally closed) into the "on" runs of a dash
/// pattern. The pattern alternates on/off starting with the first segment;
/// `offset` advances the starting phase. Returns each on-run as its own point
/// list ready to stroke as an open polyline. With `dots`, a run of no length
/// is kept as a sliver along the line, for its caps to draw a dot.
pub(crate) fn dash_runs(
    ring: &[Point],
    closed: bool,
    dash: &DashPattern,
    dots: bool,
) -> Vec<Vec<Point>> {
    let runs = dash.runs();
    let period: f32 = runs.iter().sum();
    // A pattern with a negative or endless run, or none of any length, draws
    // the line whole.
    if !(period > 0.0 && period.is_finite()) || runs.iter().any(|r| !(*r >= 0.0)) {
        return vec![ring.to_vec()];
    }
    // Unroll a closed ring into an open polyline that revisits the start.
    let mut pts: Vec<Point> = ring.to_vec();
    if closed && ring.len() >= 2 {
        pts.push(ring[0]);
    }
    if pts.len() < 2 {
        return Vec::new();
    }
    // A pattern too fine for its line's length draws it whole: past
    // `MAX_DASHES` periods the dashes are finer than anything shown, and a
    // period below an `f32` step of the distance run would stop the walk
    // from moving on.
    let length: f32 = pts
        .windows(2)
        .map(|w| ((w[1].x - w[0].x).powi(2) + (w[1].y - w[0].y).powi(2)).sqrt())
        .sum();
    if !length.is_finite() || length / period > MAX_DASHES {
        return vec![ring.to_vec()];
    }

    // Phase within the pattern; `on` tracks whether the current run paints.
    // An odd list swaps on and off each pass, so its phase spans two passes.
    let laps = 1 + runs.len() % 2;
    let mut phase = dash.offset.rem_euclid(period * laps as f32);
    let (mut idx, mut on) = {
        let mut acc = 0.0;
        let mut i = 0;
        let mut painting = true;
        while acc + runs[i % runs.len()] <= phase && i + 1 < runs.len() * laps {
            acc += runs[i % runs.len()];
            i += 1;
            painting = !painting;
        }
        phase -= acc;
        (i % runs.len(), painting)
    };
    let mut remaining = runs[idx] - phase;

    let mut out: Vec<Vec<Point>> = Vec::new();
    let mut cur: Vec<Point> = Vec::new();
    if on {
        cur.push(pts[0]);
    }

    for w in pts.windows(2) {
        let (a, b) = (w[0], w[1]);
        let seg = ((b.x - a.x).powi(2) + (b.y - a.y).powi(2)).sqrt();
        if seg <= 0.0 {
            continue;
        }
        let (dx, dy) = ((b.x - a.x) / seg, (b.y - a.y) / seg);
        let mut travelled = 0.0;
        while seg - travelled > remaining {
            travelled += remaining;
            let p = Point::new(a.x + dx * travelled, a.y + dy * travelled);
            if on {
                // End of an on-run: close it at `p`.
                match cur.as_slice() {
                    [start] if *start == p && dots => {
                        cur.push(Point::new(p.x + dx * DOT, p.y + dy * DOT));
                    }
                    _ => cur.push(p),
                }
                out.push(std::mem::take(&mut cur));
            } else {
                // Start of an on-run: begin a fresh run at `p`.
                cur.push(p);
            }
            // Advance to the next run.
            idx = (idx + 1) % runs.len();
            on = !on;
            remaining = runs[idx];
        }
        remaining -= seg - travelled;
        if on {
            cur.push(b);
        }
    }
    if on && cur.len() >= 2 {
        out.push(cur);
    }
    out
}

/// How long a dash of no length runs, for its caps to know their way.
const DOT: f32 = 0.01;

/// The most dash periods one line is split into.
const MAX_DASHES: f32 = 65_536.0;

/// The scratch a stroke builds its centerline in.
struct Lines<'a> {
    line: &'a mut Vec<Point>,
    shifted: &'a mut Vec<Point>,
    segs: &'a mut Vec<Seg>,
}

/// A centerline segment: its unit direction and length.
#[derive(Clone, Copy, Default)]
struct Seg {
    dir: (f32, f32),
    len: f32,
}

fn stroke_subpath(
    points: &[Point],
    closed: bool,
    stroke: Stroke,
    fringe: f32,
    mut lines: Lines,
    out: &mut Emit,
) {
    // A fringe is a device pixel wide at its bucket. A hairline is one
    // device pixel; a stroke thinner than one draws one pixel wide at the
    // coverage its width would have had, so it fades rather than breaks up.
    let pixel = if fringe > 0.0 { fringe } else { 1.0 };
    let (hw, thin) = if stroke.hairline {
        (pixel * 0.5, 1.0)
    } else {
        let hw = stroke.width * 0.5;
        if fringe > 0.0 && hw > 0.0 && hw * 2.0 < fringe {
            (fringe * 0.5, hw * 2.0 / fringe)
        } else {
            (hw, 1.0)
        }
    };
    if points.len() < 2 || hw <= 0.0 {
        return;
    }

    // Normalize to a point ring (a closed subpath drops its duplicated closing
    // point and wraps).
    let ring: &[Point] = match points.split_last() {
        Some((last, head)) if closed && head.first() == Some(last) => head,
        _ => points,
    };

    match &stroke.dash {
        Some(dash) if dash.len > 0 => {
            for run in dash_runs(ring, closed, dash, stroke.cap != LineCap::Butt) {
                // Each "on" run is a standalone open polyline with the stroke's caps.
                stroke_polyline(&run, false, hw, thin, &stroke, fringe, &mut lines, out);
            }
        }
        _ => stroke_polyline(ring, closed, hw, thin, &stroke, fringe, &mut lines, out),
    }
}

/// How a stroke's strip is built: its outline's offset from the centerline,
/// the weights of its center and outline vertices, and its join and cap.
struct Strip {
    /// Half-width plus half the fringe: how far the outline vertices sit
    /// from the centerline.
    reach: f32,
    fringe: f32,
    /// The center vertices' weight, `reach / fringe` (`1` without a fringe).
    center: f32,
    /// The outline vertices' weight, `0` (`1` without a fringe).
    rim: f32,
    join: LineJoin,
    miter_limit: f32,
    cap: LineCap,
}

/// The vertices a stroke's strip has at one centerline point: its center, and
/// on each side (`[left, right]`) the outline vertex that ends the segment
/// coming in and the one that starts the segment going out — one vertex
/// where the outline runs straight on.
#[derive(Clone, Copy)]
struct Section {
    center: u32,
    end: [u32; 2],
    start: [u32; 2],
}

/// Stroke one polyline (or closed ring) of centerline points at half-width
/// `hw`, with a coverage fringe `fringe` wide (none at `0`).
///
/// The stroke is one strip: at every centerline point a center vertex, and on
/// each side the outline vertices `hw + fringe / 2` out. The center weighs
/// that reach over `fringe` and the outline `0`, so the interpolated weight,
/// which the shader clamps to `[0, 1]`, is the distance to the outline over
/// the fringe: coverage ramps across a fringe centered on the stroke's edge
/// (`0.5` at `hw`), along a segment, around a join or cap and up to a miter's
/// tip alike.
/// Neighbouring segments share their section's vertices, so no triangle
/// overlaps another but inside a corner too tight for its inner offset lines
/// to meet on both segments.
#[allow(clippy::too_many_arguments)]
fn stroke_polyline(
    points: &[Point],
    closed: bool,
    hw: f32,
    thin: f32,
    stroke: &Stroke,
    fringe: f32,
    lines: &mut Lines,
    out: &mut Emit,
) {
    let Lines {
        line,
        shifted,
        segs,
    } = lines;
    distinct_into(points, closed, line);
    // A closed outline of two points is a line out and back.
    let closed = closed && line.len() >= 3;
    if line.len() < 2 {
        return;
    }
    // Alignment moves a closed centerline toward its inside or outside; an
    // open one has neither and stays centered.
    let (off_l, off_r) = stroke.align.rails(hw, closed);
    let mid = (off_l + off_r) * 0.5;
    let pts = if closed && mid != 0.0 {
        offset_ring(line, mid, shifted);
        shifted
    } else {
        line
    };
    let n = pts.len();
    if !closed && stroke.cap == LineCap::Square {
        // A square cap is the line run on by its half-width, ended flat.
        for (end, next) in [(0, 1), (n - 1, n - 2)] {
            let (p, q) = (pts[end], pts[next]);
            let d = norm(p.x - q.x, p.y - q.y);
            pts[end] = Point::new(p.x + d.0 * hw, p.y + d.1 * hw);
        }
    }
    let reach = hw + fringe * 0.5;
    // A stroke drawn wider than it is (under a pixel) keeps its own
    // coverage: its weights scaled by `thin`.
    let (center, rim) = if fringe > 0.0 {
        (reach / fringe * thin, 0.0)
    } else {
        (1.0, 1.0)
    };
    let strip = Strip {
        reach,
        fringe,
        center,
        rim,
        join: stroke.join,
        miter_limit: stroke.miter_limit,
        cap: stroke.cap,
    };
    let pts: &[Point] = pts;
    segs.clear();
    segs.extend((0..n).map(|i| {
        let (a, b) = (pts[i], pts[(i + 1) % n]);
        let len = ((b.x - a.x).powi(2) + (b.y - a.y).powi(2)).sqrt();
        Seg {
            dir: norm(b.x - a.x, b.y - a.y),
            len,
        }
    }));
    let line = Centerline { pts, segs, closed };
    let mut first = None;
    let mut prev: Option<Section> = None;
    for v in 0..n {
        let section = stroke_section(&line, v, &strip, out);
        if let Some(prev) = prev {
            stroke_segment(prev, section, out);
        }
        first.get_or_insert(section);
        prev = Some(section);
    }
    if closed && let (Some(last), Some(first)) = (prev, first) {
        stroke_segment(last, first, out);
    }
}

/// The strip between two sections: on each side, the quad from the center
/// line to the outline.
fn stroke_segment(a: Section, b: Section, out: &mut Emit) {
    out.tri(a.center, a.start[0], b.end[0]);
    out.tri(a.center, b.end[0], b.center);
    out.tri(a.center, b.center, b.end[1]);
    out.tri(a.center, b.end[1], a.start[1]);
}

/// A stroke's centerline: its points, and segment `i` from point `i` to the
/// next (wrapping round a closed one).
struct Centerline<'a> {
    pts: &'a [Point],
    segs: &'a [Seg],
    closed: bool,
}

impl Centerline<'_> {
    /// The segments coming into and going out of point `v`. `None` at an
    /// open end.
    fn turn_at(&self, v: usize) -> Option<(Seg, Seg)> {
        let n = self.pts.len();
        if !self.closed && (v == 0 || v + 1 >= n) {
            return None;
        }
        Some((self.segs[(v + n - 1) % n], self.segs[v]))
    }
}

/// The side a turn's outer corner lies on (`1` left of the path, `-1`
/// right), and how far back along each segment its inner offset lines meet,
/// per unit of reach. `None` for a straight run or a reversal.
fn inner_reach(d0: (f32, f32), d1: (f32, f32)) -> Option<(f32, f32)> {
    let cross = d0.0 * d1.1 - d0.1 * d1.0;
    let dot = d0.0 * d1.0 + d0.1 * d1.1;
    if (cross.abs() < 1e-4 && dot > 0.0) || 1.0 + dot < 1e-3 {
        return None;
    }
    let outer = if cross > 0.0 { -1.0 } else { 1.0 };
    Some((outer, cross.abs() / (1.0 + dot)))
}

/// Emit the vertices of the strip at centerline point `v`, with its join or
/// cap.
fn stroke_section(line: &Centerline, v: usize, strip: &Strip, out: &mut Emit) -> Section {
    let n = line.pts.len();
    let p = line.pts[v];
    let reach = strip.reach;
    let at = |dir: (f32, f32), k: f32| Point::new(p.x + dir.0 * k, p.y + dir.1 * k);
    let left = |d: (f32, f32)| (-d.1, d.0);
    let center = out.vert(p, strip.center);
    let Some((s0, s1)) = line.turn_at(v) else {
        // An open end: its cap.
        let (d, away) = if v == 0 {
            let d = line.segs[0].dir;
            (d, (-d.0, -d.1))
        } else {
            let d = line.segs[n - 2].dir;
            (d, d)
        };
        let nl = left(d);
        let l = out.vert(at(nl, reach), strip.rim);
        let r = out.vert(at(nl, -reach), strip.rim);
        match strip.cap {
            LineCap::Round => {
                let sweep = std::f32::consts::PI.copysign(nl.0 * away.1 - nl.1 * away.0);
                arc(
                    out,
                    center,
                    p,
                    l,
                    nl.1.atan2(nl.0),
                    sweep,
                    r,
                    reach,
                    strip.rim,
                );
            }
            // A square cap's run-on was added to the centerline.
            LineCap::Butt | LineCap::Square if strip.fringe > 0.0 => {
                let f = strip.fringe * 0.5;
                let past = |q: Point| Point::new(q.x + away.0 * f, q.y + away.1 * f);
                let lx = out.vert(past(at(nl, reach)), 0.0);
                let rx = out.vert(past(at(nl, -reach)), 0.0);
                out.tri(center, l, lx);
                out.tri(center, lx, rx);
                out.tri(center, rx, r);
            }
            LineCap::Butt | LineCap::Square => {}
        }
        return Section {
            center,
            end: [l, r],
            start: [l, r],
        };
    };
    let (d0, d1) = (s0.dir, s1.dir);
    let (n0, n1) = (left(d0), left(d1));
    let Some((outer, pull)) = inner_reach(d0, d1) else {
        let dot = d0.0 * d1.0 + d0.1 * d1.1;
        if dot > 0.0 {
            // Straight on: one vertex per side.
            let nm = norm(n0.0 + n1.0, n0.1 + n1.1);
            let l = out.vert(at(nm, reach), strip.rim);
            let r = out.vert(at(nm, -reach), strip.rim);
            return Section {
                center,
                end: [l, r],
                start: [l, r],
            };
        }
        // Back the way it came: each segment ends square, a round join
        // turning about the end.
        let end = [
            out.vert(at(n0, reach), strip.rim),
            out.vert(at(n0, -reach), strip.rim),
        ];
        if strip.join == LineJoin::Round {
            let sweep = std::f32::consts::PI.copysign(n0.0 * d0.1 - n0.1 * d0.0);
            arc(
                out,
                center,
                p,
                end[0],
                n0.1.atan2(n0.0),
                sweep,
                end[1],
                reach,
                strip.rim,
            );
        }
        return Section {
            center,
            end,
            start: [end[1], end[0]],
        };
    };
    let (o, i) = if outer > 0.0 { (0, 1) } else { (1, 0) };
    let k = 1.0 / (1.0 + n0.0 * n1.0 + n0.1 * n1.1);
    let m = ((n0.0 + n1.0) * k, (n0.1 + n1.1) * k);

    // The outer side: each segment ends square, the join filling the wedge.
    let p0 = out.vert(at(n0, outer * reach), strip.rim);
    let p1 = out.vert(at(n1, outer * reach), strip.rim);
    let limit = strip.miter_limit;
    match strip.join {
        LineJoin::Miter if m.0 * m.0 + m.1 * m.1 <= limit * limit => {
            let apex = out.vert(at(m, outer * reach), strip.rim);
            out.tri(center, p0, apex);
            out.tri(center, apex, p1);
        }
        LineJoin::Round => {
            let a0 = (outer * n0.1).atan2(outer * n0.0);
            let a1 = (outer * n1.1).atan2(outer * n1.0);
            let mut sweep = a1 - a0;
            if sweep > std::f32::consts::PI {
                sweep -= std::f32::consts::TAU;
            } else if sweep < -std::f32::consts::PI {
                sweep += std::f32::consts::TAU;
            }
            arc(out, center, p, p0, a0, sweep, p1, reach, strip.rim);
        }
        _ => out.tri(center, p0, p1),
    }

    // The inner side: the segments meet where their offset lines cross,
    // unless that lies past what either segment (less a neighbour pulling at
    // the same side) has to give.
    let room = |len: f32, other: usize| {
        let theirs = line
            .turn_at(other)
            .and_then(|(a, b)| inner_reach(a.dir, b.dir))
            .filter(|&(side, _)| side == outer)
            .map_or(0.0, |(_, pull)| pull * reach);
        len - theirs
    };
    let (len0, len1) = (s0.len, s1.len);
    let need = pull * reach;
    let (inner_end, inner_start) =
        if need <= room(len0, (v + n - 1) % n) && need <= room(len1, (v + 1) % n) {
            let meet = out.vert(at(m, -outer * reach), strip.rim);
            (meet, meet)
        } else {
            (
                out.vert(at(n0, -outer * reach), strip.rim),
                out.vert(at(n1, -outer * reach), strip.rim),
            )
        };
    let mut end = [0; 2];
    let mut start = [0; 2];
    (end[o], start[o]) = (p0, p1);
    (end[i], start[i]) = (inner_end, inner_start);
    Section { center, end, start }
}

/// A fan about vertex `center` (at `c`) along an arc of radius `r`: from vertex
/// `from` at angle `start`, sweeping `sweep`, to vertex `to`, its points
/// weighing `rim`.
#[allow(clippy::too_many_arguments)]
fn arc(
    out: &mut Emit,
    center: u32,
    c: Point,
    from: u32,
    start: f32,
    sweep: f32,
    to: u32,
    r: f32,
    rim: f32,
) {
    // At most `MAX_ARC_STEPS` a half turn: past that the steps are finer than
    // a quarter point off the arc for any radius a stroke is drawn at, and an
    // endless width would otherwise step four billion times.
    let half_turns = (sweep.abs() / core::f32::consts::PI).ceil().max(1.0);
    let most = (half_turns as u32).saturating_mul(MAX_ARC_STEPS);
    let steps = ((sweep.abs() * r / ROUND_STEP).ceil() as u32).clamp(1, most.max(1));
    let mut prev = from;
    for s in 1..steps {
        let ang = start + sweep * s as f32 / steps as f32;
        let q = out.vert(Point::new(c.x + ang.cos() * r, c.y + ang.sin() * r), rim);
        out.tri(center, prev, q);
        prev = q;
    }
    out.tri(center, prev, to);
}

/// Move closed outline `ring` `by` along its left normal into `out`, each
/// corner where its two edges' moved lines meet (at most four times as far
/// out).
fn offset_ring(ring: &[Point], by: f32, out: &mut Vec<Point>) {
    let n = ring.len();
    // Which side the inside lies on: left of every edge when the signed area
    // is positive. `by` is toward the right of an outline whose inside is the
    // right, so it flips for one whose inside is the left.
    let area: f32 = (0..n)
        .map(|i| {
            let (a, b) = (ring[i], ring[(i + 1) % n]);
            a.x * b.y - b.x * a.y
        })
        .sum();
    let by = if area > 0.0 { -by } else { by };
    out.clear();
    for i in 0..n {
        let (a, p, b) = (ring[(i + n - 1) % n], ring[i], ring[(i + 1) % n]);
        let d0 = norm(p.x - a.x, p.y - a.y);
        let d1 = norm(b.x - p.x, b.y - p.y);
        let (n0, n1) = ((-d0.1, d0.0), (-d1.1, d1.0));
        let dot = n0.0 * n1.0 + n0.1 * n1.1;
        let m = if 1.0 + dot > 0.125 {
            let k = 1.0 / (1.0 + dot);
            ((n0.0 + n1.0) * k, (n0.1 + n1.1) * k)
        } else {
            let b = norm(n0.0 + n1.0, n0.1 + n1.1);
            if b == (0.0, 0.0) {
                n0
            } else {
                (b.0 * 4.0, b.1 * 4.0)
            }
        };
        out.push(Point::new(p.x + m.0 * by, p.y + m.1 * by));
    }
}

/// Normalize a 2D vector; returns `(0, 0)` for a near-zero input.
fn norm(x: f32, y: f32) -> (f32, f32) {
    let len = (x * x + y * y).sqrt();
    if len < 1e-6 {
        (0.0, 0.0)
    } else {
        (x / len, y / len)
    }
}

fn geo_vert(p: Point, edge: f32) -> GeoVertex {
    GeoVertex {
        pos: [p.x, p.y],
        edge,
        dir: [0.0, 0.0],
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn contains_is_inclusive_near_exclusive_far() {
        let r = Rect {
            x: 10.0,
            y: 20.0,
            w: 30.0,
            h: 40.0,
        };
        // Interior point hits.
        assert!(r.contains(15.0, 25.0));
        // Near corner is inclusive.
        assert!(r.contains(10.0, 20.0));
        // Far edges are exclusive (a point on x+w / y+h misses).
        assert!(!r.contains(40.0, 25.0));
        assert!(!r.contains(15.0, 60.0));
        assert!(!r.contains(40.0, 60.0));
        // Outside on any side misses.
        assert!(!r.contains(9.0, 25.0));
        assert!(!r.contains(15.0, 19.0));
    }

    #[test]
    fn zero_size_rect_contains_nothing() {
        let r = Rect {
            x: 5.0,
            y: 5.0,
            w: 0.0,
            h: 0.0,
        };
        // Its own origin is on the (coincident) far edge, so it never hits.
        assert!(!r.contains(5.0, 5.0));
    }

    #[test]
    fn quad_instance_layout_matches_schema() {
        // The derived layout must validate against the shader schema — the same
        // check `create_pipeline` performs at registration.
        assert_eq!(
            QuadInstance::LAYOUT.validate_against(&quad_schema()),
            Ok(())
        );
    }

    #[test]
    fn analytic_rrect_instance_layout_matches_schema() {
        assert_eq!(
            AnalyticRRectInstance::LAYOUT.validate_against(&analytic_rrect_schema()),
            Ok(())
        );
    }

    #[test]
    fn analytic_ellipse_instance_layout_matches_schema() {
        assert_eq!(
            AnalyticEllipseInstance::LAYOUT.validate_against(&analytic_ellipse_schema()),
            Ok(())
        );
    }

    #[test]
    fn analytic_rrect_lowers_to_instance_with_per_corner_radii() {
        let r = AnalyticRRect {
            rect: Rect {
                x: 10.0,
                y: 20.0,
                w: 30.0,
                h: 40.0,
            },
            color: Rgba {
                r: 1.0,
                g: 0.5,
                b: 0.25,
                a: 1.0,
            },
            radius: Corners {
                left_top: 1.0,
                right_top: 2.0,
                right_bottom: 3.0,
                left_bottom: 4.0,
                ..Corners::SHARP
            },
            border: Border {
                width: 2.0,
                color: Rgba {
                    r: 0.0,
                    g: 0.0,
                    b: 0.0,
                    a: 1.0,
                },
            },
        };
        let inst = r.to_instance();
        assert_eq!(inst.rect_pos, [10.0, 20.0]);
        assert_eq!(inst.rect_size, [30.0, 40.0]);
        assert_eq!(inst.color, [1.0, 0.5, 0.25, 1.0]);
        // Corner order: left_top, right_top, right_bottom, left_bottom.
        assert_eq!(inst.radius, [1.0, 2.0, 3.0, 4.0]);
        assert_eq!(inst.border_width, 2.0);
        assert_eq!(inst.border_color, [0.0, 0.0, 0.0, 1.0]);
    }

    #[test]
    fn analytic_ellipse_lowers_to_instance() {
        let e = AnalyticEllipse {
            rect: Rect {
                x: 10.0,
                y: 20.0,
                w: 30.0,
                h: 40.0,
            },
            color: Rgba {
                r: 0.2,
                g: 0.4,
                b: 0.6,
                a: 0.8,
            },
            border: Border {
                width: 3.0,
                color: Rgba {
                    r: 1.0,
                    g: 1.0,
                    b: 1.0,
                    a: 1.0,
                },
            },
        };
        let inst = e.to_instance();
        assert_eq!(inst.rect_pos, [10.0, 20.0]);
        assert_eq!(inst.rect_size, [30.0, 40.0]);
        assert_eq!(inst.color, [0.2, 0.4, 0.6, 0.8]);
        assert_eq!(inst.border_width, 3.0);
        assert_eq!(inst.border_color, [1.0, 1.0, 1.0, 1.0]);
    }

    #[test]
    fn analytic_capsule_instance_layout_matches_schema() {
        assert_eq!(
            AnalyticCapsuleInstance::LAYOUT.validate_against(&analytic_capsule_schema()),
            Ok(())
        );
    }

    #[test]
    fn analytic_capsule_lowers_to_instance() {
        let c = AnalyticCapsule {
            rect: Rect {
                x: 10.0,
                y: 20.0,
                w: 30.0,
                h: 40.0,
            },
            color: Rgba {
                r: 0.2,
                g: 0.4,
                b: 0.6,
                a: 0.8,
            },
            border: Border {
                width: 3.0,
                color: Rgba {
                    r: 1.0,
                    g: 1.0,
                    b: 1.0,
                    a: 1.0,
                },
            },
        };
        let inst = c.to_instance();
        assert_eq!(inst.rect_pos, [10.0, 20.0]);
        assert_eq!(inst.rect_size, [30.0, 40.0]);
        assert_eq!(inst.color, [0.2, 0.4, 0.6, 0.8]);
        assert_eq!(inst.border_width, 3.0);
        assert_eq!(inst.border_color, [1.0, 1.0, 1.0, 1.0]);
    }

    #[test]
    fn analytic_shadow_instance_layout_matches_schema() {
        assert_eq!(
            ShadowInstance::LAYOUT.validate_against(&analytic_shadow_schema()),
            Ok(())
        );
    }

    #[test]
    fn analytic_shadow_lowers_to_instance() {
        let s = AnalyticShadow {
            rect: Rect {
                x: 10.0,
                y: 20.0,
                w: 30.0,
                h: 40.0,
            },
            color: Rgba {
                r: 0.1,
                g: 0.2,
                b: 0.3,
                a: 0.5,
            },
            radius: Corners::uniform(6.0),
            offset: [2.0, -3.0],
            sigma: 4.0,
            spread: 1.5,
            shape: ShadowShape::Capsule,
            inner: false,
        };
        let inst = s.to_instance();
        assert_eq!(inst.rect_pos, [10.0, 20.0]);
        assert_eq!(inst.rect_size, [30.0, 40.0]);
        assert_eq!(inst.color, [0.1, 0.2, 0.3, 0.5]);
        // 6px radii fit within the 30x40 rect, so normalization is a no-op.
        assert_eq!(inst.radius, [6.0, 6.0, 6.0, 6.0]);
        assert_eq!(inst.offset, [2.0, -3.0]);
        assert_eq!(inst.sigma, 4.0);
        assert_eq!(inst.spread, 1.5);
        assert_eq!(inst.shape, 2);
        assert_eq!(inst.inner, 0);
    }

    #[test]
    fn shadow_shape_maps_to_stable_codes() {
        assert_eq!(ShadowShape::RoundedBox.as_u32(), 0);
        assert_eq!(ShadowShape::Ellipse.as_u32(), 1);
        assert_eq!(ShadowShape::Capsule.as_u32(), 2);
    }

    #[test]
    fn analytic_line_instance_layout_matches_schema() {
        assert_eq!(
            AnalyticLineInstance::LAYOUT.validate_against(&analytic_line_schema()),
            Ok(())
        );
    }

    #[test]
    fn analytic_line_lowers_to_instance() {
        let l = AnalyticLine {
            p0: Point::new(10.0, 20.0),
            p1: Point::new(30.0, 40.0),
            width: 4.0,
            color: Rgba {
                r: 0.2,
                g: 0.4,
                b: 0.6,
                a: 0.8,
            },
            cap: LineCap::Round,
            join: LineJoin::Bevel,
            miter_limit: 4.0,
            border: Border {
                width: 1.5,
                color: Rgba {
                    r: 1.0,
                    g: 1.0,
                    b: 1.0,
                    a: 1.0,
                },
            },
        };
        let inst = l.to_instance();
        assert_eq!(inst.p0, [10.0, 20.0]);
        assert_eq!(inst.p1, [30.0, 40.0]);
        assert_eq!(inst.width, 4.0);
        assert_eq!(inst.color, [0.2, 0.4, 0.6, 0.8]);
        assert_eq!(inst.cap, 2); // round
        assert_eq!(inst.join, 1); // bevel
        assert_eq!(inst.miter_limit, 4.0);
        assert_eq!(inst.border_width, 1.5);
        assert_eq!(inst.border_color, [1.0, 1.0, 1.0, 1.0]);
    }

    #[test]
    fn gradient_instance_layout_matches_schema() {
        assert_eq!(
            GradientInstance::LAYOUT.validate_against(&gradient_schema()),
            Ok(())
        );
    }

    #[test]
    fn gradient_lowers_to_instance() {
        // A radial gradient: p1 carries (radius, _), lowered to its start
        // circle's center, the frame scaling by the radius. Two stops →
        // inline path.
        let g = Gradient {
            rect: Rect {
                x: 10.0,
                y: 20.0,
                w: 30.0,
                h: 40.0,
            },
            kind: GradientKind::Radial,
            extend: ExtendMode::Repeat,
            p0: Point::new(25.0, 40.0),
            p1: Point::new(15.0, 0.0),
            stops: vec![
                GradientStop {
                    offset: 0.0,
                    color: Rgba::new(1.0, 0.0, 0.0, 1.0),
                },
                GradientStop {
                    offset: 1.0,
                    color: Rgba::new(0.0, 0.0, 1.0, 0.5),
                },
            ],
            interp: InterpolationSpace::LinearRgb,
            mask: None,
        };
        // Inline two-stop path: use_lut == 0, colors carried premultiplied.
        let inst = g.to_instance(0.0, false);
        assert_eq!(inst.rect, [10.0, 20.0, 30.0, 40.0]);
        assert_eq!(inst.kind, 1); // radial
        assert_eq!(inst.extend, 1); // repeat
        assert_eq!(inst.points, [25.0, 40.0, 0.0, 0.0]);
        assert_eq!(inst.frame, [1.0 / 15.0, 0.0, 0.0, 1.0 / 15.0]);
        assert_eq!(inst.use_lut, 0);
        // Premultiplied: opaque red stays, translucent blue scales rgb by a.
        assert_eq!(inst.color0, [1.0, 0.0, 0.0, 1.0]);
        assert_eq!(inst.color1, [0.0, 0.0, 0.5, 0.5]);

        // LUT path: colors zeroed (shader ignores them), lut_v/use_lut set.
        let lut = g.to_instance(0.375, true);
        assert_eq!(lut.use_lut, 1);
        assert_eq!(lut.lut_v, 0.375);
        assert_eq!(lut.color0, [0.0; 4]);
        assert_eq!(lut.color1, [0.0; 4]);
    }

    #[test]
    fn a_radial_ramp_runs_from_its_start_circle_to_its_end_circle() {
        let stops = vec![
            GradientStop {
                offset: 0.0,
                color: Rgba::new(0.0, 0.0, 0.0, 1.0),
            },
            GradientStop {
                offset: 1.0,
                color: Rgba::new(1.0, 1.0, 1.0, 1.0),
            },
        ];
        let near = |a: Option<f32>, b: f32| a.is_some_and(|a| (a - b).abs() < 1e-4);
        // About (50, 50) out to 40: the distance over the radius.
        let plain = GradientPaint::radial(Point::new(50.0, 50.0), 40.0, stops.clone());
        assert!(near(plain.t_at(Point::new(50.0, 50.0)), 0.0));
        assert!(near(plain.t_at(Point::new(70.0, 50.0)), 0.5));
        assert!(near(plain.t_at(Point::new(50.0, 110.0)), 1.5));
        // Focused 20 right of the center: 0 there, 1 on the end circle on
        // either side of it.
        let focused = GradientPaint {
            radial: Some(RadialShape::focused(Point::new(20.0, 0.0), 0.0)),
            ..plain.clone()
        };
        assert!(near(focused.t_at(Point::new(70.0, 50.0)), 0.0));
        assert!(near(focused.t_at(Point::new(90.0, 50.0)), 1.0));
        assert!(near(focused.t_at(Point::new(10.0, 50.0)), 1.0));
        assert!(near(focused.t_at(Point::new(50.0, 50.0)), 20.0 / 60.0));
        // A start circle wider than the end one: 0 on it, 1 on the end one.
        let wide = GradientPaint {
            radial: Some(RadialShape::focused(Point::new(0.0, 0.0), 60.0)),
            ..plain.clone()
        };
        assert!(near(wide.t_at(Point::new(110.0, 50.0)), 0.0));
        assert!(near(wide.t_at(Point::new(90.0, 50.0)), 1.0));
        assert!(near(wide.t_at(Point::new(100.0, 50.0)), 0.5));
        // A start point outside the end circle: only its cone is drawn.
        let outside = GradientPaint {
            radial: Some(RadialShape::focused(Point::new(80.0, 0.0), 0.0)),
            ..plain.clone()
        };
        assert!(near(outside.t_at(Point::new(130.0, 50.0)), 0.0));
        assert!(near(outside.t_at(Point::new(90.0, 50.0)), 1.0));
        assert_eq!(outside.t_at(Point::new(140.0, 50.0)), None);
        assert_eq!(outside.t_at(Point::new(130.0, 10.0)), None);
        // Stretched twice as wide: an ellipse.
        let ellipse = plain.placed(&Affine2::new(2.0, 0.0, 0.0, 1.0, -50.0, 0.0));
        assert!(near(ellipse.t_at(Point::new(130.0, 50.0)), 1.0));
        assert!(near(ellipse.t_at(Point::new(50.0, 90.0)), 1.0));
        assert!(near(ellipse.t_at(Point::new(90.0, 50.0)), 0.5));
    }

    #[test]
    fn a_placed_linear_ramp_keeps_its_isolines() {
        let g = GradientPaint::linear(Point::new(0.0, 0.0), Point::new(10.0, 10.0), Vec::new());
        // Squashed to half its height: the ramp's isolines, once x + y = c,
        // become x + 2y = c.
        let m = Affine2::new(1.0, 0.0, 0.0, 0.5, 0.0, 0.0);
        let placed = g.placed(&m);
        for p in [
            Point::new(3.0, 7.0),
            Point::new(-2.0, 5.0),
            Point::new(9.0, 1.0),
        ] {
            let q = m.transform_point(Vec2::new(p.x, p.y));
            let (a, b) = (
                g.t_at(p).unwrap(),
                placed.t_at(Point::new(q.x, q.y)).unwrap(),
            );
            assert!((a - b).abs() < 1e-5, "{a} vs {b}");
        }
    }

    #[test]
    fn a_point_lies_in_the_box_as_its_corners_are_drawn() {
        let rect = Rect::new(0.0, 0.0, 100.0, 60.0);
        // Drawn 20 round: the corner's square is (0, 0) to (20, 20).
        let c = Corners::uniform(10.0);
        let at = |shape, x, y| c.shaped(shape).contains(rect, x, y);
        assert!(at(CornerShape::ROUND, 50.0, 1.0) && at(CornerShape::ROUND, 1.0, 30.0));
        assert!(!at(CornerShape::ROUND, 101.0, 30.0));
        // Off the round curve's diagonal, (5.86, 5.86), on each side.
        assert!(!at(CornerShape::ROUND, 5.0, 5.0) && at(CornerShape::ROUND, 7.0, 7.0));
        // A bevel cuts the diagonal at (10, 10); a squircle bulges past the
        // round curve; a square keeps almost all of the corner.
        assert!(!at(CornerShape::BEVEL, 9.0, 9.0) && at(CornerShape::BEVEL, 11.0, 11.0));
        assert!(at(CornerShape::SQUIRCLE, 4.5, 4.5));
        assert!(at(CornerShape::SQUARE, 0.5, 0.5));
        // A scoop gives up the middle of its square, a notch all of it.
        assert!(!at(CornerShape::SCOOP, 12.0, 12.0) && at(CornerShape::SCOOP, 18.0, 18.0));
        assert!(!at(CornerShape::NOTCH, 19.0, 19.0) && at(CornerShape::NOTCH, 21.0, 1.0));
        // The other corners mirror it.
        assert!(!at(CornerShape::BEVEL, 91.0, 51.0) && at(CornerShape::BEVEL, 89.0, 49.0));
        // A smooth corner crosses the diagonal where the round one does, but
        // reaches 30 along each side, half the shorter one, where the round
        // one is already straight.
        let smooth = CornerShape::SMOOTH;
        assert!(!at(smooth, 5.5, 5.5) && at(smooth, 6.2, 6.2));
        assert!(!at(smooth, 0.05, 22.0) && at(CornerShape::ROUND, 0.05, 22.0));
        assert!(at(smooth, 0.05, 33.0) && at(smooth, 0.05, 27.0));
        assert!(!at(smooth, 94.5, 54.5) && at(smooth, 93.8, 53.8));
    }

    #[test]
    fn corners_within_the_box_pass_through_unscaled() {
        let c = Corners {
            left_top: 4.0,
            right_top: 4.0,
            right_bottom: 4.0,
            left_bottom: 4.0,
            ..Corners::SHARP
        };
        // Every edge sum (8) fits within 20 → no scaling.
        assert_eq!(c.normalized(20.0, 20.0), c);
    }

    #[test]
    fn oversized_corners_scale_by_one_uniform_factor() {
        // Top edge wants 30+10 across a 20-wide box → the tightest ratio is
        // 20/40 = 0.5, and every corner shrinks by that same factor so the
        // shape stays proportional (CSS Backgrounds 3 §5.5, overlapping curves).
        let c = Corners {
            left_top: 30.0,
            right_top: 10.0,
            right_bottom: 10.0,
            left_bottom: 30.0,
            ..Corners::SHARP
        };
        let n = c.normalized(20.0, 100.0);
        assert_eq!(
            n,
            Corners {
                left_top: 15.0,
                right_top: 5.0,
                right_bottom: 5.0,
                left_bottom: 15.0,
                ..Corners::SHARP
            }
        );
    }

    #[test]
    fn negative_corner_radii_floor_to_zero() {
        let c = Corners {
            left_top: -5.0,
            right_top: 2.0,
            right_bottom: 0.0,
            left_bottom: -1.0,
            ..Corners::SHARP
        };
        let n = c.normalized(100.0, 100.0);
        assert_eq!(
            n,
            Corners {
                left_top: 0.0,
                right_top: 2.0,
                right_bottom: 0.0,
                left_bottom: 0.0,
                ..Corners::SHARP
            }
        );
    }

    #[test]
    fn image_instance_layout_matches_schema() {
        assert_eq!(
            ImageInstance::LAYOUT.validate_against(&image_schema()),
            Ok(())
        );
    }

    #[test]
    fn color_transform_instance_layout_matches_schema() {
        assert_eq!(
            ColorTransformInstance::LAYOUT.validate_against(&color_transform_schema()),
            Ok(())
        );
    }

    #[test]
    fn layer_filter_instance_layout_matches_schema() {
        assert_eq!(
            LayerFilterInstance::LAYOUT.validate_against(&viso_shader::layer_filter_schema()),
            Ok(())
        );
        assert_eq!(core::mem::size_of::<LayerFilterInstance>(), 120);
    }

    #[test]
    fn projected_instance_layout_matches_schema() {
        assert_eq!(
            ProjectedInstance::LAYOUT.validate_against(&projected_schema()),
            Ok(())
        );
    }

    #[test]
    fn advanced_blend_instance_layout_matches_schema() {
        assert_eq!(
            AdvancedBlendInstance::LAYOUT.validate_against(&advanced_blend_schema()),
            Ok(())
        );
    }

    /// The two uv sub-rects sit at distinct offsets and the mode/opacity tail packs
    /// tight behind them, the two inks and the glass's look after: six
    /// `[f32; 2]` then `u32` then `f32` then eight `[f32; 4]`, no padding.
    #[test]
    fn advanced_blend_instance_is_tightly_packed() {
        assert_eq!(AdvancedBlendInstance::LAYOUT.stride, 184);
        let offsets: Vec<_> = AdvancedBlendInstance::LAYOUT
            .fields
            .iter()
            .map(|f| (f.name, f.offset))
            .collect();
        assert_eq!(
            offsets,
            vec![
                ("rect_pos", 0),
                ("rect_size", 8),
                ("uv_pos", 16),
                ("uv_size", 24),
                ("dst_uv_pos", 32),
                ("dst_uv_size", 40),
                ("mode", 48),
                ("opacity", 52),
                ("light", 56),
                ("dark", 72),
                ("red", 88),
                ("green", 104),
                ("blue", 120),
                ("adapt", 136),
                ("glass", 152),
                ("tone", 168),
            ]
        );
    }

    #[test]
    fn glyphrun_instance_layout_matches_schema() {
        assert_eq!(
            GlyphInstance::LAYOUT.validate_against(&glyphrun_schema()),
            Ok(())
        );
    }

    #[test]
    fn glyphrun_lowers_to_instance_with_run_color() {
        let run = GlyphRunDraw {
            glyphs: vec![].into(),
            origin: crate::Point::ZERO,
            atlas: TextureId::new(0),
            color: Rgba {
                r: 0.1,
                g: 0.2,
                b: 0.3,
                a: 0.9,
            },
            lane: GlyphLane::CoverageA8,
        };
        let glyph = GlyphInstanceData {
            rect: Rect {
                x: 5.0,
                y: 6.0,
                w: 7.0,
                h: 8.0,
            },
            uv: Rect {
                x: 0.1,
                y: 0.2,
                w: 0.3,
                h: 0.4,
            },
            turn: 0.0,
            grow: 0.0,
        };
        let inst = run.instance(&glyph);
        assert_eq!(inst.rect_pos, [5.0, 6.0]);
        assert_eq!(inst.rect_size, [7.0, 8.0]);
        assert_eq!(inst.uv_pos, [0.1, 0.2]);
        assert_eq!(inst.uv_size, [0.3, 0.4]);
        // The run's color, not per-glyph.
        assert_eq!(inst.color, [0.1, 0.2, 0.3, 0.9]);
    }

    #[test]
    fn image_lowers_to_instance() {
        let img = ImageDraw {
            rect: Rect {
                x: 10.0,
                y: 20.0,
                w: 30.0,
                h: 40.0,
            },
            uv: Rect {
                x: 0.25,
                y: 0.5,
                w: 0.25,
                h: 0.5,
            },
            tint: Rgba {
                r: 1.0,
                g: 0.5,
                b: 0.25,
                a: 0.8,
            },
            texture: TextureId::new(0),
            sampler: SamplerDesc::LINEAR_CLAMP,
            mask: None,
            turn: 0.0,
            recolor: false,
        };
        let inst = img.to_instance();
        assert_eq!(inst.rect_pos, [10.0, 20.0]);
        assert_eq!(inst.rect_size, [30.0, 40.0]);
        assert_eq!(inst.uv_pos, [0.25, 0.5]);
        assert_eq!(inst.uv_size, [0.25, 0.5]);
        assert_eq!(inst.color, [1.0, 0.5, 0.25, 0.8]);
    }

    #[test]
    fn a_turned_image_bounds_its_turned_rect() {
        let rect = Rect::new(40.0, 50.0, 40.0, 20.0);
        let upright = ImageDraw::new(rect, TextureId::new(0));
        assert_eq!(upright.to_instance().turn, [1.0, 0.0]);
        assert_eq!(upright.bounds(), rect);
        assert_eq!(upright.to_instance().bounds(), rect);
        let quarter = ImageDraw {
            turn: core::f32::consts::FRAC_PI_2,
            ..upright
        };
        let [cos, sin] = quarter.to_instance().turn;
        assert!(cos.abs() < 1e-6 && sin == 1.0);
        let b = quarter.bounds();
        let near = |a: f32, b: f32| (a - b).abs() < 1e-4;
        assert!(
            near(b.x, 50.0) && near(b.y, 40.0) && near(b.w, 20.0) && near(b.h, 40.0),
            "{b:?}"
        );
        assert_eq!(quarter.to_instance().bounds(), b);
    }

    #[test]
    fn rect_intersect_overlap_and_disjoint() {
        let a = Rect {
            x: 0.0,
            y: 0.0,
            w: 100.0,
            h: 100.0,
        };
        let b = Rect {
            x: 50.0,
            y: 40.0,
            w: 100.0,
            h: 100.0,
        };
        // Overlap: the common region.
        assert_eq!(
            a.intersect(b),
            Rect {
                x: 50.0,
                y: 40.0,
                w: 50.0,
                h: 60.0,
            }
        );
        // Disjoint: empty (w/h clamped to 0), never negative.
        let far = Rect {
            x: 200.0,
            y: 200.0,
            w: 10.0,
            h: 10.0,
        };
        let r = a.intersect(far);
        assert_eq!(r.w, 0.0);
        assert_eq!(r.h, 0.0);
    }

    #[test]
    fn quad_lowers_to_instance() {
        let q = Quad {
            rect: Rect {
                x: 10.0,
                y: 20.0,
                w: 30.0,
                h: 40.0,
            },
            color: Rgba {
                r: 1.0,
                g: 0.5,
                b: 0.25,
                a: 1.0,
            },
            radius: 4.0,
            border: Border {
                width: 2.0,
                color: Rgba {
                    r: 0.0,
                    g: 0.0,
                    b: 0.0,
                    a: 1.0,
                },
            },
        };
        let inst = q.to_instance();
        assert_eq!(inst.rect_pos, [10.0, 20.0]);
        assert_eq!(inst.rect_size, [30.0, 40.0]);
        assert_eq!(inst.color, [1.0, 0.5, 0.25, 1.0]);
        assert_eq!(inst.radius, 4.0);
        assert_eq!(inst.border_width, 2.0);
        assert_eq!(inst.border_color, [0.0, 0.0, 0.0, 1.0]);
    }

    const TEX: TextureId = TextureId::new(9);

    fn approx(a: f32, b: f32) {
        assert!((a - b).abs() < 1e-5, "expected {b}, got {a}");
    }

    fn approx_rect(r: Rect, x: f32, y: f32, w: f32, h: f32) {
        approx(r.x, x);
        approx(r.y, y);
        approx(r.w, w);
        approx(r.h, h);
    }

    #[test]
    fn image_rect_fill_maps_whole_texture_to_dest() {
        // Fill + no src: the drawn rect is dest verbatim, uv is the full 0..1
        // (no atlas inset for a whole-texture source), opacity lands in tint.a.
        let ir = ImageRect {
            src: None,
            dest: Rect {
                x: 10.0,
                y: 20.0,
                w: 100.0,
                h: 50.0,
            },
            fit: Fit::Fill,
            align: Align2::CENTER,
            opacity: 0.5,
            texture: TEX,
            tex_size: [64, 32],
            sampler: SamplerDesc::LINEAR_CLAMP,
        };
        let d = ir.to_image_draw();
        approx_rect(d.rect, 10.0, 20.0, 100.0, 50.0);
        approx_rect(d.uv, 0.0, 0.0, 1.0, 1.0);
        approx(d.tint.a, 0.5);
    }

    #[test]
    fn image_rect_contain_letterboxes_and_aligns() {
        // 100x100 source into a 200x100 dest: contain scale = 1.0 (limited by
        // height), so a 100x100 rect is centered horizontally → x offset 50.
        let ir = ImageRect {
            src: None,
            dest: Rect {
                x: 0.0,
                y: 0.0,
                w: 200.0,
                h: 100.0,
            },
            fit: Fit::Contain,
            align: Align2::CENTER,
            opacity: 1.0,
            texture: TEX,
            tex_size: [100, 100],
            sampler: SamplerDesc::LINEAR_CLAMP,
        };
        let d = ir.to_image_draw();
        approx_rect(d.rect, 50.0, 0.0, 100.0, 100.0);
        // Full source sampled.
        approx_rect(d.uv, 0.0, 0.0, 1.0, 1.0);

        // Start alignment pins the drawn rect to the left edge.
        let ir_start = ImageRect {
            align: Align2 {
                x: Align::Start,
                y: Align::Start,
            },
            ..ir
        };
        approx_rect(ir_start.to_image_draw().rect, 0.0, 0.0, 100.0, 100.0);
    }

    #[test]
    fn image_rect_cover_crops_source_and_fills_dest() {
        // 100x100 source into 200x100 dest: cover scale = 2.0 (width), sampled
        // source height = dest.h/scale = 50, centered vertically → sy = 25.
        // The drawn rect fills the whole dest.
        let ir = ImageRect {
            src: None,
            dest: Rect {
                x: 0.0,
                y: 0.0,
                w: 200.0,
                h: 100.0,
            },
            fit: Fit::Cover,
            align: Align2::CENTER,
            opacity: 1.0,
            texture: TEX,
            tex_size: [100, 100],
            sampler: SamplerDesc::LINEAR_CLAMP,
        };
        let d = ir.to_image_draw();
        approx_rect(d.rect, 0.0, 0.0, 200.0, 100.0);
        // Sampled source: full width (u 0..1), cropped height 50/100 centered.
        approx_rect(d.uv, 0.0, 0.25, 1.0, 0.5);
    }

    #[test]
    fn image_rect_none_samples_pixel_for_pixel() {
        // Fit::None into a dest smaller than the source: 1:1 sampling, the
        // source is cropped to the dest extent (in texels), centered.
        let ir = ImageRect {
            src: None,
            dest: Rect {
                x: 0.0,
                y: 0.0,
                w: 40.0,
                h: 40.0,
            },
            fit: Fit::None,
            align: Align2::CENTER,
            opacity: 1.0,
            texture: TEX,
            tex_size: [100, 100],
            sampler: SamplerDesc::LINEAR_CLAMP,
        };
        let d = ir.to_image_draw();
        approx_rect(d.rect, 0.0, 0.0, 40.0, 40.0);
        // Source cropped to 40x40 of a 100-tex, centered → offset 30 → uv 0.3.
        approx_rect(d.uv, 0.3, 0.3, 0.4, 0.4);
    }

    #[test]
    fn atlas_subregion_insets_half_a_texel_per_side() {
        // A real src sub-region gets the half-texel bleed guard; a 100-wide tex
        // → 0.5/100 = 0.005 inset per side.
        let ir = ImageRect {
            src: Some(Rect {
                x: 0.0,
                y: 0.0,
                w: 50.0,
                h: 50.0,
            }),
            dest: Rect {
                x: 0.0,
                y: 0.0,
                w: 50.0,
                h: 50.0,
            },
            fit: Fit::Fill,
            align: Align2::CENTER,
            opacity: 1.0,
            texture: TEX,
            tex_size: [100, 100],
            sampler: SamplerDesc::LINEAR_CLAMP,
        };
        let d = ir.to_image_draw();
        // uv0 = 0 + 0.005, uv_size = 0.5 - 2*0.005 = 0.49.
        approx_rect(d.uv, 0.005, 0.005, 0.49, 0.49);
    }

    #[test]
    fn nine_slice_expands_to_nine_tiling_patches() {
        // 90x90 texture, uniform 30px inset, into a 300x300 dest. The 9 patches
        // must tile dest exactly with no gaps/overlaps: corners 30x30, edges
        // stretch one axis, center fills the 240x240 middle.
        let ns = NineSlice::new(
            TEX,
            [90, 90],
            Rect {
                x: 0.0,
                y: 0.0,
                w: 300.0,
                h: 300.0,
            },
            30.0,
        );
        let draws = ns.to_image_draws();
        assert_eq!(draws.len(), 9);
        // Top-left corner keeps source inset size.
        approx_rect(draws[0].rect, 0.0, 0.0, 30.0, 30.0);
        // Center patch (index 4) fills the interior.
        approx_rect(draws[4].rect, 30.0, 30.0, 240.0, 240.0);
        // Bottom-right corner (index 8) sits at the far edge.
        approx_rect(draws[8].rect, 270.0, 270.0, 30.0, 30.0);
        // The union of all patch rects covers dest with no overhang.
        let (mut maxx, mut maxy) = (0.0f32, 0.0f32);
        for d in &draws {
            maxx = maxx.max(d.rect.x + d.rect.w);
            maxy = maxy.max(d.rect.y + d.rect.h);
        }
        approx(maxx, 300.0);
        approx(maxy, 300.0);
    }

    #[test]
    fn tiled_whole_texture_uses_single_wrapping_instance() {
        // Whole-texture tile → one draw whose uv exceeds 0..1 (dest/tile) so the
        // Repeat sampler replicates it.
        let t = TiledImage::new(
            TEX,
            [50, 50],
            Rect {
                x: 0.0,
                y: 0.0,
                w: 200.0,
                h: 150.0,
            },
        );
        let draws = t.to_image_draws();
        assert_eq!(draws.len(), 1);
        approx_rect(draws[0].uv, 0.0, 0.0, 4.0, 3.0);
        assert_eq!(draws[0].sampler.address, AddressMode::Repeat);
    }

    #[test]
    fn tiled_atlas_subcell_expands_and_crops_trailing_tiles() {
        // A sub-cell tile (not the whole texture) can't wrap-sample, so it is
        // CPU-expanded. A 40px tile across a 100px dest → 3 columns (40,40,20);
        // the trailing column is cropped in both rect and uv.
        let t = TiledImage {
            texture: TEX,
            tex_size: [100, 100],
            tile: Rect {
                x: 0.0,
                y: 0.0,
                w: 40.0,
                h: 100.0,
            },
            dest: Rect {
                x: 0.0,
                y: 0.0,
                w: 100.0,
                h: 100.0,
            },
            sampler: SamplerDesc {
                filter: FilterMode::Nearest,
                address: AddressMode::Repeat,
            },
        };
        let draws = t.to_image_draws();
        assert_eq!(draws.len(), 3);
        // Trailing tile: 20px wide, uv width cropped to half the tile (0.4→0.2).
        approx_rect(draws[2].rect, 80.0, 0.0, 20.0, 100.0);
        approx(draws[2].uv.w, 0.2);
    }

    #[test]
    fn resource_policy_resolves_routes_and_rejects_external() {
        assert_eq!(
            ResourcePolicy::AtlasCandidate { mipmap: true }.resolve(),
            Ok(ResourceRoute::Atlas { mipmap: true })
        );
        assert_eq!(
            ResourcePolicy::Standalone { mipmap: false }.resolve(),
            Ok(ResourceRoute::Standalone { mipmap: false })
        );
        assert_eq!(
            ResourcePolicy::External.resolve(),
            Err(ResourceRouteError::ExternalUnsupported)
        );
        assert_eq!(
            ResourcePolicy::default(),
            ResourcePolicy::AtlasCandidate { mipmap: false }
        );
    }

    // ---- stroke geometry -------------------------------------------------

    /// A short open horizontal polyline (two points) with the given stroke.
    fn open_line(stroke: Stroke) -> Path {
        Path {
            cmds: vec![
                PathCmd::MoveTo(Point::new(10.0, 10.0)),
                PathCmd::LineTo(Point::new(40.0, 10.0)),
            ],
            fill: None,
            stroke: Some(stroke),
            shadow: None,
            paint: Default::default(),
        }
    }

    /// Bounding box of a path's stroke vertices (core + fringe).
    fn stroke_bounds(p: &Path) -> Rect {
        let geo = p.tessellate_geometry();
        geo.bounds
    }

    #[test]
    fn butt_cap_leaves_ends_flush_square_extends_them() {
        let butt = open_line(Stroke::new(4.0, Rgba::new(0.0, 0.0, 0.0, 1.0)));
        let square = open_line(Stroke {
            cap: LineCap::Square,
            ..Stroke::new(4.0, Rgba::new(0.0, 0.0, 0.0, 1.0))
        });
        let bb = stroke_bounds(&butt);
        let sb = stroke_bounds(&square);
        // Square caps extend the run by hw (=2) at each end; butt does not
        // (modulo the AA fringe, which is symmetric and tiny).
        assert!(sb.x < bb.x - 1.5, "square cap should reach left of butt");
        assert!(
            sb.x + sb.w > bb.x + bb.w + 1.5,
            "square cap should reach right of butt"
        );
    }

    #[test]
    fn round_cap_bulges_past_butt_ends() {
        let butt = open_line(Stroke::new(4.0, Rgba::new(0.0, 0.0, 0.0, 1.0)));
        let round = open_line(Stroke {
            cap: LineCap::Round,
            ..Stroke::new(4.0, Rgba::new(0.0, 0.0, 0.0, 1.0))
        });
        let bb = stroke_bounds(&butt);
        let rb = stroke_bounds(&round);
        assert!(rb.x < bb.x - 1.0, "round cap should bulge left");
        assert!(
            rb.x + rb.w > bb.x + bb.w + 1.0,
            "round cap should bulge right"
        );
    }

    /// An L-shaped open polyline (one interior corner) with the given join.
    fn corner_path(stroke: Stroke) -> Path {
        Path {
            cmds: vec![
                PathCmd::MoveTo(Point::new(10.0, 10.0)),
                PathCmd::LineTo(Point::new(40.0, 10.0)),
                PathCmd::LineTo(Point::new(40.0, 40.0)),
            ],
            fill: None,
            stroke: Some(stroke),
            shadow: None,
            paint: Default::default(),
        }
    }

    #[test]
    fn round_join_emits_more_vertices_than_bevel() {
        let base = Stroke::new(8.0, Rgba::new(0.0, 0.0, 0.0, 1.0));
        let bevel = corner_path(Stroke {
            join: LineJoin::Bevel,
            ..base
        });
        let round = corner_path(Stroke {
            join: LineJoin::Round,
            ..base
        });
        let bv = bevel.tessellate_geometry().verts.len();
        let rv = round.tessellate_geometry().verts.len();
        assert!(rv > bv, "round join fan ({rv}) must exceed bevel ({bv})");
    }

    /// A closed 40×40 square at (20, 20), filled and/or stroked.
    fn square(fill: bool, stroke: Option<Stroke>) -> Path {
        Path {
            cmds: vec![
                PathCmd::MoveTo(Point::new(20.0, 20.0)),
                PathCmd::LineTo(Point::new(60.0, 20.0)),
                PathCmd::LineTo(Point::new(60.0, 60.0)),
                PathCmd::LineTo(Point::new(20.0, 60.0)),
                PathCmd::Close,
            ],
            fill: fill.then_some(Rgba::new(0.0, 0.0, 0.0, 1.0)),
            stroke,
            shadow: None,
            paint: Default::default(),
        }
    }

    /// The triangles of `geo` from vertex `from` on, as corner triples where
    /// they draw at scale 1 (a fill's fringe moved by its pixels).
    fn triangles(geo: &PathGeometry, from: u32) -> Vec<[GeoVertex; 3]> {
        let idx: Vec<u32> = geo.indices.iter_u32().collect();
        let drawn = |v: GeoVertex| GeoVertex {
            pos: [v.pos[0] + v.dir[0], v.pos[1] + v.dir[1]],
            ..v
        };
        idx.chunks(3)
            .filter(|t| t[0] >= from)
            .map(|t| [0, 1, 2].map(|k| drawn(geo.verts[t[k] as usize])))
            .collect()
    }

    fn tri_area(t: &[GeoVertex; 3]) -> f32 {
        let [a, b, c] = t.map(|v| v.pos);
        ((b[0] - a[0]) * (c[1] - a[1]) - (b[1] - a[1]) * (c[0] - a[0])).abs() * 0.5
    }

    /// The interpolated, clamped weight at `p`, from the first triangle that
    /// holds it.
    fn coverage_at(tris: &[[GeoVertex; 3]], p: [f32; 2]) -> Option<f32> {
        tris.iter().find_map(|t| {
            let [a, b, c] = t.map(|v| v.pos);
            let e = |a: [f32; 2], b: [f32; 2]| {
                (b[0] - a[0]) * (p[1] - a[1]) - (b[1] - a[1]) * (p[0] - a[0])
            };
            let area = (b[0] - a[0]) * (c[1] - a[1]) - (b[1] - a[1]) * (c[0] - a[0]);
            if area.abs() < 1e-9 {
                return None;
            }
            let w = [e(b, c) / area, e(c, a) / area, e(a, b) / area];
            w.iter()
                .all(|&w| w >= -1e-5)
                .then(|| (w[0] * t[0].edge + w[1] * t[1].edge + w[2] * t[2].edge).clamp(0.0, 1.0))
        })
    }

    #[test]
    fn a_subpath_of_no_length_strokes_its_caps_alone() {
        // Width 8 about (40, 40): a round cap draws a dot of radius 4, a
        // square one a square of side 8 along the axes, a butt one nothing;
        // a moveto alone draws nothing whatever its cap.
        let at = Point::new(40.0, 40.0);
        let drawn = |cmds: Vec<PathCmd>, cap: LineCap| {
            let path = Path {
                cmds,
                fill: Some(Rgba::new(0.0, 0.0, 0.0, 1.0)),
                stroke: Some(Stroke {
                    cap,
                    ..Stroke::new(8.0, Rgba::new(0.0, 0.0, 0.0, 1.0))
                }),
                shadow: None,
                paint: Default::default(),
            };
            triangles(&path.tessellate_geometry(), 0)
        };
        let line = || vec![PathCmd::MoveTo(at), PathCmd::LineTo(at)];
        let closed = || vec![PathCmd::MoveTo(at), PathCmd::Close];
        for cmds in [line(), closed()] {
            let round = drawn(cmds.clone(), LineCap::Round);
            assert_eq!(coverage_at(&round, [40.0, 40.0]), Some(1.0));
            assert_eq!(coverage_at(&round, [43.0, 40.0]), Some(1.0));
            assert_eq!(coverage_at(&round, [40.0, 43.0]), Some(1.0));
            assert_eq!(coverage_at(&round, [43.5, 43.5]), None);
            let square = drawn(cmds.clone(), LineCap::Square);
            assert_eq!(coverage_at(&square, [43.5, 43.5]), Some(1.0));
            assert_eq!(coverage_at(&square, [36.5, 36.5]), Some(1.0));
            assert!(drawn(cmds, LineCap::Butt).is_empty());
        }
        assert!(drawn(vec![PathCmd::MoveTo(at)], LineCap::Round).is_empty());
    }

    #[test]
    fn a_mitered_stroke_covers_its_ring_once() {
        // Width 8 at bucket 0 (a one-point fringe): the strip reaches 4.5 out
        // either side, so it is the ring between a 49- and a 31-point square,
        // every point of it under exactly one triangle.
        let stroke = Stroke {
            join: LineJoin::Miter,
            ..Stroke::new(8.0, Rgba::new(0.0, 0.0, 0.0, 1.0))
        };
        let geo = square(false, Some(stroke)).tessellate_geometry();
        let sum: f32 = triangles(&geo, 0).iter().map(tri_area).sum();
        let ring = 49.0f32 * 49.0 - 31.0 * 31.0;
        assert!(
            (sum - ring).abs() < 1e-2,
            "triangles cover {sum}, the ring is {ring}"
        );
    }

    #[test]
    fn a_strokes_coverage_ramps_across_its_edge_up_to_the_miters_tip() {
        // Coverage is the distance inside the strip's outline over the fringe,
        // `0.5` on the stroke's edge: along a side and all the way into the
        // mitered corner, where the outline is the nearer of the two edges.
        let stroke = Stroke {
            join: LineJoin::Miter,
            ..Stroke::new(8.0, Rgba::new(0.0, 0.0, 0.0, 1.0))
        };
        let geo = square(false, Some(stroke)).tessellate_geometry();
        let tris = triangles(&geo, 0);
        // The stroke covers [16, 24] about x = 20 and y = 20; its ramp spans
        // [15.5, 16.5] outside and [23.5, 24.5] inside.
        let want = |p: [f32; 2]| {
            let outer = (p[0] - 15.5).min(p[1] - 15.5);
            let inner = (24.5 - p[0]).max(24.5 - p[1]);
            outer.min(inner).clamp(0.0, 1.0)
        };
        let mut checked = 0;
        for i in 0..=40 {
            for j in 0..=40 {
                let p = [15.5 + i as f32 * 0.225, 15.5 + j as f32 * 0.225];
                if let Some(got) = coverage_at(&tris, p) {
                    assert!(
                        (got - want(p)).abs() < 1e-3,
                        "at {p:?}: {got} vs {}",
                        want(p)
                    );
                    checked += 1;
                }
            }
        }
        assert!(checked > 1000, "only {checked} samples fell on the stroke");
        // Half coverage exactly on the stroke's outer edge, at the corner too.
        assert!((coverage_at(&tris, [16.0, 16.0]).unwrap() - 0.5).abs() < 1e-3);
        assert!((coverage_at(&tris, [40.0, 16.0]).unwrap() - 0.5).abs() < 1e-3);
    }

    #[test]
    fn a_fills_fringe_straddles_its_outline_once() {
        // The fill's fully covered core is the square moved in by half the
        // fringe (39²) and its ramp reaches half a fringe out, its outer side
        // bevelled at the corners: 41² less an eighth of a fringe square at
        // each, no triangle over another.
        let geo = square(true, None).tessellate_geometry();
        let sum: f32 = triangles(&geo, 0).iter().map(tri_area).sum();
        assert!((sum - (41.0 * 41.0 - 0.5)).abs() < 1e-2, "{sum}");
        let tris = triangles(&geo, 0);
        assert!((coverage_at(&tris, [20.0, 40.0]).unwrap() - 0.5).abs() < 1e-3);
        // At the corner the bevel ramps a third of the way up: nearer the
        // quarter a pixel there holds than a miter's half.
        assert!((coverage_at(&tris, [20.0, 20.0]).unwrap() - 1.0 / 3.0).abs() < 1e-3);
        assert_eq!(coverage_at(&tris, [21.0, 40.0]), Some(1.0));
    }

    /// How many of the triangles hold `p` strictly inside.
    fn holding(tris: &[[GeoVertex; 3]], p: [f32; 2]) -> usize {
        tris.iter()
            .filter(|t| {
                let [a, b, c] = t.map(|v| v.pos);
                let e = |a: [f32; 2], b: [f32; 2]| {
                    (b[0] - a[0]) * (p[1] - a[1]) - (b[1] - a[1]) * (p[0] - a[0])
                };
                let (x, y, z) = (e(a, b), e(b, c), e(c, a));
                (x > 0.0 && y > 0.0 && z > 0.0) || (x < 0.0 && y < 0.0 && z < 0.0)
            })
            .count()
    }

    #[test]
    fn a_concave_fill_with_a_hole_is_cut_into_pieces_and_ramps_on_every_loop() {
        // A U, its arms 10 wide, with a square hole in its base.
        let mut cmds = Vec::new();
        for (k, &(x, y)) in [
            (0.0, 0.0),
            (10.0, 0.0),
            (10.0, 30.0),
            (30.0, 30.0),
            (30.0, 0.0),
            (40.0, 0.0),
            (40.0, 50.0),
            (0.0, 50.0),
        ]
        .iter()
        .enumerate()
        {
            let p = Point::new(x, y);
            cmds.push(if k == 0 {
                PathCmd::MoveTo(p)
            } else {
                PathCmd::LineTo(p)
            });
        }
        cmds.push(PathCmd::Close);
        for (k, &(x, y)) in [(15.0, 35.0), (15.0, 45.0), (25.0, 45.0), (25.0, 35.0)]
            .iter()
            .enumerate()
        {
            let p = Point::new(x, y);
            cmds.push(if k == 0 {
                PathCmd::MoveTo(p)
            } else {
                PathCmd::LineTo(p)
            });
        }
        cmds.push(PathCmd::Close);
        let path = Path {
            cmds,
            fill: Some(Rgba::new(0.0, 0.0, 0.0, 1.0)),
            stroke: None,
            shadow: None,
            paint: Default::default(),
        };
        let geo = path.tessellate_geometry();
        let tris = triangles(&geo, 0);
        // Inside the arms and the base: covered, once.
        for p in [[5.0, 15.0], [35.0, 15.0], [20.0, 32.5], [5.0, 45.0]] {
            assert_eq!(holding(&tris, p), 1, "{p:?}");
            let c = coverage_at(&tris, p).unwrap();
            assert!((c - 1.0).abs() < 1e-5, "{p:?}: {c}");
        }
        // Between the arms and in the hole: nothing.
        for p in [[20.0, 15.0], [20.0, 40.0]] {
            assert_eq!(holding(&tris, p), 0, "{p:?}");
        }
        // Half covered on the outline, the notch's and the hole's alike.
        for p in [[10.0, 15.0], [20.0, 30.0], [15.0, 40.0], [40.0, 25.0]] {
            let c = coverage_at(&tris, p).unwrap();
            assert!((c - 0.5).abs() < 1e-3, "{p:?}: {c}");
        }
        // The core and the ramp together: the outline's area plus half a pixel
        // along every edge, out and in alike.
        let area = 40.0 * 50.0 - 20.0 * 30.0 - 10.0 * 10.0;
        let sum: f32 = tris.iter().map(tri_area).sum();
        let perimeter = 2.0 * (40.0 + 50.0) + 2.0 * 30.0 + 4.0 * 10.0;
        assert!((sum - (area + 0.5 * perimeter)).abs() < 2.0, "{sum}");
    }

    #[test]
    fn a_self_crossing_fill_covers_its_doubly_wound_middle_once() {
        // A pentagram: its middle wound twice, filled once under non-zero.
        let star = [
            (50.0, 0.0),
            (80.0, 95.0),
            (0.0, 35.0),
            (100.0, 35.0),
            (20.0, 95.0),
        ];
        let mut cmds: Vec<PathCmd> = star
            .iter()
            .enumerate()
            .map(|(k, &(x, y))| {
                let p = Point::new(x, y);
                if k == 0 {
                    PathCmd::MoveTo(p)
                } else {
                    PathCmd::LineTo(p)
                }
            })
            .collect();
        cmds.push(PathCmd::Close);
        let path = Path {
            cmds,
            fill: Some(Rgba::new(0.0, 0.0, 0.0, 1.0)),
            stroke: None,
            shadow: None,
            paint: Default::default(),
        };
        let tris = triangles(&path.tessellate_geometry(), 0);
        for p in [[50.0, 50.0], [50.0, 20.0], [15.0, 40.0], [70.0, 70.0]] {
            assert_eq!(holding(&tris, p), 1, "{p:?}");
        }
    }

    #[test]
    fn a_star_shaped_fill_fans_from_its_middle_and_others_do_not() {
        let ring = |pts: &[(f32, f32)]| -> Vec<Point> {
            pts.iter().map(|&(x, y)| Point::new(x, y)).collect()
        };
        // A ten-point star, its inner corners deep: a fan from its middle.
        let star: Vec<(f32, f32)> = (0..10)
            .map(|k| {
                let a = k as f32 * std::f32::consts::PI / 5.0 + 0.3;
                let r = if k % 2 == 0 { 18.0 } else { 5.0 };
                (40.0 + r * a.cos(), 30.0 + r * a.sin())
            })
            .collect();
        let mut points = ring(&star);
        let mut tris = Vec::new();
        assert!(star_fan(&mut points, &mut tris));
        assert_eq!((points.len(), tris.len()), (11, 10));
        let cmds = |pts: &[(f32, f32)]| {
            let mut cmds: Vec<PathCmd> = pts
                .iter()
                .enumerate()
                .map(|(k, &(x, y))| {
                    let p = Point::new(x, y);
                    if k == 0 {
                        PathCmd::MoveTo(p)
                    } else {
                        PathCmd::LineTo(p)
                    }
                })
                .collect();
            cmds.push(PathCmd::Close);
            cmds
        };
        let path = Path {
            cmds: cmds(&star),
            fill: Some(Rgba::new(0.0, 0.0, 0.0, 1.0)),
            stroke: None,
            shadow: None,
            paint: Default::default(),
        };
        let drawn = triangles(&path.tessellate_geometry(), 0);
        for (k, &(x, y)) in star.iter().enumerate() {
            // Inside near each corner (off the fan's spoke to it), and
            // outside past each inner one.
            let inside = [40.0 + (x - 40.0) * 0.8 + 0.05, 30.0 + (y - 30.0) * 0.8];
            assert_eq!(holding(&drawn, inside), 1, "{k} {inside:?}");
            if k % 2 == 1 {
                let outside = [40.0 + (x - 40.0) * 1.6, 30.0 + (y - 30.0) * 1.6];
                assert_eq!(holding(&drawn, outside), 0, "{k} {outside:?}");
            }
        }
        // Round its middle twice (a pentagram), or not seen whole from its
        // mean (a C), the sweep cuts it instead.
        let pentagram = [
            (50.0, 0.0),
            (80.0, 95.0),
            (0.0, 35.0),
            (100.0, 35.0),
            (20.0, 95.0),
        ];
        let c = [
            (0.0, 0.0),
            (30.0, 0.0),
            (30.0, 5.0),
            (5.0, 5.0),
            (5.0, 25.0),
            (30.0, 25.0),
            (30.0, 30.0),
            (0.0, 30.0),
        ];
        for outline in [&pentagram[..], &c[..]] {
            let mut points = ring(outline);
            assert!(!star_fan(&mut points, &mut tris), "{outline:?}");
            assert_eq!(points.len(), outline.len());
        }
    }

    #[test]
    fn a_fills_ramp_is_a_pixel_wide_at_any_scale() {
        // Drawn at scale `k`, every fringe vertex sits `1 / k` points nearer
        // the outline, whatever bucket built the geometry.
        let geo = square(true, None).tessellate_geometry_at(2);
        for v in &geo.verts {
            let len = v.dir[0].hypot(v.dir[1]);
            assert!(
                len == 0.0 || (len - 0.5).abs() < 1e-3 || (len - 0.5 * 2f32.sqrt()).abs() < 1e-3,
                "{len}"
            );
        }
    }

    #[test]
    fn a_stroke_without_its_fringe_is_its_bare_shape() {
        let stroke = Stroke::new(8.0, Rgba::new(0.0, 0.0, 0.0, 1.0));
        let geo = square(true, Some(stroke)).stroke_shape_at(0);
        assert!(geo.verts.iter().all(|v| v.edge == 1.0));
        assert_eq!(geo.fill_vert_end, 0);
        let sum: f32 = triangles(&geo, 0).iter().map(tri_area).sum();
        assert!((sum - (48.0f32 * 48.0 - 32.0 * 32.0)).abs() < 1e-2, "{sum}");
    }

    #[test]
    fn inner_alignment_strokes_inside_either_winding() {
        let stroke = Stroke {
            align: StrokeAlign::Inner,
            ..Stroke::new(8.0, Rgba::new(0.0, 0.0, 0.0, 1.0))
        };
        let clockwise = square(false, Some(stroke));
        let mut counter = clockwise.clone();
        counter.cmds[1..4].reverse();
        for path in [clockwise, counter] {
            let b = path.stroke_shape_at(0).bounds;
            assert!(
                (b.x - 20.0).abs() < 1e-3 && (b.w - 40.0).abs() < 1e-3,
                "{b:?}"
            );
        }
    }

    #[test]
    fn tight_miter_limit_degrades_to_bevel() {
        // A 90° corner has a miter ratio of √2 ≈ 1.414. A limit below that must
        // fall back to bevel (fewer vertices than the miter apex path).
        let wide = corner_path(Stroke {
            join: LineJoin::Miter,
            miter_limit: 4.0,
            ..Stroke::new(8.0, Rgba::new(0.0, 0.0, 0.0, 1.0))
        });
        let tight = corner_path(Stroke {
            join: LineJoin::Miter,
            miter_limit: 1.0,
            ..Stroke::new(8.0, Rgba::new(0.0, 0.0, 0.0, 1.0))
        });
        let wv = wide.tessellate_geometry().verts.len();
        let tv = tight.tessellate_geometry().verts.len();
        assert!(
            tv < wv,
            "tight miter ({tv}) should drop the apex vertex ({wv})"
        );
    }

    #[test]
    fn a_ramps_mean_weighs_each_color_by_the_span_it_covers() {
        let stop = |offset: f32, r: f32| GradientStop {
            offset,
            color: Rgba::new(r, 0.0, 0.0, 1.0),
        };
        let ramp = |stops| GradientPaint::linear(Point::new(0.0, 0.0), Point::new(1.0, 0.0), stops);
        let even = ramp(vec![stop(0.0, 0.0), stop(1.0, 1.0)]).mean(0.5);
        assert!((even.r - 0.5).abs() < 1e-6 && (even.a - 0.5).abs() < 1e-6);
        // Red holds from 0.5 on: three quarters of the ramp's area.
        let held = ramp(vec![stop(0.0, 0.0), stop(0.5, 1.0)]).mean(1.0);
        assert!((held.r - 0.75).abs() < 1e-6, "{held:?}");
        assert_eq!(ramp(Vec::new()).mean(1.0).a, 0.0);
    }

    #[test]
    fn hairline_ignores_width_and_uses_half_pixel() {
        // A hairline stroke has half-width 0.5 regardless of `width`; its bbox
        // thickness is ~1px + fringe, far thinner than a width-10 stroke.
        let thick = open_line(Stroke::new(10.0, Rgba::new(0.0, 0.0, 0.0, 1.0)));
        let hair = open_line(Stroke {
            hairline: true,
            width: 10.0,
            ..Stroke::new(10.0, Rgba::new(0.0, 0.0, 0.0, 1.0))
        });
        let tb = stroke_bounds(&thick);
        let hb = stroke_bounds(&hair);
        assert!(tb.h > 9.0, "thick stroke ~10px tall, got {}", tb.h);
        assert!(hb.h < 3.5, "hairline ~1px core + fringe, got {}", hb.h);
    }

    #[test]
    fn a_stroke_under_a_pixel_draws_a_pixel_wide_at_its_coverage() {
        // A 0.2-point line at the identity bucket (a one-point pixel): drawn a
        // pixel wide, its strongest coverage a fifth, so it fades rather than
        // breaking up; a 1.5-point line is drawn as it is.
        let peak = |width: f32| {
            let path = open_line(Stroke::new(width, Rgba::new(0.0, 0.0, 0.0, 1.0)));
            let geo = path.tessellate_geometry();
            let edge = geo.verts[geo.fill_vert_end as usize..]
                .iter()
                .map(|v| v.edge)
                .fold(0.0f32, f32::max);
            (stroke_bounds(&path).h, edge)
        };
        let (h, edge) = peak(0.2);
        assert!((1.5..2.5).contains(&h), "{h}");
        assert!((edge - 0.2).abs() < 1e-5, "{edge}");
        let (h, edge) = peak(1.5);
        assert!(h > 2.0 && edge > 1.0, "{h} {edge}");
        // At the same bucket, a hairline is the full pixel.
        let hair = open_line(Stroke {
            hairline: true,
            ..Stroke::new(0.2, Rgba::new(0.0, 0.0, 0.0, 1.0))
        });
        let geo = hair.tessellate_geometry();
        let edge = geo.verts.iter().map(|v| v.edge).fold(0.0f32, f32::max);
        assert!((edge - 1.0).abs() < 1e-5, "{edge}");
    }

    #[test]
    fn inner_outer_align_shifts_a_closed_ring() {
        // A closed square: inner/outer alignment shift the stroke to one side, so
        // their bounding boxes differ (outer grows, inner shrinks) vs centered.
        let sq = |align: StrokeAlign| Path {
            cmds: vec![
                PathCmd::MoveTo(Point::new(20.0, 20.0)),
                PathCmd::LineTo(Point::new(60.0, 20.0)),
                PathCmd::LineTo(Point::new(60.0, 60.0)),
                PathCmd::LineTo(Point::new(20.0, 60.0)),
                PathCmd::Close,
            ],
            fill: None,
            stroke: Some(Stroke {
                align,
                ..Stroke::new(8.0, Rgba::new(0.0, 0.0, 0.0, 1.0))
            }),
            shadow: None,
            paint: Default::default(),
        };
        let center = stroke_bounds(&sq(StrokeAlign::Center));
        let outer = stroke_bounds(&sq(StrokeAlign::Outer));
        let inner = stroke_bounds(&sq(StrokeAlign::Inner));
        // Inner and outer shift the stroke to opposite sides of the ring, so both
        // differ from the centered bbox and from each other.
        assert!(
            (outer.w - center.w).abs() > 1.0,
            "outer ({}) should differ from center ({})",
            outer.w,
            center.w
        );
        assert!(
            (inner.w - outer.w).abs() > 1.0,
            "inner ({}) should differ from outer ({})",
            inner.w,
            outer.w
        );
    }

    #[test]
    fn dash_splits_a_line_into_multiple_runs() {
        // A 30-long segment with a 5-on/5-off dash yields 3 painted runs.
        let solid = open_line(Stroke::new(2.0, Rgba::new(0.0, 0.0, 0.0, 1.0)));
        let dashed = open_line(Stroke {
            dash: Some(DashPattern::new(&[5.0, 5.0], 0.0)),
            ..Stroke::new(2.0, Rgba::new(0.0, 0.0, 0.0, 1.0))
        });
        let sv = solid.tessellate_geometry().verts.len();
        let dv = dashed.tessellate_geometry().verts.len();
        // Three separate quads emit more vertices than one solid quad.
        assert!(
            dv > sv,
            "dashed ({dv}) should emit more geometry than solid ({sv})"
        );
    }

    #[test]
    fn dash_offset_changes_geometry_fingerprint() {
        let a = open_line(Stroke {
            dash: Some(DashPattern::new(&[5.0, 5.0], 0.0)),
            ..Stroke::new(2.0, Rgba::new(0.0, 0.0, 0.0, 1.0))
        });
        let b = open_line(Stroke {
            dash: Some(DashPattern::new(&[5.0, 5.0], 2.5)),
            ..Stroke::new(2.0, Rgba::new(0.0, 0.0, 0.0, 1.0))
        });
        assert_ne!(a.geometry_fingerprint(), b.geometry_fingerprint());
    }

    #[test]
    fn a_dash_too_fine_or_not_a_length_draws_the_line_whole() {
        let line = [Point::new(0.0, 0.0), Point::new(4.0e6, 0.0)];
        // A millionth of a point on four million points: past any dash a
        // display shows, and below an f32 step of the distance run.
        for lengths in [
            [1.0e-6, 1.0e-6],
            [-1.0, 2.0],
            [f32::NAN, 1.0],
            [f32::INFINITY, 1.0],
        ] {
            let runs = dash_runs(&line, false, &DashPattern::new(&lengths, 0.0), false);
            assert_eq!(runs, [line.to_vec()], "{lengths:?}");
        }
        let endless = [Point::new(0.0, 0.0), Point::new(f32::INFINITY, 0.0)];
        let runs = dash_runs(&endless, false, &DashPattern::new(&[2.0, 2.0], 0.0), false);
        assert_eq!(runs.len(), 1, "a line of no finite length is drawn whole");
    }

    #[test]
    fn a_curve_of_points_not_finite_or_huge_flattens_in_bounded_steps() {
        let mut out = Vec::new();
        let nan = Point::new(f32::NAN, 0.0);
        flatten_cubic(
            Point::new(0.0, 0.0),
            nan,
            nan,
            Point::new(1.0, 1.0),
            0.25,
            &mut out,
        );
        assert_eq!(out.len(), 1, "a curve through no number is its chord");
        out.clear();
        let far = 3.0e7;
        flatten_cubic(
            Point::new(far, far),
            Point::new(-far, far * 2.0),
            Point::new(far * 2.0, -far),
            Point::new(-far, -far),
            0.25,
            &mut out,
        );
        assert!(out.len() <= 1 << MAX_FLATTEN_DEPTH, "{} points", out.len());
    }

    #[test]
    fn a_dash_list_past_capacity_keeps_whole_passes() {
        // SVG's doubled `5 3 2` fits whole.
        let six = [5.0, 3.0, 2.0, 5.0, 3.0, 2.0];
        assert_eq!(DashPattern::new(&six, 0.0).runs(), &six);
        // A doubled odd list too long to fit keeps one pass, which dashes the
        // same: from 17 into the 30 of `1 2 3 4 5 1 2 3 4 5`.
        let ten = [1.0, 2.0, 3.0, 4.0, 5.0, 1.0, 2.0, 3.0, 4.0, 5.0];
        let folded = DashPattern::new(&ten, 17.0);
        assert_eq!(folded.runs(), &ten[..5]);
        let line = [Point::new(0.0, 0.0), Point::new(40.0, 0.0)];
        let spans: Vec<(f32, f32)> = dash_runs(&line, false, &folded, false)
            .iter()
            .map(|run| (run[0].x, run[run.len() - 1].x))
            .collect();
        assert_eq!(
            spans,
            [
                (0.0, 1.0),
                (4.0, 8.0),
                (13.0, 14.0),
                (16.0, 19.0),
                (23.0, 28.0),
                (29.0, 31.0),
                (34.0, 38.0)
            ]
        );
        // A list repeating nothing shorter keeps whole on/off pairs.
        let distinct: Vec<f32> = (1..=10).map(|n| n as f32).collect();
        assert_eq!(DashPattern::new(&distinct, 0.0).runs(), &distinct[..8]);
    }

    #[test]
    fn color_change_keeps_geometry_fingerprint_and_translation() {
        let a = open_line(Stroke::new(3.0, Rgba::new(0.1, 0.2, 0.3, 1.0)));
        let b = open_line(Stroke::new(3.0, Rgba::new(0.9, 0.8, 0.7, 1.0)));
        assert_eq!(a.geometry_fingerprint(), b.geometry_fingerprint());
        // Identical geometry → zero translation reuse (not a rebuild).
        assert_eq!(a.translation_from(&b), Some([0.0, 0.0]));
    }

    #[test]
    fn an_outline_without_points_is_its_own_translation() {
        let outline = |cmds: Vec<PathCmd>| Path {
            cmds,
            fill: Some(Rgba::new(0.1, 0.2, 0.3, 1.0)),
            stroke: None,
            shadow: None,
            paint: Default::default(),
        };
        let empty = outline(Vec::new());
        assert_eq!(empty.translation_from(&empty.clone()), Some([0.0, 0.0]));
        let closed = outline(vec![PathCmd::Close]);
        assert_eq!(closed.translation_from(&closed.clone()), Some([0.0, 0.0]));
    }

    #[test]
    fn stroke_style_change_breaks_fingerprint_and_translation() {
        let base = open_line(Stroke::new(3.0, Rgba::new(0.1, 0.2, 0.3, 1.0)));
        let fields: [Stroke; 5] = [
            Stroke {
                cap: LineCap::Round,
                ..Stroke::new(3.0, Rgba::new(0.1, 0.2, 0.3, 1.0))
            },
            Stroke {
                join: LineJoin::Round,
                ..Stroke::new(3.0, Rgba::new(0.1, 0.2, 0.3, 1.0))
            },
            Stroke {
                miter_limit: 2.0,
                ..Stroke::new(3.0, Rgba::new(0.1, 0.2, 0.3, 1.0))
            },
            Stroke {
                align: StrokeAlign::Outer,
                ..Stroke::new(3.0, Rgba::new(0.1, 0.2, 0.3, 1.0))
            },
            Stroke {
                hairline: true,
                ..Stroke::new(3.0, Rgba::new(0.1, 0.2, 0.3, 1.0))
            },
        ];
        for s in fields {
            let other = open_line(s);
            assert_ne!(
                base.geometry_fingerprint(),
                other.geometry_fingerprint(),
                "stroke style change must alter the geometry fingerprint"
            );
            assert_eq!(
                base.translation_from(&other),
                None,
                "stroke style change must block translation reuse"
            );
        }
    }
}
