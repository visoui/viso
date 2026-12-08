//! One typed shader IR value describing a built-in primitive's GPU interface —
//! the single source of truth that emits *both* the MSL `InstanceIn`/`VertexIn`
//! struct *and* the [`InstanceSchema`](viso_gpu_abi::InstanceSchema) the pipeline validates
//! against.
//!
//! ## What the IR owns, and what it carries
//!
//! The load-bearing win of the IR is collapsing a duplicated field contract:
//! otherwise each built-in spells its per-instance fields twice — once as a
//! `packed_float*` MSL `struct` and once as a parallel `SchemaAttr` list — kept in
//! lockstep only by name-order test assertions, with byte offsets never
//! cross-checked (an implicit shader instance field-order ABI).
//! Here a [`ShaderIr`]'s [`attributes`](ShaderIr::attributes) field list is the
//! *only* place that contract is written; the MSL struct, the schema, and the
//! registration-time offset expectations all project from it, so they cannot drift.
//!
//! The IR is strongly typed at the **interface** layer — instance/uniform/varying
//! fields, texture/sampler bindings, and buffer indices are typed data. The
//! per-primitive vertex/fragment *algorithm* body is carried as a structured MSL
//! fragment (the exact math the hand-written built-ins already shipped), not an
//! expression AST: building an expression-level shader AST is only needed once
//! users write shader *logic* rather than instantiating built-ins, and that is
//! explicitly out of scope (it would prematurely duplicate the
//! `viso-dsl` frontend). The pipeline shape `source → parsed syntax → typed IR →
//! validation → codegen` is satisfied with a Rust-side structured IR builder as
//! the "parsed syntax → typed IR" front, which is the right front for built-ins.
//!
//! Packing rules and per-primitive math are represented as a typed IR rather
//! than interpreted through a shared script VM.

use viso_gpu_abi::SchemaAttr;

use crate::PrimitiveKind;
use crate::ir::types::{IrType, ScalarType};

/// One typed field of a shader interface `struct` (an instance/vertex attribute,
/// a uniform member, or a varying). The `name` and `ty` are the whole contract;
/// the MSL spelling and the schema/offset projection are derived from `ty`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct IrField {
    /// The field name, shared verbatim by the MSL struct member and the
    /// [`SchemaAttr`] it projects to.
    pub name: &'static str,
    /// The field type — the single input to both the MSL spelling and the
    /// [`AttrFormat`](viso_gpu_abi::AttrFormat) projection.
    pub ty: IrType,
    /// For a uniform-block member, the length of the array it is; `0` for a
    /// single value. Attributes and varyings are never arrays.
    pub count: u32,
}

impl IrField {
    /// Convenience constructor for a `const` field list.
    pub const fn new(name: &'static str, ty: IrType) -> Self {
        IrField { name, ty, count: 0 }
    }

    /// A uniform-block member that is an array of `count` values of `ty`,
    /// indexed in the body as `block.name[i]`.
    pub const fn array(name: &'static str, ty: IrType, count: u32) -> Self {
        IrField { name, ty, count }
    }
}

/// A uniform block beyond the program's `u`: a uniform buffer of its own,
/// read by both stages as the global `name`, a value of struct `struct_name`.
/// Every member is a `float4` or an array of them, so the block lays out the
/// same in every language: 16 bytes a member element, in order.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct IrBlock {
    pub name: &'static str,
    pub struct_name: &'static str,
    pub fields: &'static [IrField],
}

/// A texture a program samples, by its slot's name, and the sampler slot it
/// is sampled through: a texture is only ever sampled through its own
/// sampler (a GLSL ES texture unit carries one).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct IrTexture {
    pub name: &'static str,
    pub sampler: u8,
}

/// The binding slots of a 3D scene program
/// ([`VertexSource::PerVertexInstanced`]), beyond its `u` block at uniform
/// slot 0: the blocks at uniform slots `1..`, the textures at texture slots
/// `0..` and the samplers at sampler slots `0..`, each list in slot order.
/// The fragment stage reads the textures; both stages read the blocks.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct SceneBindings {
    pub blocks: &'static [IrBlock],
    pub textures: &'static [IrTexture],
    pub samplers: &'static [&'static str],
}

/// Which per-vertex data source a primitive's vertex stage reads. Built-ins split
/// into two shapes, and the shape decides the MSL entry-point signature and the
/// buffer indices the backend binds against.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum VertexSource {
    /// The vertex shader synthesizes geometry from `vertex_id`/`instance_id` and
    /// reads a per-*instance* buffer (Quad/Image/GlyphRun). The instance buffer is
    /// at Metal buffer index 1 and the uniforms at index 0.
    PerInstance,
    /// The vertex shader reads a real per-*vertex* buffer indexed by `vertex_id`
    /// (Path/Mesh); there is no instance buffer, so the vertex buffer takes index
    /// 0 and the uniforms move to index 1.
    PerVertex,
    /// The vertex shader reads both: a per-vertex buffer of an indexed mesh and
    /// a per-instance buffer of its placements (the scene lane). The vertices
    /// sit at Metal buffer index 0 and the instances at 1. The uniform block is
    /// too large to be inline: it is a uniform buffer at index 2, read by both
    /// stages.
    PerVertexInstanced,
}

impl VertexSource {
    /// The Metal buffer index the attribute buffer (`InstanceIn`/`VertexIn`) binds
    /// to. Per-instance data sits at 1 (uniforms own 0); a per-vertex buffer sits
    /// at 0 (uniforms move to 1).
    pub const fn attr_buffer_index(self) -> u32 {
        match self {
            VertexSource::PerInstance => 1,
            VertexSource::PerVertex | VertexSource::PerVertexInstanced => 0,
        }
    }

    /// The Metal buffer index the `Uniforms` bind to.
    pub const fn uniform_buffer_index(self) -> u32 {
        match self {
            VertexSource::PerInstance => 0,
            VertexSource::PerVertex => 1,
            VertexSource::PerVertexInstanced => 2,
        }
    }

    /// The MSL name of the attribute `struct` this source declares
    /// [`ShaderIr::attributes`] as.
    pub const fn attr_struct_name(self) -> &'static str {
        match self {
            VertexSource::PerInstance => "InstanceIn",
            VertexSource::PerVertex | VertexSource::PerVertexInstanced => "VertexIn",
        }
    }

    /// Whether the uniforms are a bound uniform buffer, read by both stages,
    /// rather than the vertex stage's inline bytes.
    pub const fn uniform_buffer(self) -> bool {
        matches!(self, VertexSource::PerVertexInstanced)
    }
}

/// The typed IR for one built-in primitive shader: a strongly-typed interface
/// (attributes, uniforms, varyings, bindings) plus the verbatim MSL body math the
/// codegen splices between the generated declarations.
///
/// A `ShaderIr` value is constructed by one of [`quad_ir`]/[`image_ir`]/
/// [`glyphrun_ir`]/[`mesh_ir`] — the only hand-written per-primitive field
/// contracts in the crate.
#[derive(Debug, Clone)]
pub struct ShaderIr {
    /// Which built-in this describes.
    pub kind: PrimitiveKind,
    /// How the vertex stage sources data (decides the entry-point signature and
    /// buffer indices).
    pub vertex_source: VertexSource,
    /// The per-instance (or per-vertex) attribute fields — the single source of
    /// truth for the MSL attribute `struct` *and* the [`InstanceSchema`](viso_gpu_abi::InstanceSchema).
    pub attributes: &'static [IrField],
    /// The per-instance fields of a [`VertexSource::PerVertexInstanced`]
    /// source, its `InstanceIn` struct, at the locations after
    /// [`attributes`](Self::attributes); empty for the others.
    pub instance_attributes: &'static [IrField],
    /// The inline `Uniforms` members (viewport, etc.).
    pub uniforms: &'static [IrField],
    /// The `VOut` varying members carried vertex → fragment. Each carries a
    /// trailing verbatim MSL attribute string (e.g. `" [[position]]"`) and an
    /// optional line comment, since varyings are a codegen detail, not part of
    /// the validated instance ABI.
    pub varyings: &'static [Varying],
    /// The number of textures bound at `[[texture(0..)]]` (0 for Quad/Mesh, 1 for
    /// Image/GlyphRun). Samplers track textures 1:1.
    pub texture_count: u32,
    /// A scene program's named blocks, textures and samplers; `None` for
    /// every other program, whose textures `texture_count` counts.
    pub bindings: Option<&'static SceneBindings>,
    /// The verbatim body of `vertex_main` — the statements between the opening
    /// `{` and the closing `}`, exactly as the hand-written built-in shipped.
    pub vertex_body: &'static str,
    /// Free-standing helper functions emitted between the vertex and fragment
    /// entry points (e.g. Quad's `box_sdf`), verbatim.
    pub helpers: &'static str,
    /// The verbatim body of `fragment_main`.
    pub fragment_body: &'static str,
}

/// Whether `body` names `name`: an identifier of it, not part of a longer
/// one.
pub(crate) fn mentions(body: &str, name: &str) -> bool {
    let word = |c: char| c.is_ascii_alphanumeric() || c == '_';
    body.match_indices(name).any(|(at, _)| {
        let before = body[..at].chars().next_back();
        let after = body[at + name.len()..].chars().next();
        !before.is_some_and(word) && !after.is_some_and(word)
    })
}

/// A `VOut` varying: a typed field plus its verbatim MSL attribute suffix and an
/// optional trailing line comment (both codegen-only presentation, not ABI).
#[derive(Debug, Clone, Copy)]
pub struct Varying {
    /// The varying field name.
    pub name: &'static str,
    /// The varying value type (unpacked `floatN` in the `VOut` struct).
    pub ty: IrType,
    /// A verbatim MSL attribute suffix printed after the field, e.g.
    /// `" [[position]]"`; empty for a plain interpolated varying.
    pub attr: &'static str,
    /// An optional trailing line comment (without the `//`), or empty.
    pub comment: &'static str,
}

impl Varying {
    const fn new(
        name: &'static str,
        ty: IrType,
        attr: &'static str,
        comment: &'static str,
    ) -> Self {
        Varying {
            name,
            ty,
            attr,
            comment,
        }
    }
}

/// The [`SchemaAttr`]s `attributes` project to: each field's name and its
/// type's attribute format.
pub fn schema_attrs_of(attributes: &[IrField]) -> Vec<SchemaAttr> {
    attributes
        .iter()
        .map(|f| SchemaAttr {
            name: f.name,
            format: f.ty.to_attr_format(),
        })
        .collect()
}

impl ShaderIr {
    /// Whether the fragment body returns `dual(color, blend)`, the two
    /// sources of a dual-source blend, rather than one color.
    pub fn dual_source(&self) -> bool {
        mentions(self.fragment_body, "dual")
    }

    /// The schema attributes as an owned vector — the projection of each attribute
    /// field's type to its [`SchemaAttr`]. This is the *same* field list the MSL
    /// attribute struct is generated from, so the schema and the struct are one
    /// source and cannot drift.
    ///
    /// `msl.rs` caches this behind a per-primitive `OnceLock` and hands out a
    /// `&'static [SchemaAttr]` to satisfy [`InstanceSchema`](viso_gpu_abi::InstanceSchema)'s `'static` borrow —
    /// a one-time, cold-path (pipeline-registration) materialization with zero
    /// steady-state cost.
    pub fn schema_attrs(&self) -> Vec<SchemaAttr> {
        schema_attrs_of(self.attributes)
    }

    /// The expected byte offset of each attribute field in a tightly-packed
    /// `#[repr(C)]` layout, as `(name, offset)` pairs, plus the total packed
    /// stride. This is the expectation the GPU-side
    /// `validate_against` cross-checks against the CPU `offset_of!` truth.
    ///
    /// Every allowed field is 4-byte-aligned, so the prefix sum of packed sizes is
    /// the real `#[repr(C)]` offset with no padding — which is exactly why the
    /// built-in structs need no inter-field padding.
    pub fn expected_offsets(&self) -> (Vec<(&'static str, usize)>, usize) {
        let mut offset = 0usize;
        let mut out = Vec::with_capacity(self.attributes.len());
        for f in self.attributes {
            let align = f.ty.align();
            // Round up to the field alignment (a no-op here since everything is
            // 4-byte-aligned, but written explicitly so the invariant is visible).
            offset = offset.div_ceil(align) * align;
            out.push((f.name, offset));
            offset += f.ty.packed_size();
        }
        (out, offset)
    }
}

/// The inline uniform block every built-in reads: the target's `viewport`
/// size, and the place its draw goes to — the affine of the transform root the
/// draw belongs to from where its instances were written, so a scroll, slide,
/// zoom or spin moves retained instances without rewriting them: its
/// translation `shift` and the images `axis_x` and `axis_y` of the unit axes.
/// The identity (`shift` zero, unit axes) for a draw outside any moved root.
/// Then the rounded clips the draw keeps to, where they are now in the target:
/// the innermost's box `clip_rect` (x, y, width, height) and corner radii
/// `clip_radii` (left-top, right-top, right-bottom, left-bottom), and the one
/// around it as `outer_rect` and `outer_radii`; a box of no width for no
/// rounded clip. Last, `density`: the target's pixels per unit on x and y,
/// then their inverses, so a fragment finds where it draws from its own
/// position and an edge's ramp is half a device pixel.
pub const VIEW_UNIFORMS: &[IrField] = &[
    IrField::new("viewport", IrType::F32X2),
    IrField::new("shift", IrType::F32X2),
    IrField::new("axis_x", IrType::F32X2),
    IrField::new("axis_y", IrType::F32X2),
    IrField::new("clip_rect", IrType::F32X4),
    IrField::new("clip_radii", IrType::F32X4),
    IrField::new("outer_rect", IrType::F32X4),
    IrField::new("outer_radii", IrType::F32X4),
    IrField::new("density", IrType::F32X2),
    IrField::new("clip_shapes", IrType::F32X2),
];

/// The helper the built-ins that antialias their own edges read their AA
/// factor with: device pixels a unit of the draw's coordinates spans.
macro_rules! view_aa_helper {
    () => {
        "\
// Device pixels one unit of the draw's own coordinates spans across the
// target: the root mean square of how far a unit moves per pixel, which the
// place (`ax`, `ay`) and the target's `density` (pixels a unit on each
// axis) fix for the whole draw. A sample at signed distance `d` is covered
// `0.5 - d * aa`.
static inline float view_aa(float2 ax, float2 ay, float2 density) {
    float det = ax.x * ay.y - ax.y * ay.x;
    float2 dx = float2(ay.y, -ax.y) / density.x;
    float2 dy = float2(-ay.x, ax.x) / density.y;
    return abs(det) * rsqrt(0.5 * (dot(dx, dx) + dot(dy, dy)));
}"
    };
}

/// The ramp helpers the gradient built-ins share: the two-point conic, the
/// raw parameter of each kind, and the extend fold.
macro_rules! gradient_ramp_helper {
    () => {
        "\
// The largest t whose circle passes through q, in the frame where the end
// circle is the unit circle d along +x from the center of the start circle,
// of radius r0; then 1 where a circle with a radius does, else 0.
static inline float2 gradient_conic(float2 q, float d, float r0) {
    // A plain circle about its center, as most are: the distance.
    if (d == 0.0 && r0 == 0.0) {
        return float2(length(q), 1.0);
    }
    float dr = 1.0 - r0;
    float a = d * d - dr * dr;
    float b = q.x * d + r0 * dr;
    float c = dot(q, q) - r0 * r0;
    float t = 0.0;
    if (abs(a) < 1e-5) {
        if (abs(b) < 1e-12) {
            return float2(0.0, 0.0);
        }
        t = c / (2.0 * b);
    } else {
        float disc = b * b - a * c;
        if (disc < 0.0) {
            return float2(0.0, 0.0);
        }
        float s = sqrt(disc);
        float w = b < 0.0 ? b - s : b + s;
        float x = w / a;
        float y = w != 0.0 ? c / w : 0.0;
        float hi = max(x, y);
        float lo = min(x, y);
        t = r0 + hi * dr >= 0.0 ? hi : lo;
    }
    return float2(t, r0 + t * dr >= 0.0 ? 1.0 : 0.0);
}

// The raw gradient parameter for each geometry, before extend wrapping, then
// whether the ramp reaches the sample. linear: project the sample onto the
// p0→p1 axis, normalized to [0,1] at the endpoints. radial: the circle
// through the sample, from its place in the end circle's frame (g0). sweep:
// the angle around p0, offset by the start angle (g1.x) and normalized to a
// single [0,1] turn.
static inline float2 gradient_t(uint kind, float2 p, float2 g0, float2 g1) {
    if (kind == 1u) {
        return gradient_conic(g0, g1.x, g1.y);
    }
    if (kind == 2u) {
        float ang = atan2(p.y - g0.y, p.x - g0.x) - g1.x;
        float turn = ang * (1.0 / (2.0 * M_PI_F));
        return float2(turn - floor(turn), 1.0);
    }
    float2 axis = g1 - g0;
    float len2 = max(dot(axis, axis), 1e-12);
    return float2(dot(p - g0, axis) / len2, 1.0);
}

// Apply the extend mode to a raw parameter, yielding a [0,1] lookup coordinate.
// 0=clamp, 1=repeat (fract), 2=mirror (triangle wave over period 2).
static inline float gradient_extend(uint mode, float t) {
    if (mode == 1u) {
        return t - floor(t);
    }
    if (mode == 2u) {
        float u = t - 2.0 * floor(t * 0.5);
        return u > 1.0 ? 2.0 - u : u;
    }
    return clamp(t, 0.0, 1.0);
}

"
    };
}

/// The ordered dither a gradient or a dithered mesh stores its color through.
macro_rules! dither_helper {
    () => {
        "\
// The premultiplied color `c` drawn at pixel `p`, moved by under half a level
// of a target that stores `store` (1 sRGB bytes, 2 linear bytes, 3 sRGB
// 5:6:5), in the space it stores in, by the 4x4 ordered threshold of the
// pixel: the target's rounding then mixes the two levels about the color in
// the pattern the CPU raster dithers with. In linear light a level of an sRGB
// target is the encode's slope, `2.4 / 1.055 * v^(7/12)` past the linear toe.
static inline float4 dither(float4 c, float2 p, uint store) {
    uint x = uint(p.x) & 3u;
    uint y = uint(p.y) & 3u;
    uint v = x ^ y;
    uint m = ((v & 1u) << 3u) | ((y & 1u) << 2u) | (v & 2u) | ((y >> 1u) & 1u);
    float d = float(m * 16u + 8u) * (1.0 / 255.0) - 0.5;
    float3 level = store == 3u ? float3(d * (1.0 / 31.0), d * (1.0 / 63.0), d * (1.0 / 31.0)) : float3(d * (1.0 / 255.0));
    if (store == 2u) {
        return float4(c.xyz + level, c.w);
    }
    float3 lin = max(c.xyz, float3(0.0));
    float3 slope = mix(float3(1.0 / 12.92), (2.4 / 1.055) * exp2(log2(lin) * (7.0 / 12.0)), step(0.0031308, lin));
    return float4(lin + slope * level, c.w);
}"
    };
}

/// The helper every built-in that draws in a target's own space keeps its
/// rounded clip with: how much of a sample at `p` the clip keeps.
macro_rules! clip_helper {
    () => {
        "\
// How far, in radii, `a` lies outside the convex corner curve of shape `k`
// (the superellipse x^n + y^n = 1, n = 2^k), `a` from the curve's center in
// radii, neither part negative; negative inside. The curve's own value over
// its slope, so it is a distance near the curve; worked on the larger part,
// so no power underflows.
static inline float corner_curve(float2 a, float k) {
    float n = exp2(min(k, 8.0));
    float m = max(max(a.x, a.y), 0.000001);
    float2 lb = log2(max(a / m, float2(0.000001)));
    float lr = log2(exp2(n * lb.x) + exp2(n * lb.y)) / n;
    float2 g = exp2((n - 1.0) * (lb - lr));
    return (m * exp2(lr) - 1.0) / max(length(g), 0.000001);
}

// How far, in reaches, `q` lies outside the smooth corner whose curve
// is f(x) + f(y) = 1, f(t) = t^4 / (a + (1 - a) t^2), `q` from the center of
// its reach in reaches, neither part negative; negative inside. The root of
// the curve's value, less one, over its slope: a distance near the curve,
// exact for a circle, with no iteration.
static inline float smooth_curve(float2 q, float a) {
    float2 q2 = q * q;
    float2 den = max(a + (1.0 - a) * q2, float2(0.000000000001));
    float2 g = 2.0 * q * q2 * (2.0 * a + (1.0 - a) * q2) / (den * den);
    float s = q2.x * q2.x / den.x + q2.y * q2.y / den.y;
    return 2.0 * (s - sqrt(s)) / max(length(g), 0.000001);
}

// Signed distance to a box at `center`, `half_ext` from it each way, its
// corners rounded by `radii` (left-top, right-top, right-bottom, left-bottom)
// to curves of shape `shape`; negative inside. A corner draws as far round
// as twice its radius, up to half the shorter side. A shape past 8.5 is the
// smooth corner, which reaches 1.6 times as far along the sides and
// crosses the diagonal where the round corner does. (Do not name the half
// extents `half`: that is a reserved MSL type name, the 16-bit float.)
static inline float rounded_sdf(float2 p, float2 center, float2 half_ext, float4 radii, float shape) {
    float2 d = p - center;
    float r = d.x < 0.0 ? (d.y < 0.0 ? radii.x : radii.w)
                        : (d.y < 0.0 ? radii.y : radii.z);
    float m = min(half_ext.x, half_ext.y);
    float k = min(2.0 * r, m);
    if (shape > 8.5 && k > 0.0) {
        float reach = min(1.6 * k, m);
        float2 qc = abs(d) - (half_ext - reach);
        if (qc.x > 0.0 && qc.y > 0.0) {
            // A square box rounded by half its side is a circle; every
            // other box keeps quartic joins.
            float a = 0.0;
            if (half_ext.x != half_ext.y || k < half_ext.x) {
                float v = 1.0 - 0.29289322 * k / reach;
                float v2 = v * v;
                a = max((2.0 * v2 * v2 - v2) / max(1.0 - v2, 0.000001), 0.02);
            }
            return smooth_curve(qc / reach, a) * reach;
        }
        return max(qc.x, qc.y) - reach;
    }
    float2 q = abs(d) - (half_ext - k);
    if (shape != 1.0 && k > 0.0) {
        // A concave corner is the sharp box less the convex curve's inside
        // about the box's corner, which reaches past the corner's square to
        // the sides it meets.
        if (shape < 0.0) {
            float2 o = q - k;
            float sharp = length(max(o, float2(0.0))) + min(max(o.x, o.y), 0.0);
            return max(sharp, -corner_curve(max(1.0 - q / k, float2(0.0)), -shape) * k);
        }
        if (q.x > 0.0 && q.y > 0.0) {
            return corner_curve(q / k, shape) * k;
        }
    }
    float2 mx = max(q, float2(0.0));
    return length(mx) + min(max(q.x, q.y), 0.0) - k;
}

// How much of a sample at `p` the box `rounded_sdf` takes covers,
// antialiased over `aa` samples a unit. A smooth corner's curve encloses the
// circle of its reach, and its sides are straight: a sample half a sample
// inside both is covered with no curve to work out.
static inline float rounded_cover(float2 p, float2 center, float2 half_ext, float4 radii, float shape, float aa) {
    if (shape > 8.5) {
        float2 d = p - center;
        float r = d.x < 0.0 ? (d.y < 0.0 ? radii.x : radii.w)
                            : (d.y < 0.0 ? radii.y : radii.z);
        float m = min(half_ext.x, half_ext.y);
        float reach = min(3.2 * r, m);
        float2 qc = abs(d) - (half_ext - reach);
        if ((reach - length(max(qc, float2(0.0)))) * aa >= 0.5) {
            return 1.0;
        }
    }
    return clamp(0.5 - rounded_sdf(p, center, half_ext, radii, shape) * aa, 0.0, 1.0);
}

// How much of a sample at `p` the rounded clip `rect` (x, y, width, height)
// with corner `radii` of shape `shape` keeps, antialiased over `aa` samples
// a unit; a clip of no width keeps all of it.
static inline float clip_keep(float2 p, float4 rect, float4 radii, float shape, float aa) {
    if (rect.z <= 0.0) {
        return 1.0;
    }
    float2 half_ext = rect.zw * 0.5;
    return rounded_cover(p, rect.xy + half_ext, half_ext, radii, shape, aa);
}

// How much of the fragment at target pixel `frag` both rounded clips keep,
// antialiased over one device pixel: `density` (pixels a unit on each axis)
// takes it to the clips' units, `shapes` their corners' shapes. A draw with
// neither keeps every sample.
static inline float clip_cover(float2 frag, float2 density, float2 shapes, float4 rect, float4 radii, float4 outer, float4 outer_radii) {
    if (rect.z <= 0.0 && outer.z <= 0.0) {
        return 1.0;
    }
    float2 units = 1.0 / density;
    float2 p = frag * units;
    float aa = rsqrt(0.5 * dot(units, units));
    return min(clip_keep(p, rect, radii, shapes.x, aa), clip_keep(p, outer, outer_radii, shapes.y, aa));
}"
    };
}

// The four built-in field contracts. These constructors are the *only* place a
// built-in primitive's per-instance/per-vertex field list, uniform members,
// varyings, and body math are written. Everything downstream (the MSL struct, the
// schema, the offset expectations) projects from them.

/// The per-instance fields of [`quad_ir`], all its instance schema needs.
pub(crate) static QUAD_ATTRS: &[IrField] = &[
    IrField::new("rect_pos", IrType::F32X2),
    IrField::new("rect_size", IrType::F32X2),
    IrField::new("color", IrType::F32X4),
    IrField::new("radius", IrType::F32),
    IrField::new("border_width", IrType::F32),
    IrField::new("border_color", IrType::F32X4),
];

/// Rounded/bordered-rectangle built-in. Per-instance data, uniforms at buffer 0.
///
/// Fields, varyings and body math are byte-for-byte the historical hand-written
/// `QUAD_MSL`; codegen re-emits them so the migration to an IR source is a no-op
/// on the produced Metal text.
pub fn quad_ir() -> ShaderIr {
    static UNIFORMS: &[IrField] = VIEW_UNIFORMS;
    static VARYINGS: &[Varying] = &[
        Varying::new("position", IrType::F32X4, " [[position]]", ""),
        Varying::new(
            "local",
            IrType::F32X2,
            "",
            "position from the rect's center (points)",
        ),
        Varying::new(
            "half_size",
            IrType::F32X2,
            " [[flat]]",
            "half extents of the rect (points)",
        ),
        Varying::new("radius", IrType::F32, " [[flat]]", ""),
        Varying::new("border_width", IrType::F32, " [[flat]]", ""),
        Varying::new(
            "colors",
            IrType::U32X4,
            " [[flat]]",
            "fill then border, half floats two a word",
        ),
    ];
    ShaderIr {
        kind: PrimitiveKind::Quad,
        vertex_source: VertexSource::PerInstance,
        attributes: QUAD_ATTRS,
        instance_attributes: &[],
        uniforms: UNIFORMS,
        varyings: VARYINGS,
        texture_count: 0,
        bindings: None,
        vertex_body: QUAD_VERTEX_BODY,
        helpers: QUAD_HELPERS,
        fragment_body: QUAD_FRAGMENT_BODY,
    }
}

/// The Quad built-in's opaque core, for a pass that draws against a depth
/// buffer of its own: the part of each opaque quad its fill covers whole,
/// drawn without blending and nearer the later the quad, so a tile GPU
/// shades only the core on top. A quad the fill does not cover opaque draws
/// nothing. The view uniforms' first clip rect holds the draw's order in `x`
/// (the draw is unclipped): its first quad's place in the pass.
pub fn quad_core_ir() -> ShaderIr {
    quad_core(QUAD_CORE_VERTEX_BODY)
}

/// [`quad_core_ir`] with a core of eight corners: the rounded box's corner
/// arcs cut at their 22.5° and 67.5° points rather than the box inset past
/// them, `vertex_id` 0..8 going round it, drawn as six triangles fanned from
/// the first (`OCTAGON_VARIANT`). A square corner's two points meet, and
/// its triangles have no area.
pub fn quad_octagon_core_ir() -> ShaderIr {
    quad_core(QUAD_OCTAGON_VERTEX_BODY)
}

fn quad_core(vertex_body: &'static str) -> ShaderIr {
    static VARYINGS: &[Varying] = &[
        Varying::new("position", IrType::F32X4, " [[position]]", ""),
        Varying::new(
            "color",
            IrType::Vector {
                scalar: ScalarType::U32,
                lanes: 2,
            },
            " [[flat]]",
            "the fill in half floats, two a word",
        ),
    ];
    ShaderIr {
        kind: PrimitiveKind::Quad,
        vertex_source: VertexSource::PerInstance,
        attributes: quad_ir().attributes,
        instance_attributes: &[],
        uniforms: VIEW_UNIFORMS,
        varyings: VARYINGS,
        texture_count: 0,
        bindings: None,
        vertex_body,
        helpers: "",
        fragment_body: QUAD_CORE_FRAGMENT_BODY,
    }
}

/// The Quad built-in drawn over its core ([`quad_core_ir`]): the same quad
/// at the same depth, tested `Less`, so what a core already drew (its own,
/// or a later quad's) is not shaded again and only the edges blend. Its
/// coverage math runs in device pixels, scaled once a vertex; it draws
/// unclipped, the first clip rect holding its order.
pub fn quad_edge_ir() -> ShaderIr {
    static VARYINGS: &[Varying] = &[
        Varying::new("position", IrType::F32X4, " [[position]]", ""),
        Varying::new(
            "local",
            IrType::F32X2,
            "",
            "position from the rect's center (device pixels)",
        ),
        Varying::new(
            "core",
            IrType::F32X2,
            " [[flat]]",
            "half extents less the corner (device pixels)",
        ),
        Varying::new("corner", IrType::F32, " [[flat]]", ""),
        Varying::new("border_width", IrType::F32, " [[flat]]", ""),
        Varying::new(
            "colors",
            IrType::U32X4,
            " [[flat]]",
            "fill then border, half floats two a word",
        ),
    ];
    ShaderIr {
        kind: PrimitiveKind::Quad,
        vertex_source: VertexSource::PerInstance,
        attributes: quad_ir().attributes,
        instance_attributes: &[],
        uniforms: VIEW_UNIFORMS,
        varyings: VARYINGS,
        texture_count: 0,
        bindings: None,
        vertex_body: QUAD_EDGE_VERTEX_BODY,
        helpers: "",
        fragment_body: QUAD_EDGE_FRAGMENT_BODY,
    }
}

/// The per-instance fields of [`image_ir`], all its instance schema needs.
pub(crate) static IMAGE_ATTRS: &[IrField] = &[
    IrField::new("rect_pos", IrType::F32X2),
    IrField::new("rect_size", IrType::F32X2),
    IrField::new("uv_pos", IrType::F32X2),
    IrField::new("uv_size", IrType::F32X2),
    IrField::new("color", IrType::F32X4),
    IrField::new("mask_pos", IrType::F32X2),
    IrField::new("mask_size", IrType::F32X2),
    IrField::new("mask_radius", IrType::F32X4),
    IrField::new("turn", IrType::F32X2),
    IrField::new("mask_shape", IrType::F32),
    IrField::new("tone", IrType::F32X2),
    IrField::new("slot", IrType::F32),
    IrField::new("recolor", IrType::F32),
];

/// Textured-image built-in. Per-instance data, uniforms at buffer 0, one texture.
pub fn image_ir() -> ShaderIr {
    static UNIFORMS: &[IrField] = VIEW_UNIFORMS;
    static VARYINGS: &[Varying] = &[
        Varying::new("position", IrType::F32X4, " [[position]]", ""),
        Varying::new("uv", IrType::F32X2, "", ""),
        Varying::new("tint", IrType::F32X4, "", ""),
        Varying::new("local", IrType::F32X2, "", "point-space sample position"),
        Varying::new("mask_center", IrType::F32X2, "", ""),
        Varying::new("mask_half", IrType::F32X2, "", ""),
        Varying::new(
            "mask_radius",
            IrType::F32X4,
            "",
            "lt, rt, rb, lb; all 0 = unmasked",
        ),
        Varying::new(
            "mask_shape",
            IrType::F32,
            " [[flat]]",
            "the mask's corner shape",
        ),
        Varying::new(
            "tone",
            IrType::F32X2,
            " [[flat]]",
            "an HDR texture's peak and the light it rolls off into",
        ),
        Varying::new(
            "slot",
            IrType::F32,
            " [[flat]]",
            "the texture's entry in a texture table",
        ),
        Varying::new(
            "recolor",
            IrType::F32,
            " [[flat]]",
            "1 paints the image in the tint, 0 multiplies it",
        ),
    ];
    ShaderIr {
        kind: PrimitiveKind::Image,
        vertex_source: VertexSource::PerInstance,
        attributes: IMAGE_ATTRS,
        instance_attributes: &[],
        uniforms: UNIFORMS,
        varyings: VARYINGS,
        texture_count: 1,
        bindings: None,
        vertex_body: IMAGE_VERTEX_BODY,
        helpers: IMAGE_HELPERS,
        fragment_body: IMAGE_FRAGMENT_BODY,
    }
}

/// The per-instance fields of [`blur_ir`], all its instance schema needs.
pub(crate) static BLUR_ATTRS: &[IrField] = &[
    IrField::new("rect_pos", IrType::F32X2),
    IrField::new("rect_size", IrType::F32X2),
    IrField::new("uv_pos", IrType::F32X2),
    IrField::new("uv_size", IrType::F32X2),
    IrField::new("dir", IrType::F32X2),
    IrField::new("sigma", IrType::F32),
    IrField::new("radius", IrType::F32),
];

/// Separable Gaussian blur built-in: one full-target quad sampling a source
/// texture along a single axis. Per-instance data, uniforms at buffer 0, one
/// texture. The blur parameters ride in the instance (`dir`/`sigma`/`radius`)
/// rather than inline uniforms; the vertex stage is the Image quad synthesis and
/// forwards the blur params to the fragment, which runs a 1D Gaussian tap loop
/// over the source uv.
pub fn blur_ir() -> ShaderIr {
    static UNIFORMS: &[IrField] = VIEW_UNIFORMS;
    static VARYINGS: &[Varying] = &[
        Varying::new("position", IrType::F32X4, " [[position]]", ""),
        Varying::new("uv", IrType::F32X2, "", ""),
        Varying::new("dir", IrType::F32X2, "", "per-tap step in normalized uv"),
        Varying::new("sigma", IrType::F32, "", "Gaussian sigma in source texels"),
        Varying::new("radius", IrType::F32, "", "tap radius (taps each side)"),
        Varying::new(
            "uv_bounds",
            IrType::F32X4,
            "",
            "source sub-rect the taps clamp to: (min_uv, max_uv)",
        ),
    ];
    ShaderIr {
        kind: PrimitiveKind::Blur,
        vertex_source: VertexSource::PerInstance,
        attributes: BLUR_ATTRS,
        instance_attributes: &[],
        uniforms: UNIFORMS,
        varyings: VARYINGS,
        texture_count: 1,
        bindings: None,
        vertex_body: BLUR_VERTEX_BODY,
        helpers: "",
        fragment_body: BLUR_FRAGMENT_BODY,
    }
}

/// The per-instance fields of [`color_transform_ir`], all its instance schema needs.
pub(crate) static COLOR_TRANSFORM_ATTRS: &[IrField] = &[
    IrField::new("rect_pos", IrType::F32X2),
    IrField::new("rect_size", IrType::F32X2),
    IrField::new("uv_pos", IrType::F32X2),
    IrField::new("uv_size", IrType::F32X2),
    IrField::new("row0", IrType::F32X4),
    IrField::new("row1", IrType::F32X4),
    IrField::new("row2", IrType::F32X4),
    IrField::new("row3", IrType::F32X4),
    IrField::new("offset", IrType::F32X4),
    IrField::new("gamma", IrType::F32),
];

/// Fused color-effect built-in: one quad sampling a source texture and mapping
/// each texel through an affine color matrix plus an optional gamma. Per-instance
/// data, uniforms at buffer 0, one texture.
///
/// The whole point is that a *run* of color effects (brightness, contrast,
/// saturation, hue rotation, …) multiplies down to one 4×5 matrix, so this single
/// pass realizes as many effects as the math can merge; the fragment stage never
/// sees how many effects it stands for. `row0..row3` are the output rows over
/// `(r, g, b, a)`, `offset` is the matrix's fifth (constant) column, and `gamma`
/// is the one stage matrices cannot express.
pub fn color_transform_ir() -> ShaderIr {
    static UNIFORMS: &[IrField] = VIEW_UNIFORMS;
    static VARYINGS: &[Varying] = &[
        Varying::new("position", IrType::F32X4, " [[position]]", ""),
        Varying::new("uv", IrType::F32X2, "", ""),
        Varying::new("row0", IrType::F32X4, "", "red row over (r, g, b, a)"),
        Varying::new("row1", IrType::F32X4, "", "green row"),
        Varying::new("row2", IrType::F32X4, "", "blue row"),
        Varying::new("row3", IrType::F32X4, "", "alpha row"),
        Varying::new("offset", IrType::F32X4, "", "constant column per channel"),
        Varying::new("gamma", IrType::F32, "", "post-matrix RGB exponent"),
    ];
    ShaderIr {
        kind: PrimitiveKind::ColorTransform,
        vertex_source: VertexSource::PerInstance,
        attributes: COLOR_TRANSFORM_ATTRS,
        instance_attributes: &[],
        uniforms: UNIFORMS,
        varyings: VARYINGS,
        texture_count: 1,
        bindings: None,
        vertex_body: COLOR_TRANSFORM_VERTEX_BODY,
        helpers: "",
        fragment_body: COLOR_TRANSFORM_FRAGMENT_BODY,
    }
}

/// The per-instance fields of [`layer_filter_ir`], all its instance schema needs.
pub(crate) static LAYER_FILTER_ATTRS: &[IrField] = &[
    IrField::new("rect_pos", IrType::F32X2),
    IrField::new("rect_size", IrType::F32X2),
    IrField::new("uv_pos", IrType::F32X2),
    IrField::new("uv_size", IrType::F32X2),
    IrField::new("kind", IrType::U32),
    IrField::new("octaves", IrType::U32),
    IrField::new("flags", IrType::U32),
    IrField::new("noise_x", IrType::F32X3),
    IrField::new("noise_y", IrType::F32X3),
    IrField::new("frequency", IrType::F32X2),
    IrField::new("stitch", IrType::F32X4),
    IrField::new("displace", IrType::F32X4),
    IrField::new("taps", IrType::F32X3),
];

/// Layer-filter built-in: one full-target quad over an offscreen layer's
/// content, run between its render and its blur. Per-instance data, uniforms
/// at buffer 0, two textures: the content at slot 0 and the filter's own
/// table at slot 1 (the per-channel curves of a lookup, the lattice of a
/// noise, the content again for a morphology).
///
/// `kind` picks the filter: `0` a per-channel lookup, `1`/`2` one axis of an
/// erosion/dilation (`taps` the per-tap uv and the taps each side), `3`
/// Perlin turbulence (the content's alpha its coverage), `4` the content
/// displaced by turbulence (`displace` the texels one noise unit moves).
/// `noise_x`/`noise_y` take a target texel to the noise's space; `stitch`
/// holds the first octave's tile width, height and wrap in lattice cells.
/// `flags`: bit 0 fractal noise, bit 1 stitched, bit 2 the noise is sRGB, bit
/// 3 the lookup or the displacement reads in sRGB, bits 8..10 and 10..12 the
/// channels a displacement reads.
pub fn layer_filter_ir() -> ShaderIr {
    static UNIFORMS: &[IrField] = VIEW_UNIFORMS;
    static VARYINGS: &[Varying] = &[
        Varying::new("position", IrType::F32X4, " [[position]]", ""),
        Varying::new("uv", IrType::F32X2, "", "content uv"),
        Varying::new("texel", IrType::F32X2, "", "target texel"),
        Varying::new("noise_at", IrType::F32X2, "", "point in the noise's space"),
        Varying::new("kind", IrType::U32, " [[flat]]", "which filter"),
        Varying::new("octaves", IrType::U32, " [[flat]]", "noise octaves"),
        Varying::new("flags", IrType::U32, " [[flat]]", "noise and space flags"),
        Varying::new("texel_uv", IrType::F32X4, "", "uv origin, uv per texel"),
        Varying::new("frequency", IrType::F32X2, "", "noise base frequency"),
        Varying::new("stitch", IrType::F32X4, "", "tile width, height, wrap"),
        Varying::new("displace", IrType::F32X4, "", "texels per noise unit"),
        Varying::new("taps", IrType::F32X3, "", "tap uv step, taps"),
        Varying::new("extent", IrType::F32X2, "", "target texels written"),
    ];
    ShaderIr {
        kind: PrimitiveKind::LayerFilter,
        vertex_source: VertexSource::PerInstance,
        attributes: LAYER_FILTER_ATTRS,
        instance_attributes: &[],
        uniforms: UNIFORMS,
        varyings: VARYINGS,
        texture_count: 2,
        bindings: None,
        vertex_body: LAYER_FILTER_VERTEX_BODY,
        helpers: LAYER_FILTER_HELPERS,
        fragment_body: LAYER_FILTER_FRAGMENT_BODY,
    }
}

/// The per-instance fields of [`output_encode_ir`], all its instance schema needs.
pub(crate) static OUTPUT_ENCODE_ATTRS: &[IrField] = &[
    IrField::new("rect_pos", IrType::F32X2),
    IrField::new("rect_size", IrType::F32X2),
    IrField::new("uv_pos", IrType::F32X2),
    IrField::new("uv_size", IrType::F32X2),
    IrField::new("dither", IrType::F32),
    IrField::new("encode", IrType::F32),
    IrField::new("gain", IrType::F32),
];

/// Output-encode built-in: the last pass of a frame drawn into a working
/// target. One quad samples the working target, whose texels are
/// premultiplied linear light. With `encode` at `1` (a surface whose format
/// cannot encode: a unorm window, an `Rgb565Unorm` panel) it writes them
/// through the sRGB transfer function, the encode the surface itself would
/// otherwise have done, and an ordered dither of `dither` (one output step,
/// `0` = none) keeps a narrow panel's ramps from banding. With `encode` at
/// `0` it writes them as sampled, into a surface that encodes itself: the
/// copy of a frame kept for a drawable that comes back with nothing.
pub fn output_encode_ir() -> ShaderIr {
    static UNIFORMS: &[IrField] = VIEW_UNIFORMS;
    static VARYINGS: &[Varying] = &[
        Varying::new("position", IrType::F32X4, " [[position]]", ""),
        Varying::new("uv", IrType::F32X2, "", ""),
        Varying::new("local", IrType::F32X2, "", "pixel-space sample position"),
        Varying::new("dither", IrType::F32, "", "one output step, 0 = none"),
        Varying::new(
            "encode",
            IrType::F32,
            "",
            "1 = sRGB transfer, 2 = extended sRGB, 0 = as sampled",
        ),
        Varying::new(
            "gain",
            IrType::F32,
            " [[flat]]",
            "what linear light is scaled by into the surface",
        ),
    ];
    ShaderIr {
        kind: PrimitiveKind::OutputEncode,
        vertex_source: VertexSource::PerInstance,
        attributes: OUTPUT_ENCODE_ATTRS,
        instance_attributes: &[],
        uniforms: UNIFORMS,
        varyings: VARYINGS,
        texture_count: 1,
        bindings: None,
        vertex_body: OUTPUT_ENCODE_VERTEX_BODY,
        helpers: OUTPUT_ENCODE_HELPERS,
        fragment_body: OUTPUT_ENCODE_FRAGMENT_BODY,
    }
}

/// The per-instance fields of [`advanced_blend_ir`], all its instance schema needs.
pub(crate) static ADVANCED_BLEND_ATTRS: &[IrField] = &[
    IrField::new("rect_pos", IrType::F32X2),
    IrField::new("rect_size", IrType::F32X2),
    IrField::new("uv_pos", IrType::F32X2),
    IrField::new("uv_size", IrType::F32X2),
    IrField::new("dst_uv_pos", IrType::F32X2),
    IrField::new("dst_uv_size", IrType::F32X2),
    IrField::new("mode", IrType::U32),
    IrField::new("opacity", IrType::F32),
    IrField::new("light", IrType::F32X4),
    IrField::new("dark", IrType::F32X4),
    IrField::new("red", IrType::F32X4),
    IrField::new("green", IrType::F32X4),
    IrField::new("blue", IrType::F32X4),
    IrField::new("adapt", IrType::F32X4),
    IrField::new("glass", IrType::F32X4),
    IrField::new("tone", IrType::F32X4),
];

/// Advanced-blend built-in: the isolated composite of a layer that asked for a
/// blend mode the fixed-function stage cannot express. Per-instance data,
/// uniforms at buffer 0, **two** textures — the isolated layer (source) at slot 0
/// and a bounded snapshot of what is behind it (destination) at slot 1.
///
/// The whole blend is evaluated in the fragment stage and written with
/// `BlendMode::Replace`, so the destination is read exactly once and mixed in
/// exactly once. `mode` is the blend discriminant (the render crate's `Blend`
/// ABI): `0..=12` are the Porter-Duff separable-coverage modes, `13..=23` the
/// W3C separable artistic ones, `24..=27` the non-separable HSL ones.
pub fn advanced_blend_ir() -> ShaderIr {
    static UNIFORMS: &[IrField] = VIEW_UNIFORMS;
    static VARYINGS: &[Varying] = &[
        Varying::new("position", IrType::F32X4, " [[position]]", ""),
        Varying::new("uv", IrType::F32X2, "", "source (isolated layer) uv"),
        Varying::new("dst_uv", IrType::F32X2, "", "destination (snapshot) uv"),
        Varying::new(
            "dst_rect",
            IrType::F32X4,
            " [[flat]]",
            "the snapshot's sub-rect",
        ),
        Varying::new("light", IrType::F32X4, " [[flat]]", "ink over dark"),
        Varying::new("dark", IrType::F32X4, " [[flat]]", "ink over light"),
        Varying::new(
            "red",
            IrType::F32X4,
            " [[flat]]",
            "the glass under ink: over straight rgb, +",
        ),
        Varying::new("green", IrType::F32X4, " [[flat]]", ""),
        Varying::new("blue", IrType::F32X4, " [[flat]]", ""),
        Varying::new(
            "adapt",
            IrType::F32X4,
            " [[flat]]",
            "its adaptive tint, straight; a 0 = none",
        ),
        Varying::new(
            "glass",
            IrType::F32X4,
            " [[flat]]",
            "its window in the capture",
        ),
        Varying::new(
            "tone",
            IrType::F32X4,
            " [[flat]]",
            "its gamma, luminosity, luminance, opacity",
        ),
        Varying::new(
            "mode",
            IrType::U32,
            " [[flat]]",
            "0..12 Porter-Duff 13..23 separable 24..27 HSL 28 ink",
        ),
        Varying::new("opacity", IrType::F32, "", "layer opacity, folded into src"),
    ];
    ShaderIr {
        kind: PrimitiveKind::AdvancedBlend,
        vertex_source: VertexSource::PerInstance,
        attributes: ADVANCED_BLEND_ATTRS,
        instance_attributes: &[],
        uniforms: UNIFORMS,
        varyings: VARYINGS,
        texture_count: 2,
        bindings: None,
        vertex_body: ADVANCED_BLEND_VERTEX_BODY,
        helpers: ADVANCED_BLEND_HELPERS,
        fragment_body: ADVANCED_BLEND_FRAGMENT_BODY,
    }
}

/// The per-instance fields of [`projected_ir`], all its instance schema needs.
pub(crate) static PROJECTED_ATTRS: &[IrField] = &[
    IrField::new("rect_pos", IrType::F32X2),
    IrField::new("rect_size", IrType::F32X2),
    IrField::new("uv_pos", IrType::F32X2),
    IrField::new("uv_size", IrType::F32X2),
    IrField::new("hx", IrType::F32X3),
    IrField::new("hy", IrType::F32X3),
    IrField::new("ho", IrType::F32X3),
    IrField::new("mask_pos", IrType::F32X2),
    IrField::new("mask_size", IrType::F32X2),
    IrField::new("mask_radius", IrType::F32X4),
    IrField::new("mask_shape", IrType::F32),
    IrField::new("opacity", IrType::F32),
    IrField::new("pad", IrType::F32),
];

/// Projected-composite built-in: an offscreen layer composited through a
/// homography, the plane it drew seen in perspective. Per-instance data,
/// uniforms at buffer 0, one texture (the layer).
///
/// The vertex stage takes each corner of the layer's box, grown by `pad`
/// units so its antialiased edge has room, through the homography `hx`, `hy`,
/// `ho` (the images of the x axis, the y axis and the origin) and hands the
/// rasterizer its homogeneous `w`: every varying then interpolates
/// perspective-correct, exactly, with no subdivision. The fragment stage
/// samples the layer at that point, clamped half a texel inside what it drew,
/// and covers it by the box and its rounded mask, the distance to their edge
/// over its screen-space slope: an edge one device pixel soft however the
/// plane is turned.
pub fn projected_ir() -> ShaderIr {
    static UNIFORMS: &[IrField] = VIEW_UNIFORMS;
    static VARYINGS: &[Varying] = &[
        Varying::new("position", IrType::F32X4, " [[position]]", ""),
        Varying::new("uv", IrType::F32X2, "", "layer uv, perspective-correct"),
        Varying::new("local", IrType::F32X2, "", "point on the unturned plane"),
        Varying::new("uv_bounds", IrType::F32X4, "", "uv the layer drew"),
        Varying::new("rect", IrType::F32X4, "", "box center, half extent"),
        Varying::new("mask", IrType::F32X4, "", "mask center, half extent"),
        Varying::new("mask_radius", IrType::F32X4, "", "lt, rt, rb, lb"),
        Varying::new(
            "mask_shape",
            IrType::F32,
            " [[flat]]",
            "the mask's corner shape",
        ),
        Varying::new("opacity", IrType::F32, "", "layer opacity"),
    ];
    ShaderIr {
        kind: PrimitiveKind::Projected,
        vertex_source: VertexSource::PerInstance,
        attributes: PROJECTED_ATTRS,
        instance_attributes: &[],
        uniforms: UNIFORMS,
        varyings: VARYINGS,
        texture_count: 1,
        bindings: None,
        vertex_body: PROJECTED_VERTEX_BODY,
        helpers: PROJECTED_HELPERS,
        fragment_body: PROJECTED_FRAGMENT_BODY,
    }
}

/// The per-instance fields of [`material_ir`], all its instance schema needs.
pub(crate) static MATERIAL_ATTRS: &[IrField] = &[
    IrField::new("rect", IrType::F32X4),
    IrField::new("uv", IrType::F32X4),
    IrField::new("red", IrType::F32X4),
    IrField::new("green", IrType::F32X4),
    IrField::new("blue", IrType::F32X4),
    IrField::new("radius", IrType::F32X4),
    IrField::new("lens", IrType::F32X4),
    IrField::new("glint", IrType::F32X4),
    IrField::new("tone", IrType::F32X4),
    IrField::new("adapt", IrType::F32X4),
    IrField::new("glow", IrType::F32X4),
    IrField::new("shapes01", IrType::U32X4),
    IrField::new("shapes23", IrType::U32X4),
    IrField::new("outline", IrType::F32X2),
];

/// Material-composite built-in: the one draw a frosted surface costs.
///
/// A frosted panel is `backdrop → blur → saturation/tint → optional noise →
/// material mask → border/highlight`. The first two stages are passes that
/// already exist (the backdrop capture and its blur ladder), and the last is an
/// ordinary analytic rounded-rect drawn over this one. Everything between fuses
/// into this single fragment, so a panel adds no pass, no target and no capture
/// beyond what a plain blurred-backdrop layer already needed:
///
/// - the tint is the color rows (`red`, `green`, `blue`: coefficients over the
///   straight color plus a constant) and gamma of the fused color op, so
///   saturation/tint/brightness cost nothing extra here; it leaves alpha alone;
/// - the noise is a grain amplitude over a hash of the *integer device pixel*, so
///   a static screen renders byte-identically every frame (no time input);
/// - `radius` is the panel's per-corner mask, evaluated as a signed distance like
///   every other analytic shape, so the glass has real antialiased corners
///   instead of a rectangular cut — or, when shapes melt, each shape's radius;
///   `outline` gives the corners' shape, so glass rounds as the box it lies on;
/// - the melted shapes ride as 16-bit fractions of the rect, two to a `uint4`,
///   a shape with no extent none, and `outline` how near they blend;
/// - the opacity scales the whole result last.
///
/// Fourteen attributes and fourteen varyings, inside every backend's floor
/// (GLES and WebGPU: sixteen attributes, fifteen varyings of sixty floats).
/// Per-instance data, uniforms at buffer 0, one texture (the blurred backdrop).
pub fn material_ir() -> ShaderIr {
    static UNIFORMS: &[IrField] = VIEW_UNIFORMS;
    static VARYINGS: &[Varying] = &[
        Varying::new("position", IrType::F32X4, " [[position]]", ""),
        Varying::new(
            "at",
            IrType::F32X4,
            "",
            "from the center, then in the instance's space",
        ),
        Varying::new(
            "uv_map",
            IrType::F32X4,
            " [[flat]]",
            "backdrop uv at the center, per point",
        ),
        Varying::new(
            "frame",
            IrType::F32X4,
            " [[flat]]",
            "half extents, corner shape, blend",
        ),
        Varying::new("radius", IrType::F32X4, " [[flat]]", "lt, rt, rb, lb"),
        Varying::new("red", IrType::F32X4, " [[flat]]", "over straight rgb, +"),
        Varying::new("green", IrType::F32X4, " [[flat]]", ""),
        Varying::new("blue", IrType::F32X4, " [[flat]]", ""),
        Varying::new(
            "lens",
            IrType::F32X4,
            " [[flat]]",
            "refraction pt, bevel pt, dispersion, gamma",
        ),
        Varying::new(
            "glint",
            IrType::F32X4,
            " [[flat]]",
            "light direction, strength, line width pt",
        ),
        Varying::new(
            "tone",
            IrType::F32X4,
            " [[flat]]",
            "luminosity, its luminance, noise, opacity",
        ),
        Varying::new(
            "adapt",
            IrType::F32X4,
            " [[flat]]",
            "adaptive tint, straight; a 0 = none",
        ),
        Varying::new(
            "glow",
            IrType::F32X4,
            " [[flat]]",
            "press glow: at (from the center), reach, strength",
        ),
        Varying::new("shapes01", IrType::U32X4, " [[flat]]", "melted shapes"),
        Varying::new("shapes23", IrType::U32X4, " [[flat]]", ""),
    ];
    ShaderIr {
        kind: PrimitiveKind::Material,
        vertex_source: VertexSource::PerInstance,
        attributes: MATERIAL_ATTRS,
        instance_attributes: &[],
        uniforms: UNIFORMS,
        varyings: VARYINGS,
        texture_count: 1,
        bindings: None,
        vertex_body: MATERIAL_VERTEX_BODY,
        helpers: MATERIAL_HELPERS,
        fragment_body: MATERIAL_FRAGMENT_BODY,
    }
}

/// The per-instance fields of [`glyphrun_ir`], all its instance schema needs.
pub(crate) static GLYPHRUN_ATTRS: &[IrField] = &[
    IrField::new("rect_pos", IrType::F32X2),
    IrField::new("rect_size", IrType::F32X2),
    IrField::new("uv_pos", IrType::F32X2),
    IrField::new("uv_size", IrType::F32X2),
    IrField::new("color", IrType::F32X4),
    IrField::new("turn", IrType::F32X2),
    IrField::new("grow", IrType::F32),
];

/// Glyph-run built-in: the image contract sampling a single-channel A8 coverage
/// atlas. The fragment reads the texel's coverage directly and modulates the
/// run color by it — no signed-distance decode.
pub fn glyphrun_ir() -> ShaderIr {
    static UNIFORMS: &[IrField] = VIEW_UNIFORMS;
    static VARYINGS: &[Varying] = &[
        Varying::new("position", IrType::F32X4, " [[position]]", ""),
        Varying::new("uv", IrType::F32X2, "", ""),
        Varying::new("color", IrType::F32X4, "", ""),
    ];
    ShaderIr {
        kind: PrimitiveKind::GlyphRun,
        vertex_source: VertexSource::PerInstance,
        attributes: GLYPHRUN_ATTRS,
        instance_attributes: &[],
        uniforms: UNIFORMS,
        varyings: VARYINGS,
        texture_count: 1,
        bindings: None,
        vertex_body: GLYPHRUN_VERTEX_BODY,
        helpers: INK_HELPERS,
        fragment_body: GLYPHRUN_FRAGMENT_BODY,
    }
}

/// The per-instance fields of [`mtsdf_ir`], all its instance schema needs.
pub(crate) static MTSDF_ATTRS: &[IrField] = &[
    IrField::new("rect_pos", IrType::F32X2),
    IrField::new("rect_size", IrType::F32X2),
    IrField::new("uv_pos", IrType::F32X2),
    IrField::new("uv_size", IrType::F32X2),
    IrField::new("color", IrType::F32X4),
    IrField::new("turn", IrType::F32X2),
    IrField::new("grow", IrType::F32),
];

/// MTSDF built-in: the scalable text lane. Same instance ABI as the glyph-run
/// built-in — the same atlas quad, the same run color — but the atlas holds a
/// multi-channel signed distance field instead of coverage, so one field stays
/// sharp across its whole quality window instead of one fixed size.
///
/// Distinct from the coverage lane rather than a variant of it: the fragment
/// decode is different work, and a field glyph and a coverage glyph live in
/// different atlases. Viso 1.0 has no third, single-channel lane.
pub fn mtsdf_ir() -> ShaderIr {
    static UNIFORMS: &[IrField] = VIEW_UNIFORMS;
    static VARYINGS: &[Varying] = &[
        Varying::new("position", IrType::F32X4, " [[position]]", ""),
        Varying::new("uv", IrType::F32X2, "", ""),
        Varying::new("color", IrType::F32X4, "", ""),
        Varying::new("grow", IrType::F32, " [[flat]]", ""),
    ];
    ShaderIr {
        kind: PrimitiveKind::Mtsdf,
        vertex_source: VertexSource::PerInstance,
        attributes: MTSDF_ATTRS,
        instance_attributes: &[],
        uniforms: UNIFORMS,
        varyings: VARYINGS,
        texture_count: 1,
        bindings: None,
        vertex_body: MTSDF_VERTEX_BODY,
        helpers: INK_HELPERS,
        fragment_body: MTSDF_FRAGMENT_BODY,
    }
}

/// The per-instance fields of [`curves_ir`], all its instance schema needs.
pub(crate) static CURVES_ATTRS: &[IrField] = &[
    IrField::new("rect_pos", IrType::F32X2),
    IrField::new("rect_size", IrType::F32X2),
    IrField::new("uv_pos", IrType::F32X2),
    IrField::new("uv_size", IrType::F32X2),
    IrField::new("color", IrType::F32X4),
    IrField::new("turn", IrType::F32X2),
    IrField::new("grow", IrType::F32),
];

/// Curve built-in: the lane for type too large for any distance field. The
/// same instance ABI as the field lane, but the texture holds each glyph's
/// quadratic curves ([`viso_gpu_abi::glyph_curves`]) and the fragment reads
/// its exact coverage from them: `uv_pos` names the glyph's block (its first
/// row) and the margin the quad reaches past the glyph's box, `uv_size` is
/// unused.
pub fn curves_ir() -> ShaderIr {
    static UNIFORMS: &[IrField] = VIEW_UNIFORMS;
    static VARYINGS: &[Varying] = &[
        Varying::new("position", IrType::F32X4, " [[position]]", ""),
        Varying::new("uv", IrType::F32X2, "", ""),
        Varying::new("block", IrType::F32, "", ""),
        Varying::new("color", IrType::F32X4, "", ""),
    ];
    ShaderIr {
        kind: PrimitiveKind::GlyphCurves,
        vertex_source: VertexSource::PerInstance,
        attributes: CURVES_ATTRS,
        instance_attributes: &[],
        uniforms: UNIFORMS,
        varyings: VARYINGS,
        texture_count: 1,
        bindings: None,
        vertex_body: CURVES_VERTEX_BODY,
        helpers: CURVES_HELPERS,
        fragment_body: CURVES_FRAGMENT_BODY,
    }
}

/// The per-instance fields of [`mesh_ir`], all its instance schema needs.
pub(crate) static MESH_ATTRS: &[IrField] = &[
    IrField::new("pos", IrType::F32X2),
    IrField::new("color", IrType::F32X4),
    IrField::new("edge", IrType::F32),
    IrField::new("extrude", IrType::F32X2),
];

/// General mesh built-in (shared by Path and Mesh): a real per-vertex buffer at
/// index 0, uniforms at index 1, no instance buffer, no texture.
pub fn mesh_ir() -> ShaderIr {
    static UNIFORMS: &[IrField] = VIEW_UNIFORMS;
    static VARYINGS: &[Varying] = &[
        Varying::new("position", IrType::F32X4, " [[position]]", ""),
        Varying::new("color", IrType::F32X4, "", ""),
        Varying::new("edge", IrType::F32, "", ""),
    ];
    ShaderIr {
        kind: PrimitiveKind::Mesh,
        vertex_source: VertexSource::PerVertex,
        attributes: MESH_ATTRS,
        instance_attributes: &[],
        uniforms: UNIFORMS,
        varyings: VARYINGS,
        texture_count: 0,
        bindings: None,
        vertex_body: MESH_VERTEX_BODY,
        helpers: MESH_HELPERS,
        fragment_body: MESH_FRAGMENT_BODY,
    }
}

/// The per-instance fields of [`paint_mesh_ir`], all its instance schema needs.
pub(crate) static PAINT_MESH_ATTRS: &[IrField] = &[
    IrField::new("pos", IrType::F32X2),
    IrField::new("edge", IrType::F32),
    IrField::new("extrude", IrType::F32X2),
    IrField::new("ramp", IrType::F32X2),
    IrField::new("conic", IrType::F32X2),
    IrField::new("lut_v", IrType::F32),
    IrField::new("alpha", IrType::F32),
    IrField::new("mode", IrType::U32),
];

/// Painted-mesh built-in: a path's tessellation painted with a gradient. A
/// real per-vertex buffer at index 0, uniforms at index 1, no instance
/// buffer, the ramp's LUT atlas as its texture.
///
/// Each vertex carries where it lies in its ramp, which is an affine map of
/// its position and so interpolates exactly: a linear ramp's parameter, a
/// radial ramp's place in its end circle's frame, a sweep's offset from its
/// center. With it come the ramp's constants: the start circle (`conic`, a
/// sweep's start angle in `x`), the LUT row, the alpha the ramp is scaled
/// by, and `mode` (kind, extend, then how the target stores color, a byte
/// each).
pub fn paint_mesh_ir() -> ShaderIr {
    static UNIFORMS: &[IrField] = VIEW_UNIFORMS;
    static VARYINGS: &[Varying] = &[
        Varying::new("position", IrType::F32X4, " [[position]]", ""),
        Varying::new("edge", IrType::F32, "", ""),
        Varying::new(
            "ramp",
            IrType::F32X2,
            "",
            "where the sample lies in the ramp",
        ),
        Varying::new(
            "conic",
            IrType::F32X2,
            " [[flat]]",
            "start circle / start angle",
        ),
        Varying::new("lut_v", IrType::F32, " [[flat]]", "LUT row"),
        Varying::new("alpha", IrType::F32, " [[flat]]", ""),
        Varying::new("mode", IrType::U32, " [[flat]]", "kind, extend, store"),
    ];
    ShaderIr {
        kind: PrimitiveKind::PaintMesh,
        vertex_source: VertexSource::PerVertex,
        attributes: PAINT_MESH_ATTRS,
        instance_attributes: &[],
        uniforms: UNIFORMS,
        varyings: VARYINGS,
        texture_count: 1,
        bindings: None,
        vertex_body: PAINT_MESH_VERTEX_BODY,
        helpers: PAINT_MESH_HELPERS,
        fragment_body: PAINT_MESH_FRAGMENT_BODY,
    }
}

/// The per-instance fields of [`line_mesh_ir`], all its instance schema needs.
pub(crate) static LINE_MESH_ATTRS: &[IrField] = &[
    IrField::new("pos", IrType::U32),
    IrField::new("extrude", IrType::U32),
    IrField::new("color", IrType::U32),
    IrField::new("dist", IrType::F32),
    IrField::new("shape", IrType::U32),
    IrField::new("dash", IrType::U32),
];

/// Stroked-line built-in: a triangle strip of packed per-vertex records at
/// buffer index 0, uniforms at index 1, no instances, no texture.
///
/// A record is six words: the position as two unorm16 in the draw's frame
/// (the uniform place maps it out), the screen extrusion in points as two
/// halves, the straight color as sRGB bytes, the distance along the line in
/// pattern units, the half width and the signed offset across the line in
/// points as two halves (a negative half width rounds the dash ends), and
/// the dash pattern as four bytes of dash, gap, dash, gap in quarter units
/// (zero for a solid line). The fragment antialiases the line's sides from
/// the offset across it and its dash ends from the distance along it.
pub fn line_mesh_ir() -> ShaderIr {
    static UNIFORMS: &[IrField] = VIEW_UNIFORMS;
    static VARYINGS: &[Varying] = &[
        Varying::new("position", IrType::F32X4, " [[position]]", ""),
        Varying::new("color", IrType::F32X4, "", "straight linear color"),
        Varying::new("dist", IrType::F32, "", "along the line, pattern units"),
        Varying::new("across", IrType::F32, "", "offset across the line, points"),
        Varying::new(
            "half_width",
            IrType::F32,
            " [[flat]]",
            "points; negative rounds the dash ends",
        ),
        Varying::new("dash", IrType::U32, " [[flat]]", "dash, gap, dash, gap"),
    ];
    ShaderIr {
        kind: PrimitiveKind::LineMesh,
        vertex_source: VertexSource::PerVertex,
        attributes: LINE_MESH_ATTRS,
        instance_attributes: &[],
        uniforms: UNIFORMS,
        varyings: VARYINGS,
        texture_count: 0,
        bindings: None,
        vertex_body: LINE_MESH_VERTEX_BODY,
        helpers: LINE_MESH_HELPERS,
        fragment_body: LINE_MESH_FRAGMENT_BODY,
    }
}

/// The per-instance fields of [`analytic_rrect_ir`], all its instance schema needs.
pub(crate) static ANALYTIC_RRECT_ATTRS: &[IrField] = &[
    IrField::new("rect_pos", IrType::F32X2),
    IrField::new("rect_size", IrType::F32X2),
    IrField::new("color", IrType::F32X4),
    IrField::new("radius", IrType::F32X4),
    IrField::new("border_width", IrType::F32),
    IrField::new("border_color", IrType::F32X4),
    IrField::new("shape", IrType::F32),
];

/// Analytic rounded-rectangle built-in: an axis-aligned rectangle with an
/// independent corner radius per corner (`radius[4]`, ordered left-top,
/// right-top, right-bottom, left-bottom) and an optional inner/outer
/// antialiased border. Per-instance data, uniforms at buffer 0.
///
/// The single scalar-radius Quad built-in cannot express per-corner radii, so
/// this is a distinct family with its own `packed_float4 radius` instance field.
pub fn analytic_rrect_ir() -> ShaderIr {
    static UNIFORMS: &[IrField] = VIEW_UNIFORMS;
    static VARYINGS: &[Varying] = &[
        Varying::new("position", IrType::F32X4, " [[position]]", ""),
        Varying::new(
            "local",
            IrType::F32X2,
            "",
            "pixel-space position relative to the padded rect",
        ),
        Varying::new(
            "half_size",
            IrType::F32X2,
            "",
            "half extents of the rect (pixels)",
        ),
        Varying::new("center", IrType::F32X2, "", "rect center (pixels)"),
        Varying::new(
            "radius",
            IrType::F32X4,
            "",
            "per-corner radius: lt, rt, rb, lb",
        ),
        Varying::new("border_width", IrType::F32, "", ""),
        Varying::new("color", IrType::F32X4, "", ""),
        Varying::new("border_color", IrType::F32X4, "", ""),
        Varying::new("shape", IrType::F32, " [[flat]]", "the corners' shape"),
    ];
    ShaderIr {
        kind: PrimitiveKind::AnalyticRRect,
        vertex_source: VertexSource::PerInstance,
        attributes: ANALYTIC_RRECT_ATTRS,
        instance_attributes: &[],
        uniforms: UNIFORMS,
        varyings: VARYINGS,
        texture_count: 0,
        bindings: None,
        vertex_body: ANALYTIC_RRECT_VERTEX_BODY,
        helpers: ANALYTIC_RRECT_HELPERS,
        fragment_body: ANALYTIC_RRECT_FRAGMENT_BODY,
    }
}

/// The per-instance fields of [`analytic_shadow_ir`], all its instance schema needs.
pub(crate) static ANALYTIC_SHADOW_ATTRS: &[IrField] = &[
    IrField::new("rect_pos", IrType::F32X2),
    IrField::new("rect_size", IrType::F32X2),
    IrField::new("color", IrType::F32X4),
    IrField::new("radius", IrType::F32X4),
    IrField::new("offset", IrType::F32X2),
    IrField::new("sigma", IrType::F32),
    IrField::new("spread", IrType::F32),
    IrField::new("shape", IrType::U32),
    IrField::new("inner", IrType::U32),
];

/// Analytic shadow fast lane: a soft drop shadow for
/// the analytic shape families — rounded box, ellipse/circle, capsule — drawn as
/// one expanded instance quad whose coverage is a closed-form Gaussian ramp over
/// the shape's signed distance. It is deliberately *not* the mask/blur/composite
/// path: a simple shadow allocates no offscreen layer, blurs no texture, and adds
/// one instanced draw under the shape.
///
/// The instance carries the source rect, a `radius` (`packed_float4`, per corner
/// for the rounded-box case), the shadow `color`, the `offset` in pixels, the blur
/// `sigma`, the `spread` (positive grows the silhouette, negative shrinks it), and
/// a `shape` selector (0 = rounded box, 1 = ellipse, 2 = capsule). The vertex
/// stage expands the quad by `3*sigma + spread + max(|offset|)` past the rect so
/// the whole blurred, offset, spread footprint is inside the draw. The fragment
/// insets the half-extents by `spread`, shifts the sample by `-offset`, evaluates
/// the selected SDF, and maps the distance through a Gaussian integral so the edge
/// softens over `~sigma`; a near-zero `sigma` falls back to the device-pixel AA
/// ramp so a spread-only shadow stays crisp.
pub fn analytic_shadow_ir() -> ShaderIr {
    static UNIFORMS: &[IrField] = VIEW_UNIFORMS;
    static VARYINGS: &[Varying] = &[
        Varying::new("position", IrType::F32X4, " [[position]]", ""),
        Varying::new(
            "local",
            IrType::F32X2,
            "",
            "pixel-space position relative to the padded rect",
        ),
        Varying::new(
            "half_size",
            IrType::F32X2,
            "",
            "half extents of the source rect (pixels)",
        ),
        Varying::new("center", IrType::F32X2, "", "source rect center (pixels)"),
        Varying::new(
            "radius",
            IrType::F32X4,
            "",
            "per-corner radius: lt, rt, rb, lb",
        ),
        Varying::new("offset", IrType::F32X2, "", "shadow offset (pixels)"),
        Varying::new("sigma", IrType::F32, "", "blur standard deviation (pixels)"),
        Varying::new("spread", IrType::F32, "", "silhouette grow/shrink (pixels)"),
        Varying::new(
            "shape",
            IrType::U32,
            " [[flat]]",
            "0=rounded box 1=ellipse 2=capsule",
        ),
        Varying::new(
            "inner",
            IrType::U32,
            " [[flat]]",
            "0=outer drop shadow 1=inner shadow",
        ),
        Varying::new("color", IrType::F32X4, "", ""),
    ];
    ShaderIr {
        kind: PrimitiveKind::AnalyticShadow,
        vertex_source: VertexSource::PerInstance,
        attributes: ANALYTIC_SHADOW_ATTRS,
        instance_attributes: &[],
        uniforms: UNIFORMS,
        varyings: VARYINGS,
        texture_count: 0,
        bindings: None,
        vertex_body: ANALYTIC_SHADOW_VERTEX_BODY,
        helpers: ANALYTIC_SHADOW_HELPERS,
        fragment_body: ANALYTIC_SHADOW_FRAGMENT_BODY,
    }
}

/// The per-instance fields of [`analytic_ellipse_ir`], all its instance schema needs.
pub(crate) static ANALYTIC_ELLIPSE_ATTRS: &[IrField] = &[
    IrField::new("rect_pos", IrType::F32X2),
    IrField::new("rect_size", IrType::F32X2),
    IrField::new("color", IrType::F32X4),
    IrField::new("border_width", IrType::F32),
    IrField::new("border_color", IrType::F32X4),
];

/// Analytic ellipse built-in: a scaled-circle SDF filling the rect's inscribed
/// ellipse (equal axes give a circle), with an optional inner/outer antialiased
/// border. Per-instance data, uniforms at buffer 0. The ellipse radii are the
/// rect's half-extents, so no radius instance field is needed.
pub fn analytic_ellipse_ir() -> ShaderIr {
    static UNIFORMS: &[IrField] = VIEW_UNIFORMS;
    static VARYINGS: &[Varying] = &[
        Varying::new("position", IrType::F32X4, " [[position]]", ""),
        Varying::new(
            "local",
            IrType::F32X2,
            "",
            "pixel-space position relative to the padded rect",
        ),
        Varying::new(
            "half_size",
            IrType::F32X2,
            "",
            "ellipse radii = half extents (pixels)",
        ),
        Varying::new("center", IrType::F32X2, "", "ellipse center (pixels)"),
        Varying::new("border_width", IrType::F32, "", ""),
        Varying::new("color", IrType::F32X4, "", ""),
        Varying::new("border_color", IrType::F32X4, "", ""),
    ];
    ShaderIr {
        kind: PrimitiveKind::AnalyticEllipse,
        vertex_source: VertexSource::PerInstance,
        attributes: ANALYTIC_ELLIPSE_ATTRS,
        instance_attributes: &[],
        uniforms: UNIFORMS,
        varyings: VARYINGS,
        texture_count: 0,
        bindings: None,
        vertex_body: ANALYTIC_ELLIPSE_VERTEX_BODY,
        helpers: ANALYTIC_ELLIPSE_HELPERS,
        fragment_body: ANALYTIC_ELLIPSE_FRAGMENT_BODY,
    }
}

/// The per-instance fields of [`analytic_capsule_ir`], all its instance schema needs.
pub(crate) static ANALYTIC_CAPSULE_ATTRS: &[IrField] = &[
    IrField::new("rect_pos", IrType::F32X2),
    IrField::new("rect_size", IrType::F32X2),
    IrField::new("color", IrType::F32X4),
    IrField::new("border_width", IrType::F32),
    IrField::new("border_color", IrType::F32X4),
];

/// Analytic capsule (stadium) built-in: a rounded box whose corner radius is the
/// smaller half-extent, so the short axis is fully rounded into a semicircle and
/// the long axis is a straight run — a pill shape. Fill plus an optional
/// inner/outer antialiased border. Per-instance data, uniforms at buffer 0. The
/// capsule radius is derived in the shader (`min` of the half-extents), so no
/// radius instance field is needed.
pub fn analytic_capsule_ir() -> ShaderIr {
    static UNIFORMS: &[IrField] = VIEW_UNIFORMS;
    static VARYINGS: &[Varying] = &[
        Varying::new("position", IrType::F32X4, " [[position]]", ""),
        Varying::new(
            "local",
            IrType::F32X2,
            "",
            "pixel-space position relative to the padded rect",
        ),
        Varying::new(
            "half_size",
            IrType::F32X2,
            "",
            "box half extents (pixels); capsule radius = min of the two",
        ),
        Varying::new("center", IrType::F32X2, "", "capsule center (pixels)"),
        Varying::new("border_width", IrType::F32, "", ""),
        Varying::new("color", IrType::F32X4, "", ""),
        Varying::new("border_color", IrType::F32X4, "", ""),
    ];
    ShaderIr {
        kind: PrimitiveKind::AnalyticCapsule,
        vertex_source: VertexSource::PerInstance,
        attributes: ANALYTIC_CAPSULE_ATTRS,
        instance_attributes: &[],
        uniforms: UNIFORMS,
        varyings: VARYINGS,
        texture_count: 0,
        bindings: None,
        vertex_body: ANALYTIC_CAPSULE_VERTEX_BODY,
        helpers: ANALYTIC_CAPSULE_HELPERS,
        fragment_body: ANALYTIC_CAPSULE_FRAGMENT_BODY,
    }
}

/// The per-instance fields of [`analytic_line_ir`], all its instance schema needs.
pub(crate) static ANALYTIC_LINE_ATTRS: &[IrField] = &[
    IrField::new("p0", IrType::F32X2),
    IrField::new("p1", IrType::F32X2),
    IrField::new("width", IrType::F32),
    IrField::new("color", IrType::F32X4),
    IrField::new("cap", IrType::U32),
    IrField::new("join", IrType::U32),
    IrField::new("miter_limit", IrType::F32),
    IrField::new("border_width", IrType::F32),
    IrField::new("border_color", IrType::F32X4),
];

/// Analytic line built-in: a stroked line segment defined by two endpoints
/// (`p0`/`p1`) and a center-aligned width, with per-end caps (butt/square/round),
/// a join style, a miter limit, and an optional inner/outer antialiased border.
/// Per-instance data, uniforms at buffer 0.
///
/// Unlike the other analytic families — which fill an axis-aligned rect's
/// inscribed shape — a line has no rect AABB: the vertex stage derives a bounding
/// quad *rotated* along the segment direction (`dir = normalize(p1 - p0)`, normal
/// `n`, half-width `hw`, plus a per-end cap extension and a 1px AA pad), so the
/// instance carries the endpoints, width, cap/join enums, and miter limit rather
/// than a rect. `cap`/`join` are scalar `u32` enums (a `packed_uint3` is never
/// produced; the type system maps u32 vectors only to Uint2/Uint4).
pub fn analytic_line_ir() -> ShaderIr {
    static UNIFORMS: &[IrField] = VIEW_UNIFORMS;
    static VARYINGS: &[Varying] = &[
        Varying::new("position", IrType::F32X4, " [[position]]", ""),
        Varying::new("local", IrType::F32X2, "", "pixel-space sample position"),
        Varying::new("seg_a", IrType::F32X2, "", "segment start (pixels)"),
        Varying::new("seg_b", IrType::F32X2, "", "segment end (pixels)"),
        Varying::new("half_width", IrType::F32, "", "stroke half-width (pixels)"),
        Varying::new("cap", IrType::U32, " [[flat]]", "0=butt 1=square 2=round"),
        Varying::new("join", IrType::U32, " [[flat]]", "0=miter 1=bevel 2=round"),
        Varying::new("miter_limit", IrType::F32, "", ""),
        Varying::new("border_width", IrType::F32, "", ""),
        Varying::new("color", IrType::F32X4, "", ""),
        Varying::new("border_color", IrType::F32X4, "", ""),
    ];
    ShaderIr {
        kind: PrimitiveKind::AnalyticLine,
        vertex_source: VertexSource::PerInstance,
        attributes: ANALYTIC_LINE_ATTRS,
        instance_attributes: &[],
        uniforms: UNIFORMS,
        varyings: VARYINGS,
        texture_count: 0,
        bindings: None,
        vertex_body: ANALYTIC_LINE_VERTEX_BODY,
        helpers: ANALYTIC_LINE_HELPERS,
        fragment_body: ANALYTIC_LINE_FRAGMENT_BODY,
    }
}

/// The per-instance fields of [`gradient_ir`], all its instance schema needs.
pub(crate) static GRADIENT_ATTRS: &[IrField] = &[
    IrField::new("rect", IrType::F32X4),
    IrField::new("kind", IrType::U32),
    IrField::new("extend", IrType::U32),
    IrField::new("points", IrType::F32X4),
    IrField::new("lut_v", IrType::F32),
    IrField::new("use_lut", IrType::U32),
    IrField::new("color0", IrType::F32X4),
    IrField::new("color1", IrType::F32X4),
    IrField::new("mask", IrType::F32X4),
    IrField::new("mask_radius", IrType::F32X4),
    IrField::new("cover", IrType::F32X4),
    IrField::new("mask_shape", IrType::F32),
    IrField::new("frame", IrType::F32X4),
];

/// Gradient built-in: an axis-aligned rect filled by a 1D gradient. Per-instance
/// data, uniforms at buffer 0, two textures: the 1D gradient LUT atlas at
/// `[[texture(0)]]`, sampled at row `lut_v`, and a coverage page at
/// `[[texture(1)]]` whose `cover_pos`/`cover_size` slot spans the rect — a
/// path's own coverage, so the gradient paints its shape; a zero `cover_size`
/// leaves the rect uncovered by it.
///
/// One family serves all three gradient geometries — the `kind` field selects
/// linear / radial / sweep in the fragment, so they share a pipeline. The stop
/// data is resolved off-instance: `use_lut != 0` samples the LUT, otherwise the
/// fast 2-stop path lerps the two inline **premultiplied** colors. `extend`
/// selects the clamp/repeat/mirror wrap of the gradient parameter `t`.
pub fn gradient_ir() -> ShaderIr {
    static UNIFORMS: &[IrField] = VIEW_UNIFORMS;
    static VARYINGS: &[Varying] = &[
        Varying::new("position", IrType::F32X4, " [[position]]", ""),
        Varying::new("local", IrType::F32X2, "", "pixel-space sample position"),
        Varying::new("cover_uv", IrType::F32X2, "", "coverage page uv"),
        Varying::new(
            "covered",
            IrType::U32,
            " [[flat]]",
            "1 = the coverage page applies",
        ),
        Varying::new("rect_min", IrType::F32X2, "", "rect top-left (pixels)"),
        Varying::new("rect_max", IrType::F32X2, "", "rect bottom-right (pixels)"),
        Varying::new(
            "kind",
            IrType::U32,
            " [[flat]]",
            "0=linear 1=radial 2=sweep",
        ),
        Varying::new(
            "extend",
            IrType::U32,
            " [[flat]]",
            "0=clamp 1=repeat 2=mirror",
        ),
        Varying::new(
            "g0",
            IrType::F32X2,
            "",
            "gradient p0 (pixels) / radial sample in the unit frame",
        ),
        Varying::new(
            "g1",
            IrType::F32X2,
            "",
            "gradient p1 / (center distance, start radius) / (angle,_)",
        ),
        Varying::new("lut_v", IrType::F32, "", "LUT row for this gradient"),
        Varying::new("use_lut", IrType::U32, " [[flat]]", "0=inline 2-stop 1=LUT"),
        Varying::new("color0", IrType::F32X4, "", "inline stop 0 (premultiplied)"),
        Varying::new("color1", IrType::F32X4, "", "inline stop 1 (premultiplied)"),
        Varying::new("mask_center", IrType::F32X2, "", ""),
        Varying::new("mask_half", IrType::F32X2, "", ""),
        Varying::new(
            "mask_radius",
            IrType::F32X4,
            "",
            "lt, rt, rb, lb; all 0 = unmasked",
        ),
        Varying::new(
            "mask_shape",
            IrType::F32,
            " [[flat]]",
            "the mask's corner shape",
        ),
    ];
    ShaderIr {
        kind: PrimitiveKind::Gradient,
        vertex_source: VertexSource::PerInstance,
        attributes: GRADIENT_ATTRS,
        instance_attributes: &[],
        uniforms: UNIFORMS,
        varyings: VARYINGS,
        texture_count: 2,
        bindings: None,
        vertex_body: GRADIENT_VERTEX_BODY,
        helpers: GRADIENT_HELPERS,
        fragment_body: GRADIENT_FRAGMENT_BODY,
    }
}

/// The frame's uniform block of every scene program, `u`:
/// `viso_gpu_abi::scene::FrameUniforms`, its column-major view-projection as
/// four columns.
static SCENE_FRAME: &[IrField] = &[
    IrField::new("view_proj0", IrType::F32X4),
    IrField::new("view_proj1", IrType::F32X4),
    IrField::new("view_proj2", IrType::F32X4),
    IrField::new("view_proj3", IrType::F32X4),
    IrField::new("camera", IrType::F32X4),
    IrField::new("light_dir", IrType::F32X4),
    IrField::new("light_color", IrType::F32X4),
    IrField::new("fog", IrType::F32X4),
    IrField::new("ambient", IrType::F32X4),
    IrField::array("sh", IrType::F32X4, 9),
    IrField::array("shadow", IrType::F32X4, 16),
    IrField::new("shadow_params", IrType::F32X4),
    IrField::new("shadow_atlas", IrType::F32X4),
    IrField::new("occlusion", IrType::F32X4),
    IrField::new("light_params", IrType::F32X4),
    IrField::new("cluster", IrType::F32X4),
    IrField::new("motion", IrType::F32X4),
    IrField::new("reveal", IrType::F32X4),
    IrField::array("probes", IrType::F32X4, 4),
    IrField::new("reflect", IrType::F32X4),
    IrField::array("water_waves", IrType::F32X4, 8),
    IrField::array("water", IrType::F32X4, 2),
    IrField::array("wind", IrType::F32X4, 2),
    IrField::new("cluster_proj0", IrType::F32X4),
    IrField::new("cluster_proj1", IrType::F32X4),
    IrField::new("cluster_proj2", IrType::F32X4),
    IrField::new("cluster_proj3", IrType::F32X4),
    IrField::new("inv_view_proj0", IrType::F32X4),
    IrField::new("inv_view_proj1", IrType::F32X4),
    IrField::new("inv_view_proj2", IrType::F32X4),
    IrField::new("inv_view_proj3", IrType::F32X4),
];

/// A scene mesh's vertex: `viso_gpu_abi::scene::SceneVertex`.
static SCENE_ATTRS: &[IrField] = &[
    IrField::new("position", IrType::F32X3),
    IrField::new("normal", IrType::F32X3),
    IrField::new("uv", IrType::F32X2),
    IrField::new("tangent", IrType::F32X4),
];

/// A skinned scene mesh's vertex: `viso_gpu_abi::scene::SkinnedVertex`.
static SCENE_SKINNED_ATTRS: &[IrField] = &[
    IrField::new("position", IrType::F32X3),
    IrField::new("normal", IrType::F32X3),
    IrField::new("uv", IrType::F32X2),
    IrField::new("tangent", IrType::F32X4),
    IrField::new(
        "joints",
        IrType::Vector {
            scalar: ScalarType::U32,
            lanes: 2,
        },
    ),
    IrField::new(
        "weights",
        IrType::Vector {
            scalar: ScalarType::U32,
            lanes: 2,
        },
    ),
];

/// The attributes of a `viso_gpu_abi::scene::VertexExtra`, after a
/// vertex's own: its second texture coordinate set and its color, four
/// 16-bit fractions two to a word.
macro_rules! scene_extra_attrs {
    () => {
        [
            IrField::new("uv1", IrType::F32X2),
            IrField::new(
                "color",
                IrType::Vector {
                    scalar: ScalarType::U32,
                    lanes: 2,
                },
            ),
        ]
    };
}

/// A scene mesh's vertex with its extra.
static SCENE_EXTRA_ATTRS: &[IrField] = &{
    let [uv1, color] = scene_extra_attrs!();
    [
        SCENE_ATTRS[0],
        SCENE_ATTRS[1],
        SCENE_ATTRS[2],
        SCENE_ATTRS[3],
        uv1,
        color,
    ]
};

/// A skinned scene mesh's vertex with its extra.
static SCENE_EXTRA_SKINNED_ATTRS: &[IrField] = &{
    let [uv1, color] = scene_extra_attrs!();
    let a = SCENE_SKINNED_ATTRS;
    [a[0], a[1], a[2], a[3], a[4], a[5], uv1, color]
};

/// A skinned draw's joint palette, `skin`: three rows of each joint's
/// affine, `viso_gpu_abi::scene::MAX_JOINTS` joints.
const SCENE_SKIN: IrBlock = IrBlock {
    name: "skin",
    struct_name: "SkinBlock",
    fields: &[IrField::array("joints", IrType::F32X4, 768)],
};

/// A scene draw's instance: `viso_gpu_abi::scene::SceneInstance`.
static SCENE_INSTANCE: &[IrField] = &[
    IrField::new("row0", IrType::F32X4),
    IrField::new("row1", IrType::F32X4),
    IrField::new("row2", IrType::F32X4),
    IrField::new("color", IrType::F32X4),
    IrField::new("motion", IrType::F32X4),
];

/// A material's uniform block, `material`:
/// `viso_gpu_abi::scene::MaterialUniforms`.
pub(crate) const SCENE_MATERIAL: IrBlock = IrBlock {
    name: "material",
    struct_name: "MaterialBlock",
    fields: &[
        IrField::new("base_color", IrType::F32X4),
        IrField::new("emissive", IrType::F32X4),
        IrField::new("params", IrType::F32X4),
        IrField::new("mode", IrType::F32X4),
        IrField::new("coat", IrType::F32X4),
        IrField::new("glass", IrType::F32X4),
        IrField::new("layers", IrType::F32X4),
        IrField::new("terrain", IrType::F32X4),
        IrField::array("interior", IrType::F32X4, 2),
        IrField::array("flow", IrType::F32X4, 2),
        IrField::new("sway", IrType::F32X4),
        IrField::new("sheen", IrType::F32X4),
        IrField::new("parallax", IrType::F32X4),
        IrField::new("fade", IrType::F32X4),
    ],
};

/// A hooked material's block: the material's, then its hooks' parameters,
/// `viso_gpu_abi::scene::HOOK_PARAMS` vectors.
pub(crate) const SCENE_HOOKED_MATERIAL: IrBlock = IrBlock {
    name: "material",
    struct_name: "MaterialBlock",
    fields: &[
        IrField::new("base_color", IrType::F32X4),
        IrField::new("emissive", IrType::F32X4),
        IrField::new("params", IrType::F32X4),
        IrField::new("mode", IrType::F32X4),
        IrField::new("coat", IrType::F32X4),
        IrField::new("glass", IrType::F32X4),
        IrField::new("layers", IrType::F32X4),
        IrField::new("terrain", IrType::F32X4),
        IrField::array("interior", IrType::F32X4, 2),
        IrField::array("flow", IrType::F32X4, 2),
        IrField::new("sway", IrType::F32X4),
        IrField::new("sheen", IrType::F32X4),
        IrField::new("parallax", IrType::F32X4),
        IrField::new("fade", IrType::F32X4),
        IrField::array("hook", IrType::F32X4, 4),
    ],
};

/// The material's maps, sampled through sampler slot 0.
const SCENE_MATERIAL_TEXTURES: [IrTexture; 5] = [
    IrTexture {
        name: "base_tex",
        sampler: 0,
    },
    IrTexture {
        name: "mr_tex",
        sampler: 0,
    },
    IrTexture {
        name: "normal_tex",
        sampler: 0,
    },
    IrTexture {
        name: "occlusion_tex",
        sampler: 0,
    },
    IrTexture {
        name: "emissive_tex",
        sampler: 0,
    },
];

/// The mesh program's varyings.
static SCENE_MESH_VARYINGS: &[Varying] = &[
    Varying::new("position", IrType::F32X4, " [[position]]", ""),
    Varying::new("world", IrType::F32X3, "", ""),
    Varying::new("normal", IrType::F32X3, "", ""),
    Varying::new("tangent", IrType::F32X4, "", ""),
    Varying::new("uv", IrType::F32X2, "", ""),
    Varying::new("color", IrType::F32X4, " [[flat]]", ""),
    Varying::new(
        "fade",
        IrType::F32,
        " [[flat]]",
        "how much of its instance is drawn",
    ),
];

/// The mesh program's varyings over vertices with extras: the second
/// texture coordinate set and the vertex color too.
static SCENE_EXTRA_MESH_VARYINGS: &[Varying] = &[
    Varying::new("position", IrType::F32X4, " [[position]]", ""),
    Varying::new("world", IrType::F32X3, "", ""),
    Varying::new("normal", IrType::F32X3, "", ""),
    Varying::new("tangent", IrType::F32X4, "", ""),
    Varying::new("uv", IrType::F32X2, "", ""),
    Varying::new("color", IrType::F32X4, " [[flat]]", ""),
    Varying::new("uv1", IrType::F32X2, "", ""),
    Varying::new("vertex_color", IrType::F32X4, "", ""),
    Varying::new(
        "fade",
        IrType::F32,
        " [[flat]]",
        "how much of its instance is drawn",
    ),
];

/// The mesh program's resources past the frame's: the material's block, its
/// maps, the environment and the shadow atlas.
static SCENE_MESH_BINDINGS: SceneBindings = SceneBindings {
    blocks: &[SCENE_MATERIAL],
    textures: &[
        SCENE_MATERIAL_TEXTURES[0],
        SCENE_MATERIAL_TEXTURES[1],
        SCENE_MATERIAL_TEXTURES[2],
        SCENE_MATERIAL_TEXTURES[3],
        SCENE_MATERIAL_TEXTURES[4],
        IrTexture {
            name: "env_tex",
            sampler: 1,
        },
        IrTexture {
            name: "shadow_tex",
            sampler: 2,
        },
        IrTexture {
            name: "ao_tex",
            sampler: 1,
        },
        IrTexture {
            name: "light_tex",
            sampler: 2,
        },
        IrTexture {
            name: "reflect_tex",
            sampler: 1,
        },
    ],
    samplers: &["material_samp", "linear_samp", "point_samp"],
};

/// [`SCENE_MESH_BINDINGS`] with the joint palette.
static SCENE_SKINNED_MESH_BINDINGS: SceneBindings = SceneBindings {
    blocks: &[SCENE_MATERIAL, SCENE_SKIN],
    textures: SCENE_MESH_BINDINGS.textures,
    samplers: SCENE_MESH_BINDINGS.samplers,
};

/// The depth program's varyings.
static SCENE_DEPTH_VARYINGS: &[Varying] = &[
    Varying::new("position", IrType::F32X4, " [[position]]", ""),
    Varying::new("uv", IrType::F32X2, "", ""),
    Varying::new("light_zw", IrType::F32X2, "", "its clip depth and w"),
    Varying::new("tint_alpha", IrType::F32, " [[flat]]", ""),
    Varying::new(
        "fade",
        IrType::F32,
        " [[flat]]",
        "how much of its instance is drawn",
    ),
    Varying::new("world", IrType::F32X3, "", ""),
];

/// The depth program's varyings over vertices with extras: the second
/// texture coordinate set and the vertex color's alpha too.
static SCENE_EXTRA_DEPTH_VARYINGS: &[Varying] = &[
    Varying::new("position", IrType::F32X4, " [[position]]", ""),
    Varying::new("uv", IrType::F32X2, "", ""),
    Varying::new("light_zw", IrType::F32X2, "", "its clip depth and w"),
    Varying::new("tint_alpha", IrType::F32, " [[flat]]", ""),
    Varying::new("uv1", IrType::F32X2, "", ""),
    Varying::new("vertex_alpha", IrType::F32, "", ""),
    Varying::new(
        "fade",
        IrType::F32,
        " [[flat]]",
        "how much of its instance is drawn",
    ),
    Varying::new("world", IrType::F32X3, "", ""),
];

/// The depth program's resources past the frame's: the material's block
/// and its base color, for a mask.
static SCENE_DEPTH_BINDINGS: SceneBindings = SceneBindings {
    blocks: &[SCENE_MATERIAL],
    textures: &[SCENE_MATERIAL_TEXTURES[0]],
    samplers: &["material_samp"],
};

/// [`SCENE_DEPTH_BINDINGS`] with the joint palette.
static SCENE_SKINNED_DEPTH_BINDINGS: SceneBindings = SceneBindings {
    blocks: &[SCENE_MATERIAL, SCENE_SKIN],
    textures: SCENE_DEPTH_BINDINGS.textures,
    samplers: SCENE_DEPTH_BINDINGS.samplers,
};

/// The sky's uniform block, `sky`: `viso_gpu_abi::scene::SkyUniforms`.
const SCENE_SKY: IrBlock = IrBlock {
    name: "sky",
    struct_name: "SkyBlock",
    fields: &[
        IrField::new("perez_y", IrType::F32X4),
        IrField::new("perez_x", IrType::F32X4),
        IrField::new("perez_yc", IrType::F32X4),
        IrField::new("perez_e", IrType::F32X4),
        IrField::new("zenith", IrType::F32X4),
        IrField::new("sun_model", IrType::F32X4),
        IrField::new("sun", IrType::F32X4),
        IrField::new("sun_radiance", IrType::F32X4),
        IrField::new("blend", IrType::F32X4),
        IrField::new("stars", IrType::F32X4),
        IrField::new("dome", IrType::F32X4),
    ],
};

/// A screen program's varyings: its clip-space position over the target.
static SCENE_SCREEN_VARYINGS: &[Varying] = &[
    Varying::new("position", IrType::F32X4, " [[position]]", ""),
    Varying::new("ndc", IrType::F32X2, "", ""),
];

/// The sky program's resources past the frame's: its block.
static SCENE_SKY_BINDINGS: SceneBindings = SceneBindings {
    blocks: &[SCENE_SKY],
    textures: &[
        IrTexture {
            name: "dome_tex",
            sampler: 0,
        },
        unread("unread1"),
        unread("unread2"),
        unread("unread3"),
        unread("unread4"),
        IrTexture {
            name: "env_tex",
            sampler: 1,
        },
    ],
    samplers: &["dome_samp", "env_samp"],
};

/// The ambient occlusion passes' uniform block, `ao`:
/// `viso_gpu_abi::scene::AoUniforms`, its column-major inverse
/// view-projection as four columns.
const SCENE_AO: IrBlock = IrBlock {
    name: "ao",
    struct_name: "AoBlock",
    fields: &[
        IrField::new("inv_view_proj0", IrType::F32X4),
        IrField::new("inv_view_proj1", IrType::F32X4),
        IrField::new("inv_view_proj2", IrType::F32X4),
        IrField::new("inv_view_proj3", IrType::F32X4),
        IrField::new("params", IrType::F32X4),
        IrField::new("texel", IrType::F32X4),
        IrField::new("step", IrType::F32X4),
        IrField::new("prev_view_proj0", IrType::F32X4),
        IrField::new("prev_view_proj1", IrType::F32X4),
        IrField::new("prev_view_proj2", IrType::F32X4),
        IrField::new("prev_view_proj3", IrType::F32X4),
        IrField::new("gi", IrType::F32X4),
    ],
};

/// The traced view's uniform block, `trace`:
/// `viso_gpu_abi::scene::TraceUniforms`, its matrix as four columns.
const SCENE_TRACE: IrBlock = IrBlock {
    name: "trace",
    struct_name: "TraceBlock",
    fields: &[
        IrField::new("inv_view_proj0", IrType::F32X4),
        IrField::new("inv_view_proj1", IrType::F32X4),
        IrField::new("inv_view_proj2", IrType::F32X4),
        IrField::new("inv_view_proj3", IrType::F32X4),
        IrField::new("eye", IrType::F32X4),
        IrField::new("sun", IrType::F32X4),
        IrField::new("light", IrType::F32X4),
        IrField::array("sky", IrType::F32X4, 9),
        IrField::new("world", IrType::F32X4),
        IrField::new("view", IrType::F32X4),
        IrField::new("spare", IrType::F32X4),
    ],
};

/// A device lightmap's resources past the frame's: the traced view's
/// block, its texels' points in texture slots 0 to 2, the lightmap a
/// dilation pass fills in 6 and the world in 8, all through the nearest
/// sampler.
static SCENE_LIGHTMAP_BINDINGS: SceneBindings = SceneBindings {
    blocks: &[SCENE_TRACE],
    textures: &[
        IrTexture {
            name: "point_hi",
            sampler: 2,
        },
        IrTexture {
            name: "point_lo",
            sampler: 2,
        },
        IrTexture {
            name: "point_normal",
            sampler: 2,
        },
        IrTexture {
            name: "step_across",
            sampler: 2,
        },
        IrTexture {
            name: "step_down",
            sampler: 2,
        },
        unread("unread5"),
        IrTexture {
            name: "baked_tex",
            sampler: 2,
        },
        IrTexture {
            name: "mask_tex",
            sampler: 2,
        },
        IrTexture {
            name: "world_tex",
            sampler: 2,
        },
    ],
    samplers: &["unread_samp0", "unread_samp1", "point_samp"],
};

/// The traced view's resources past the frame's: its block, the first
/// surfaces in texture slots 0 and 1, the light a filter pass reads in 2,
/// the mean so far in 6 and the world in 8, all through the nearest
/// sampler.
static SCENE_TRACE_BINDINGS: SceneBindings = SceneBindings {
    blocks: &[SCENE_TRACE],
    textures: &[
        IrTexture {
            name: "albedo_tex",
            sampler: 2,
        },
        IrTexture {
            name: "normal_tex",
            sampler: 2,
        },
        IrTexture {
            name: "filter_tex",
            sampler: 2,
        },
        unread("unread3"),
        unread("unread4"),
        unread("unread5"),
        IrTexture {
            name: "history_tex",
            sampler: 2,
        },
        unread("unread7"),
        IrTexture {
            name: "world_tex",
            sampler: 2,
        },
    ],
    samplers: &["unread_samp0", "unread_samp1", "point_samp"],
};

/// The screen's reflections' uniform block, `ssr`:
/// `viso_gpu_abi::scene::SsrUniforms`, its matrices as four columns each.
const SCENE_SSR: IrBlock = IrBlock {
    name: "ssr",
    struct_name: "SsrBlock",
    fields: &[
        IrField::new("inv_view_proj0", IrType::F32X4),
        IrField::new("inv_view_proj1", IrType::F32X4),
        IrField::new("inv_view_proj2", IrType::F32X4),
        IrField::new("inv_view_proj3", IrType::F32X4),
        IrField::new("prev_view_proj0", IrType::F32X4),
        IrField::new("prev_view_proj1", IrType::F32X4),
        IrField::new("prev_view_proj2", IrType::F32X4),
        IrField::new("prev_view_proj3", IrType::F32X4),
        IrField::new("texel", IrType::F32X4),
        IrField::new("params", IrType::F32X4),
        IrField::new("bound", IrType::F32X4),
    ],
};

/// The screen's reflections' resources past the frame's: their block, the
/// fill before's picture in slot 0 through the linear sampler, the nearest
/// depth's coarser levels in slots 1 to 4 and the view's depth in slot 6
/// through the nearest.
static SCENE_SSR_BINDINGS: SceneBindings = SceneBindings {
    blocks: &[SCENE_SSR],
    textures: &[
        IrTexture {
            name: "light_tex",
            sampler: 0,
        },
        IrTexture {
            name: "near1_tex",
            sampler: 2,
        },
        IrTexture {
            name: "near2_tex",
            sampler: 2,
        },
        IrTexture {
            name: "near3_tex",
            sampler: 2,
        },
        IrTexture {
            name: "near4_tex",
            sampler: 2,
        },
        unread("unread5"),
        IrTexture {
            name: "depth_tex",
            sampler: 2,
        },
    ],
    samplers: SCENE_AO_BINDINGS.samplers,
};

/// The water's uniform block, `water`: `viso_gpu_abi::scene::WaterUniforms`,
/// its matrices as four columns each.
const SCENE_WATER: IrBlock = IrBlock {
    name: "water",
    struct_name: "WaterBlock",
    fields: &[
        IrField::array("waves", IrType::F32X4, 8),
        IrField::array("motion", IrType::F32X4, 8),
        IrField::new("place", IrType::F32X4),
        IrField::new("mesh", IrType::F32X4),
        IrField::new("scatter", IrType::F32X4),
        IrField::new("absorb", IrType::F32X4),
        IrField::new("inv_view_proj0", IrType::F32X4),
        IrField::new("inv_view_proj1", IrType::F32X4),
        IrField::new("inv_view_proj2", IrType::F32X4),
        IrField::new("inv_view_proj3", IrType::F32X4),
        IrField::new("prev_view_proj0", IrType::F32X4),
        IrField::new("prev_view_proj1", IrType::F32X4),
        IrField::new("prev_view_proj2", IrType::F32X4),
        IrField::new("prev_view_proj3", IrType::F32X4),
        IrField::new("texel", IrType::F32X4),
        IrField::new("bound", IrType::F32X4),
    ],
};

/// The water programs' varyings: the surface in the world and the
/// undisplaced point it moved from.
static SCENE_WATER_VARYINGS: &[Varying] = &[
    Varying::new("position", IrType::F32X4, " [[position]]", ""),
    Varying::new("world", IrType::F32X3, "", ""),
    Varying::new("base", IrType::F32X2, "", ""),
];

/// The water programs' resources past the frame's: their block; the fill
/// before's picture (the march's) or the march's reflections (the
/// light's) in slot 0 and the environment in slot 5 through the linear
/// samplers; the view's depth in slot 6 and the shadow atlas in
/// slot 8 through the nearest.
static SCENE_WATER_BINDINGS: SceneBindings = SceneBindings {
    blocks: &[SCENE_WATER],
    textures: &[
        IrTexture {
            name: "picture_tex",
            sampler: 0,
        },
        unread("unread1"),
        unread("unread2"),
        unread("unread3"),
        unread("unread4"),
        IrTexture {
            name: "env_tex",
            sampler: 1,
        },
        IrTexture {
            name: "depth_tex",
            sampler: 2,
        },
        IrTexture {
            name: "unread7",
            sampler: 1,
        },
        IrTexture {
            name: "shadow_tex",
            sampler: 2,
        },
    ],
    samplers: &["picture_samp", "linear_samp", "point_samp"],
};

/// The grass's uniform block, `grass`: `viso_gpu_abi::scene::GrassUniforms`.
const SCENE_GRASS: IrBlock = IrBlock {
    name: "grass",
    struct_name: "GrassBlock",
    fields: &[
        IrField::new("shape", IrType::F32X4),
        IrField::new("place", IrType::F32X4),
        IrField::new("root", IrType::F32X4),
        IrField::new("tip", IrType::F32X4),
        IrField::new("dry", IrType::F32X4),
        IrField::new("flower", IrType::F32X4),
        IrField::array("trample", IrType::F32X4, 8),
    ],
};

/// The grass program's varyings: the blade in the world, its face's
/// normal, and its `t` along it, whether it flowers and its tint.
static SCENE_GRASS_VARYINGS: &[Varying] = &[
    Varying::new("position", IrType::F32X4, " [[position]]", ""),
    Varying::new("world", IrType::F32X3, "", ""),
    Varying::new("normal", IrType::F32X3, "", ""),
    Varying::new("blade", IrType::F32X4, "", ""),
];

/// The grass program's resources past the frame's: its block, the shadow
/// atlas in slot 6 and the light map in slot 8 through the nearest sampler.
static SCENE_GRASS_BINDINGS: SceneBindings = SceneBindings {
    blocks: &[SCENE_GRASS],
    textures: &[
        unread("unread0"),
        unread("unread1"),
        unread("unread2"),
        unread("unread3"),
        unread("unread4"),
        IrTexture {
            name: "unread5",
            sampler: 1,
        },
        IrTexture {
            name: "shadow_tex",
            sampler: 2,
        },
        IrTexture {
            name: "unread7",
            sampler: 1,
        },
        IrTexture {
            name: "light_tex",
            sampler: 2,
        },
    ],
    samplers: &["unread_samp", "linear_samp", "point_samp"],
};

/// Particles' uniform block, `particles`:
/// `viso_gpu_abi::scene::ParticleUniforms`.
const SCENE_PARTICLES: IrBlock = IrBlock {
    name: "particles",
    struct_name: "ParticleBlock",
    fields: &[
        IrField::new("birth", IrType::F32X4),
        IrField::new("death", IrType::F32X4),
        IrField::new("life", IrType::F32X4),
        IrField::new("launch", IrType::F32X4),
        IrField::new("forces", IrType::F32X4),
        IrField::new("size", IrType::F32X4),
        IrField::new("look", IrType::F32X4),
        IrField::new("flipbook", IrType::F32X4),
        IrField::new("emit", IrType::F32X4),
        IrField::new("spare", IrType::F32X4),
    ],
};

/// The particle program's varyings: the quad's point in the world, its
/// corner, its right axis, its particle's life and its emitter's tint.
static SCENE_PARTICLE_VARYINGS: &[Varying] = &[
    Varying::new("position", IrType::F32X4, " [[position]]", ""),
    Varying::new("world", IrType::F32X3, "", ""),
    Varying::new("corner", IrType::F32X2, "", ""),
    Varying::new("right", IrType::F32X3, " [[flat]]", ""),
    Varying::new("life", IrType::F32X4, " [[flat]]", ""),
    Varying::new("tint", IrType::F32X4, " [[flat]]", ""),
];

/// A splat cloud's uniform block, `splats`:
/// `viso_gpu_abi::scene::SplatUniforms`.
const SCENE_SPLATS: IrBlock = IrBlock {
    name: "splats",
    struct_name: "SplatBlock",
    fields: &[
        IrField::new("row0", IrType::F32X4),
        IrField::new("row1", IrType::F32X4),
        IrField::new("row2", IrType::F32X4),
        IrField::new("tint", IrType::F32X4),
    ],
};

/// The splat program's varyings: the point in the splat's deviations, and
/// its color and opacity.
static SCENE_SPLAT_VARYINGS: &[Varying] = &[
    Varying::new("position", IrType::F32X4, " [[position]]", ""),
    Varying::new("local", IrType::F32X2, "", ""),
    Varying::new("tint", IrType::F32X4, " [[flat]]", ""),
];

/// The splat program's resources past the frame's: its block, and the
/// particle program's textures and samplers, unread.
static SCENE_SPLAT_BINDINGS: SceneBindings = SceneBindings {
    blocks: &[SCENE_SPLATS],
    textures: SCENE_PARTICLE_BINDINGS.textures,
    samplers: SCENE_PARTICLE_BINDINGS.samplers,
};

/// The splat depth program's resources past the frame's: its cloud's
/// block, and the depth program's texture and sampler, unread.
static SCENE_SPLAT_DEPTH_BINDINGS: SceneBindings = SceneBindings {
    blocks: &[SCENE_SPLATS],
    textures: SCENE_DEPTH_BINDINGS.textures,
    samplers: SCENE_DEPTH_BINDINGS.samplers,
};

/// The particle program's resources past the frame's: its block, its
/// flipbook in slot 0, the shadow atlas in slot 6 and the view's depth in
/// slot 9.
static SCENE_PARTICLE_BINDINGS: SceneBindings = SceneBindings {
    blocks: &[SCENE_PARTICLES],
    textures: &[
        IrTexture {
            name: "flip_tex",
            sampler: 0,
        },
        unread("unread1"),
        unread("unread2"),
        unread("unread3"),
        unread("unread4"),
        IrTexture {
            name: "unread5",
            sampler: 1,
        },
        IrTexture {
            name: "shadow_tex",
            sampler: 2,
        },
        IrTexture {
            name: "unread7",
            sampler: 1,
        },
        IrTexture {
            name: "unread8",
            sampler: 2,
        },
        IrTexture {
            name: "depth_tex",
            sampler: 1,
        },
    ],
    samplers: &["flip_samp", "linear_samp", "point_samp"],
};

/// The decal program's varyings: the box's back face in the world, and
/// the box's world-to-box affine, three rows.
static SCENE_DECAL_VARYINGS: &[Varying] = &[
    Varying::new("position", IrType::F32X4, " [[position]]", ""),
    Varying::new("world", IrType::F32X3, "", ""),
    Varying::new("inv0", IrType::F32X4, " [[flat]]", ""),
    Varying::new("inv1", IrType::F32X4, " [[flat]]", ""),
    Varying::new("inv2", IrType::F32X4, " [[flat]]", ""),
    Varying::new("tint", IrType::F32X4, " [[flat]]", ""),
];

/// The line program's varyings: the point across the segment in pixels,
/// and the segment's half length and half width, and its color.
static SCENE_LINE_VARYINGS: &[Varying] = &[
    Varying::new("position", IrType::F32X4, " [[position]]", ""),
    Varying::new("local", IrType::F32X2, "", ""),
    Varying::new("shape", IrType::F32X2, " [[flat]]", ""),
    Varying::new("tint", IrType::F32X4, " [[flat]]", ""),
];

/// A texture slot an occlusion pass binds but does not read.
const fn unread(name: &'static str) -> IrTexture {
    IrTexture { name, sampler: 0 }
}

/// The occlusion passes' resources past the frame's: their block, and
/// what they read in texture slot 6 through the nearest sampler; the
/// occlusion's coarser levels of the view's depth in slots 1 to 3, through
/// sampler 0, which its pass binds the nearest sampler to.
static SCENE_AO_BINDINGS: SceneBindings = SceneBindings {
    blocks: &[SCENE_AO],
    textures: &[
        IrTexture {
            name: "light_tex",
            sampler: 0,
        },
        IrTexture {
            name: "depth1_tex",
            sampler: 0,
        },
        IrTexture {
            name: "depth2_tex",
            sampler: 0,
        },
        IrTexture {
            name: "depth3_tex",
            sampler: 0,
        },
        unread("unread4"),
        unread("unread5"),
        IrTexture {
            name: "depth_tex",
            sampler: 2,
        },
    ],
    samplers: &["light_samp", "unread_samp1", "point_samp"],
};

/// The post passes' uniform block, `post`:
/// `viso_gpu_abi::scene::PostUniforms`.
const SCENE_POST: IrBlock = IrBlock {
    name: "post",
    struct_name: "PostBlock",
    fields: &[
        IrField::new("texel", IrType::F32X4),
        IrField::new("params", IrType::F32X4),
        IrField::new("bound", IrType::F32X4),
        IrField::new("grade", IrType::F32X4),
        IrField::new("balance", IrType::F32X4),
        IrField::new("screen", IrType::F32X4),
        IrField::new("fade", IrType::F32X4),
        IrField::new("lens", IrType::F32X4),
        IrField::new("glow", IrType::F32X4),
        IrField::new("bars", IrType::F32X4),
    ],
};

/// The temporal resolve's uniform block, `taa`:
/// `viso_gpu_abi::scene::TaaUniforms`, its matrices as four columns each.
const SCENE_TAA: IrBlock = IrBlock {
    name: "taa",
    struct_name: "TaaBlock",
    fields: &[
        IrField::new("inv_view_proj0", IrType::F32X4),
        IrField::new("inv_view_proj1", IrType::F32X4),
        IrField::new("inv_view_proj2", IrType::F32X4),
        IrField::new("inv_view_proj3", IrType::F32X4),
        IrField::new("prev_view_proj0", IrType::F32X4),
        IrField::new("prev_view_proj1", IrType::F32X4),
        IrField::new("prev_view_proj2", IrType::F32X4),
        IrField::new("prev_view_proj3", IrType::F32X4),
        IrField::new("texel", IrType::F32X4),
        IrField::new("params", IrType::F32X4),
    ],
};

/// The temporal resolve's resources past the frame's: its block, the
/// motion target in texture slot 4 through the nearest sampler in sampler
/// slot 0, the history in slot 5 and the picture in slot 7 through the
/// linear sampler, the view's depth in slot 6 through the nearest.
static SCENE_TAA_BINDINGS: SceneBindings = SceneBindings {
    blocks: &[SCENE_TAA],
    textures: &[
        unread("unread0"),
        unread("unread1"),
        unread("unread2"),
        unread("unread3"),
        IrTexture {
            name: "motion_tex",
            sampler: 0,
        },
        IrTexture {
            name: "second_tex",
            sampler: 1,
        },
        IrTexture {
            name: "depth_tex",
            sampler: 2,
        },
        IrTexture {
            name: "source_tex",
            sampler: 1,
        },
    ],
    samplers: &["motion_samp", "linear_samp", "point_samp"],
};

/// The depth of field's uniform block, `dof`:
/// `viso_gpu_abi::scene::DofUniforms`, its matrix as four columns.
const SCENE_DOF: IrBlock = IrBlock {
    name: "dof",
    struct_name: "DofBlock",
    fields: &[
        IrField::new("inv_view_proj0", IrType::F32X4),
        IrField::new("inv_view_proj1", IrType::F32X4),
        IrField::new("inv_view_proj2", IrType::F32X4),
        IrField::new("inv_view_proj3", IrType::F32X4),
        IrField::new("texel", IrType::F32X4),
        IrField::new("params", IrType::F32X4),
        IrField::new("bound", IrType::F32X4),
    ],
};

/// The depth of field's resources past the frame's: its block, the
/// downsample in slot 4 through sampler slot 0 (bound linear), the
/// blur in slot 5 and the picture (or the downsample) in slot 7 through
/// the linear one, the view's depth in slot 6 through the nearest.
static SCENE_DOF_BINDINGS: SceneBindings = SceneBindings {
    blocks: &[SCENE_DOF],
    textures: &[
        unread("unread0"),
        unread("unread1"),
        unread("unread2"),
        unread("unread3"),
        IrTexture {
            name: "near_tex",
            sampler: 0,
        },
        IrTexture {
            name: "second_tex",
            sampler: 1,
        },
        IrTexture {
            name: "depth_tex",
            sampler: 2,
        },
        IrTexture {
            name: "source_tex",
            sampler: 1,
        },
    ],
    samplers: &["near_samp", "linear_samp", "point_samp"],
};

/// The outline pass's uniform block, `outline`:
/// `viso_gpu_abi::scene::OutlineUniforms`.
const SCENE_OUTLINE: IrBlock = IrBlock {
    name: "outline",
    struct_name: "OutlineBlock",
    fields: &[
        IrField::new("texel", IrType::F32X4),
        IrField::new("params", IrType::F32X4),
        IrField::new("color", IrType::F32X4),
        IrField::new("highlight", IrType::F32X4),
        IrField::new("highlight_color", IrType::F32X4),
        IrField::new("highlight_rect", IrType::F32X4),
    ],
};

/// The outline pass's resources past the frame's: its block, the highlight
/// mask in slot 4 and the view's depth in slot 6 through the nearest
/// sampler, and the picture in slot 7 through the linear one.
static SCENE_OUTLINE_BINDINGS: SceneBindings = SceneBindings {
    blocks: &[SCENE_OUTLINE],
    textures: &[
        unread("unread0"),
        unread("unread1"),
        unread("unread2"),
        unread("unread3"),
        IrTexture {
            name: "mask_tex",
            sampler: 0,
        },
        unread("unread5"),
        IrTexture {
            name: "depth_tex",
            sampler: 2,
        },
        IrTexture {
            name: "source_tex",
            sampler: 1,
        },
    ],
    samplers: &["mask_samp", "linear_samp", "point_samp"],
};

/// The light shafts' uniform block, `shafts`:
/// `viso_gpu_abi::scene::ShaftUniforms`, its matrix as four columns.
const SCENE_SHAFTS: IrBlock = IrBlock {
    name: "shafts",
    struct_name: "ShaftBlock",
    fields: &[
        IrField::new("inv_view_proj0", IrType::F32X4),
        IrField::new("inv_view_proj1", IrType::F32X4),
        IrField::new("inv_view_proj2", IrType::F32X4),
        IrField::new("inv_view_proj3", IrType::F32X4),
        IrField::new("texel", IrType::F32X4),
        IrField::new("march", IrType::F32X4),
        IrField::new("params", IrType::F32X4),
        IrField::new("reach", IrType::F32X4),
        IrField::new("lights", IrType::F32X4),
        IrField::array("volumes", IrType::F32X4, 32),
    ],
};

/// The light shafts' resources past the frame's: their block, the shadow
/// atlas in slot 0, the view's depth in slot 6 and the light map in slot 8
/// through the nearest sampler, and the march in slot 5 and the picture in
/// slot 7 through the linear one.
static SCENE_SHAFTS_BINDINGS: SceneBindings = SceneBindings {
    blocks: &[SCENE_SHAFTS],
    textures: &[
        IrTexture {
            name: "shadow_tex",
            sampler: 0,
        },
        unread("unread1"),
        unread("unread2"),
        unread("unread3"),
        unread("unread4"),
        IrTexture {
            name: "march_tex",
            sampler: 1,
        },
        IrTexture {
            name: "depth_tex",
            sampler: 2,
        },
        IrTexture {
            name: "source_tex",
            sampler: 1,
        },
        IrTexture {
            name: "light_tex",
            sampler: 2,
        },
    ],
    samplers: &["shadow_samp", "linear_samp", "point_samp"],
};

/// The motion blur's uniform block, `blur`:
/// `viso_gpu_abi::scene::MotionBlurUniforms`, its matrices as four columns
/// each.
const SCENE_MOTION_BLUR: IrBlock = IrBlock {
    name: "blur",
    struct_name: "MotionBlurBlock",
    fields: &[
        IrField::new("inv_view_proj0", IrType::F32X4),
        IrField::new("inv_view_proj1", IrType::F32X4),
        IrField::new("inv_view_proj2", IrType::F32X4),
        IrField::new("inv_view_proj3", IrType::F32X4),
        IrField::new("prev_view_proj0", IrType::F32X4),
        IrField::new("prev_view_proj1", IrType::F32X4),
        IrField::new("prev_view_proj2", IrType::F32X4),
        IrField::new("prev_view_proj3", IrType::F32X4),
        IrField::new("texel", IrType::F32X4),
        IrField::new("params", IrType::F32X4),
        IrField::new("tile", IrType::F32X4),
    ],
};

/// The motion blur's resources past the frame's: its block, the motion
/// target in texture slot 4 through the nearest sampler in sampler slot 0,
/// the tiles' neighbourhoods in slot 5 and the picture (or the tiles) in
/// slot 7 through the linear sampler, the view's depth (or the streaks) in
/// slot 6 through the nearest.
static SCENE_MOTION_BLUR_BINDINGS: SceneBindings = SceneBindings {
    blocks: &[SCENE_MOTION_BLUR],
    textures: &[
        unread("unread0"),
        unread("unread1"),
        unread("unread2"),
        unread("unread3"),
        IrTexture {
            name: "motion_tex",
            sampler: 0,
        },
        IrTexture {
            name: "second_tex",
            sampler: 1,
        },
        IrTexture {
            name: "depth_tex",
            sampler: 2,
        },
        IrTexture {
            name: "source_tex",
            sampler: 1,
        },
    ],
    samplers: &["motion_samp", "linear_samp", "point_samp"],
};

/// The motion pass's uniform block, `mvec`:
/// `viso_gpu_abi::scene::MotionUniforms`, its matrix as four columns.
const SCENE_MOTION: IrBlock = IrBlock {
    name: "mvec",
    struct_name: "MotionBlock",
    fields: &[
        IrField::new("prev_view_proj0", IrType::F32X4),
        IrField::new("prev_view_proj1", IrType::F32X4),
        IrField::new("prev_view_proj2", IrType::F32X4),
        IrField::new("prev_view_proj3", IrType::F32X4),
        IrField::new("params", IrType::F32X4),
        IrField::new("texel", IrType::F32X4),
        IrField::new("sway", IrType::F32X4),
        IrField::array("prev_wind", IrType::F32X4, 2),
    ],
};

/// The motion program's varyings: the depth program's, then where the
/// vertex is in this fill's clip space and where it was in the one before.
static SCENE_MOTION_VARYINGS: &[Varying] = &[
    SCENE_DEPTH_VARYINGS[0],
    SCENE_DEPTH_VARYINGS[1],
    SCENE_DEPTH_VARYINGS[2],
    SCENE_DEPTH_VARYINGS[3],
    SCENE_DEPTH_VARYINGS[4],
    SCENE_DEPTH_VARYINGS[5],
    Varying::new("clip_xy", IrType::F32X2, "", "its clip x and y"),
    Varying::new(
        "prev_clip",
        IrType::F32X4,
        "",
        "where it was in the fill before's clip space",
    ),
];

/// The motion program's resources past the frame's: its block, and the
/// view's depth in texture slot 6 through the nearest sampler.
static SCENE_MOTION_BINDINGS: SceneBindings = SceneBindings {
    blocks: &[SCENE_MOTION],
    textures: SCENE_AO_BINDINGS.textures,
    samplers: SCENE_AO_BINDINGS.samplers,
};

/// [`SCENE_MOTION_BINDINGS`] with the joint palette.
static SCENE_SKINNED_MOTION_BINDINGS: SceneBindings = SceneBindings {
    blocks: &[SCENE_MOTION, SCENE_SKIN],
    textures: SCENE_AO_BINDINGS.textures,
    samplers: SCENE_AO_BINDINGS.samplers,
};

/// The post passes' resources past the frame's: their block, and what
/// they read in texture slots 7 and 5 through the linear sampler.
static SCENE_POST_BINDINGS: SceneBindings = SceneBindings {
    blocks: &[SCENE_POST],
    textures: &[
        unread("unread0"),
        unread("unread1"),
        unread("unread2"),
        unread("unread3"),
        IrTexture {
            name: "lut_tex",
            sampler: 0,
        },
        IrTexture {
            name: "second_tex",
            sampler: 1,
        },
        IrTexture {
            name: "exposure_tex",
            sampler: 1,
        },
        IrTexture {
            name: "source_tex",
            sampler: 1,
        },
    ],
    samplers: &["lut_samp", "linear_samp", "unread_samp2"],
};

/// A scene program over vertices `attributes`.
fn scene_program(
    attributes: &'static [IrField],
    varyings: &'static [Varying],
    bindings: &'static SceneBindings,
    vertex_body: &'static str,
    helpers: &'static str,
    fragment_body: &'static str,
) -> ShaderIr {
    ShaderIr {
        kind: PrimitiveKind::Scene,
        vertex_source: VertexSource::PerVertexInstanced,
        attributes,
        instance_attributes: SCENE_INSTANCE,
        uniforms: SCENE_FRAME,
        varyings,
        texture_count: 0,
        bindings: Some(bindings),
        vertex_body,
        helpers,
        fragment_body,
    }
}

/// The 3D scene's mesh program (`viso_gpu_abi::scene::SceneProgram::Mesh`):
/// an indexed mesh drawn once per instance in its material. The vertex and
/// instance layouts are `SceneVertex` and `SceneInstance`; the fragment
/// computes `viso_gpu_abi::scene::shade_mesh`, the expression the CPU raster
/// runs.
pub fn scene_ir() -> ShaderIr {
    scene_program(
        SCENE_ATTRS,
        SCENE_MESH_VARYINGS,
        &SCENE_MESH_BINDINGS,
        SCENE_VERTEX_BODY,
        SCENE_HELPERS,
        SCENE_FRAGMENT_BODY,
    )
}

/// The mesh program of an opaque lit material without maps under the sun
/// and the sky alone (`viso_gpu_abi::scene::SceneProgram::LitMesh`): the
/// mesh program's layouts and bindings, its fragment only the paths
/// `shade_mesh` takes there.
pub fn scene_lit_ir() -> ShaderIr {
    scene_program(
        SCENE_ATTRS,
        SCENE_MESH_VARYINGS,
        &SCENE_MESH_BINDINGS,
        SCENE_VERTEX_BODY,
        SCENE_HELPERS,
        SCENE_LIT_FRAGMENT_BODY,
    )
}

/// The lean mesh program of a faceted mesh in a one-sided material without
/// specular (`viso_gpu_abi::scene::SceneProgram::FlatMesh`): the lean
/// fragment's light depends only on the normal there, one a triangle, so
/// the vertex stage lights it and the fragment returns that color.
pub fn scene_flat_ir() -> ShaderIr {
    scene_program(
        SCENE_ATTRS,
        SCENE_FLAT_VARYINGS,
        &SCENE_MESH_BINDINGS,
        SCENE_FLAT_VERTEX_BODY,
        "",
        "return in.shade;",
    )
}

/// The flat mesh program's varyings: its triangle's color, lit.
static SCENE_FLAT_VARYINGS: &[Varying] = &[
    Varying::new("position", IrType::F32X4, " [[position]]", ""),
    Varying::new(
        "shade",
        IrType::F32X4,
        " [[flat]]",
        "the triangle's color, premultiplied",
    ),
];

/// The flat mesh program's vertex: placed as the mesh program places it,
/// then lit by the lean fragment's steps where it reflects no specular
/// (`tonemap` written out: helpers follow the vertex entry).
const SCENE_FLAT_VERTEX_BODY: &str = "\
VertexIn v = verts[vid];
InstanceIn inst = instances[iid];
float3 p = float3(v.position);
float3 n = float3(v.normal);
// The vertex in the world: the instance's affine, as three rows.
float4 r0 = float4(inst.row0);
float4 r1 = float4(inst.row1);
float4 r2 = float4(inst.row2);
// Drawn back along the latest step's motion by the frame's lag.
float3 world = float3(dot(r0.xyz, p) + r0.w, dot(r1.xyz, p) + r1.w, dot(r2.xyz, p) + r2.w)
    - float4(inst.motion).xyz * float4(u.motion).x;
// The normal through the cofactor of the linear part, turned back out by a
// mirroring instance.
float3 c0 = float3(r0.x, r1.x, r2.x);
float3 c1 = float3(r0.y, r1.y, r2.y);
float3 c2 = float3(r0.z, r1.z, r2.z);
float side = dot(c0, cross(c1, c2)) < 0.0 ? -1.0 : 1.0;
float3 n_geom = normalize((cross(c1, c2) * n.x + cross(c2, c0) * n.y + cross(c0, c1) * n.z) * side);

VOut out;
out.position = float4(u.view_proj0) * world.x + float4(u.view_proj1) * world.y
    + float4(u.view_proj2) * world.z + float4(u.view_proj3);

float4 base = float4(material.base_color);
float4 tint = float4(inst.color);
float tint_a = tint.w;
base = float4(base.xyz * (tint.xyz / tint_a), base.w * tint_a);
float a = tint_a;
float metallic = clamp(float4(material.params).x, 0.0, 1.0);
float3 albedo = base.xyz * (1.0 - metallic);
float4 light_dir = float4(u.light_dir);
float nl = max(dot(n_geom, light_dir.xyz), 0.0);
float3 color = albedo * (float4(u.light_color).xyz * (light_dir.w * nl));
float3 irradiance = float4(u.sh[0]).xyz + float4(u.sh[1]).xyz * n_geom.y
    + float4(u.sh[2]).xyz * n_geom.z + float4(u.sh[3]).xyz * n_geom.x
    + float4(u.sh[4]).xyz * (n_geom.x * n_geom.y) + float4(u.sh[5]).xyz * (n_geom.y * n_geom.z)
    + float4(u.sh[6]).xyz * (3.0 * n_geom.z * n_geom.z - 1.0)
    + float4(u.sh[7]).xyz * (n_geom.x * n_geom.z)
    + float4(u.sh[8]).xyz * (n_geom.x * n_geom.x - n_geom.y * n_geom.y);
irradiance = max(irradiance, float3(0.0));
float4 ambient = float4(u.ambient);
color = color + albedo * irradiance * ambient.x + float4(material.emissive).xyz;
float3 c = color * float4(u.camera).w;
if (ambient.w < 0.5) {
    // `tonemap`.
    float low = min(c.x, min(c.y, c.z));
    float offset = low < 0.08 ? low - 6.25 * low * low : 0.04;
    float3 d = c - float3(offset);
    float peak = max(d.x, max(d.y, d.z));
    if (peak >= 0.76) {
        float e = 0.24;
        float new_peak = 1.0 - e * e / (peak + e - 0.76);
        d = d * (new_peak / peak);
        float g = 1.0 - 1.0 / (0.15 * (peak - new_peak) + 1.0);
        d = d + (float3(new_peak) - d) * g;
    }
    c = d;
}
if (ambient.w > 0.5) {
    c = min(max(c, float3(0.0)), float3(60000.0));
} else {
    c = clamp(c, float3(0.0), float3(1.0));
}
out.shade = float4(c * a, a);
return out;";

/// How much of a revealing material's fragment at `p` is drawn: none
/// within the corridor from the eye to the frame's `reveal` target (a cone
/// from the eye widening to the radius `reveal.w` at the target, a cylinder
/// of it where `reveal.w` is negative, for an orthographic view), stopping
/// half the radius short of the target, all of it a quarter radius
/// outside.
macro_rules! reveal_helper {
    () => {
        "\
static inline float reveal_keep(float3 p, float3 eye, float4 reveal) {
    float3 axis = reveal.xyz - eye;
    float len2 = max(dot(axis, axis), 0.000001);
    float3 off = p - eye;
    float t = dot(off, axis) / len2;
    float radius = abs(reveal.w) * (reveal.w < 0.0 ? 1.0 : clamp(t, 0.0, 1.0));
    float across = length(off - axis * t);
    float inside = 1.0 - clamp((across / max(radius, 0.000001) - 0.75) * 4.0, 0.0, 1.0);
    float short_of = (1.0 - t) * sqrt(len2) / max(abs(reveal.w), 0.000001);
    float before = clamp((short_of - 0.5) * 4.0, 0.0, 1.0);
    return t > 0.0 ? 1.0 - inside * before : 1.0;
}
"
    };
}

/// The 3D scene's shadow caster program
/// (`viso_gpu_abi::scene::SceneProgram::Depth`): a mesh's depth from the
/// light, packed into an RGBA8 texel of the shadow atlas, as
/// `viso_gpu_abi::scene::shade_depth` computes it. The layouts and the
/// bind group are the mesh program's.
pub fn scene_depth_ir() -> ShaderIr {
    scene_program(
        SCENE_ATTRS,
        SCENE_DEPTH_VARYINGS,
        &SCENE_DEPTH_BINDINGS,
        SCENE_DEPTH_VERTEX_BODY,
        reveal_helper!(),
        SCENE_DEPTH_FRAGMENT_BODY,
    )
}

/// The mesh program over a skinned mesh
/// (`viso_gpu_abi::scene::SceneProgram::SkinnedMesh`): each
/// `SkinnedVertex` moved by its joints' palette in uniform slot 2 first, as
/// `viso_gpu_abi::scene::skin_vertex` moves it.
pub fn scene_skinned_ir() -> ShaderIr {
    scene_program(
        SCENE_SKINNED_ATTRS,
        SCENE_MESH_VARYINGS,
        &SCENE_SKINNED_MESH_BINDINGS,
        SCENE_SKINNED_VERTEX_BODY,
        SCENE_HELPERS,
        SCENE_SKINNED_FRAGMENT_BODY,
    )
}

/// The depth program over a skinned mesh
/// (`viso_gpu_abi::scene::SceneProgram::SkinnedDepth`).
pub fn scene_skinned_depth_ir() -> ShaderIr {
    scene_program(
        SCENE_SKINNED_ATTRS,
        SCENE_DEPTH_VARYINGS,
        &SCENE_SKINNED_DEPTH_BINDINGS,
        SCENE_SKINNED_DEPTH_VERTEX_BODY,
        reveal_helper!(),
        SCENE_DEPTH_FRAGMENT_BODY,
    )
}

/// The sky behind a scene's meshes
/// (`viso_gpu_abi::scene::SceneProgram::Sky`): a triangle over the target
/// at the far plane, each fragment the Preetham sky along its view ray, as
/// `viso_gpu_abi::scene::shade_sky` computes it.
pub fn scene_sky_ir() -> ShaderIr {
    scene_program(
        SCENE_ATTRS,
        SCENE_SCREEN_VARYINGS,
        &SCENE_SKY_BINDINGS,
        SCENE_SCREEN_VERTEX_BODY,
        SCENE_HELPERS,
        SCENE_SKY_FRAGMENT_BODY,
    )
}

/// The ambient occlusion of a view
/// (`viso_gpu_abi::scene::SceneProgram::Ao`): a triangle over the
/// occlusion target, each fragment the hemisphere taps about the surface
/// the view's depth holds there, as `viso_gpu_abi::scene::shade_ao`
/// computes them.
pub fn scene_ao_ir() -> ShaderIr {
    scene_program(
        SCENE_ATTRS,
        SCENE_SCREEN_VARYINGS,
        &SCENE_AO_BINDINGS,
        SCENE_SCREEN_VERTEX_BODY,
        SCENE_AO_HELPERS,
        SCENE_AO_FRAGMENT_BODY,
    )
}

/// One more path a pixel of a traced view
/// (`viso_gpu_abi::scene::SceneProgram::Trace`): a triangle over the
/// target, each fragment's path through the world texture blended into the
/// mean so far, as `viso_gpu_abi::scene::shade_trace` computes it.
pub fn scene_trace_ir() -> ShaderIr {
    scene_program(
        SCENE_ATTRS,
        SCENE_SCREEN_VARYINGS,
        &SCENE_TRACE_BINDINGS,
        SCENE_SCREEN_VERTEX_BODY,
        SCENE_TRACE_HELPERS,
        SCENE_TRACE_FRAGMENT_BODY,
    )
}

/// A traced view's mean shown
/// (`viso_gpu_abi::scene::SceneProgram::TraceShow`), as
/// `viso_gpu_abi::scene::shade_trace_show` computes it.
pub fn scene_trace_show_ir() -> ShaderIr {
    scene_program(
        SCENE_ATTRS,
        SCENE_SCREEN_VARYINGS,
        &SCENE_TRACE_BINDINGS,
        SCENE_SCREEN_VERTEX_BODY,
        SCENE_TRACE_SHOW_HELPERS,
        SCENE_TRACE_SHOW_FRAGMENT_BODY,
    )
}

/// The first surfaces of a traced view
/// (`viso_gpu_abi::scene::SceneProgram::TraceGuide`), as
/// `viso_gpu_abi::scene::shade_trace_guide` computes them.
pub fn scene_trace_guide_ir() -> ShaderIr {
    scene_program(
        SCENE_ATTRS,
        SCENE_SCREEN_VARYINGS,
        &SCENE_TRACE_BINDINGS,
        SCENE_SCREEN_VERTEX_BODY,
        SCENE_TRACE_HELPERS,
        SCENE_TRACE_GUIDE_FRAGMENT_BODY,
    )
}

/// One pass of a traced view's denoising
/// (`viso_gpu_abi::scene::SceneProgram::TraceFilter`), as
/// `viso_gpu_abi::scene::shade_trace_filter` computes it.
pub fn scene_trace_filter_ir() -> ShaderIr {
    scene_program(
        SCENE_ATTRS,
        SCENE_SCREEN_VARYINGS,
        &SCENE_TRACE_BINDINGS,
        SCENE_SCREEN_VERTEX_BODY,
        SCENE_TRACE_HELPERS,
        SCENE_TRACE_FILTER_FRAGMENT_BODY,
    )
}

/// A lightmap baked on the device
/// (`viso_gpu_abi::scene::SceneProgram::LightmapBake`), as
/// `viso_gpu_abi::scene::shade_lightmap_bake` computes it.
pub fn scene_lightmap_bake_ir() -> ShaderIr {
    scene_program(
        SCENE_ATTRS,
        SCENE_SCREEN_VARYINGS,
        &SCENE_LIGHTMAP_BINDINGS,
        SCENE_SCREEN_VERTEX_BODY,
        SCENE_LIGHTMAP_HELPERS,
        SCENE_LIGHTMAP_BAKE_FRAGMENT_BODY,
    )
}

/// One ring of a device lightmap's uncovered texels filled
/// (`viso_gpu_abi::scene::SceneProgram::LightmapDilate`), as
/// `viso_gpu_abi::scene::shade_lightmap_dilate` computes it.
pub fn scene_lightmap_dilate_ir() -> ShaderIr {
    scene_program(
        SCENE_ATTRS,
        SCENE_SCREEN_VARYINGS,
        &SCENE_LIGHTMAP_BINDINGS,
        SCENE_SCREEN_VERTEX_BODY,
        "",
        SCENE_LIGHTMAP_DILATE_FRAGMENT_BODY,
    )
}

/// One still lamp's light over a device lightmap added to the lamps'
/// before it (`viso_gpu_abi::scene::SceneProgram::LightmapLamp`), as
/// `viso_gpu_abi::scene::shade_lightmap_lamp` computes it.
pub fn scene_lightmap_lamp_ir() -> ShaderIr {
    scene_program(
        SCENE_ATTRS,
        SCENE_SCREEN_VARYINGS,
        &SCENE_LIGHTMAP_BINDINGS,
        SCENE_SCREEN_VERTEX_BODY,
        SCENE_LIGHTMAP_HELPERS,
        SCENE_LIGHTMAP_LAMP_FRAGMENT_BODY,
    )
}

/// A device lightmap's lamps' light as RGBM texels
/// (`viso_gpu_abi::scene::SceneProgram::LightmapPack`), as
/// `viso_gpu_abi::scene::shade_lightmap_pack` computes it.
pub fn scene_lightmap_pack_ir() -> ShaderIr {
    scene_program(
        SCENE_ATTRS,
        SCENE_SCREEN_VARYINGS,
        &SCENE_LIGHTMAP_BINDINGS,
        SCENE_SCREEN_VERTEX_BODY,
        "",
        SCENE_LIGHTMAP_PACK_FRAGMENT_BODY,
    )
}

/// A device lightmap's hard sun shadow
/// (`viso_gpu_abi::scene::SceneProgram::LightmapMask`), as
/// `viso_gpu_abi::scene::shade_lightmap_mask` finds it.
pub fn scene_lightmap_mask_ir() -> ShaderIr {
    scene_program(
        SCENE_ATTRS,
        SCENE_SCREEN_VARYINGS,
        &SCENE_LIGHTMAP_BINDINGS,
        SCENE_SCREEN_VERTEX_BODY,
        SCENE_LIGHTMAP_HELPERS,
        SCENE_LIGHTMAP_MASK_FRAGMENT_BODY,
    )
}

/// A device lightmap's sun as a distance field
/// (`viso_gpu_abi::scene::SceneProgram::LightmapField`), as
/// `viso_gpu_abi::scene::shade_lightmap_field` makes it.
pub fn scene_lightmap_field_ir() -> ShaderIr {
    scene_program(
        SCENE_ATTRS,
        SCENE_SCREEN_VARYINGS,
        &SCENE_LIGHTMAP_BINDINGS,
        SCENE_SCREEN_VERTEX_BODY,
        SCENE_LIGHTMAP_HELPERS,
        SCENE_LIGHTMAP_FIELD_FRAGMENT_BODY,
    )
}

/// A batch of irradiance probes' rays traced on the device
/// (`viso_gpu_abi::scene::SceneProgram::ProbeTrace`), as
/// `viso_gpu_abi::scene::shade_probe_trace` traces them.
pub fn scene_probe_trace_ir() -> ShaderIr {
    scene_program(
        SCENE_ATTRS,
        SCENE_SCREEN_VARYINGS,
        &SCENE_LIGHTMAP_BINDINGS,
        SCENE_SCREEN_VERTEX_BODY,
        SCENE_PROBE_HELPERS,
        SCENE_PROBE_TRACE_FRAGMENT_BODY,
    )
}

/// A batch's rays gathered into its probes' states
/// (`viso_gpu_abi::scene::SceneProgram::ProbeGather`), as
/// `viso_gpu_abi::scene::shade_probe_gather` gathers them.
pub fn scene_probe_gather_ir() -> ShaderIr {
    scene_program(
        SCENE_ATTRS,
        SCENE_SCREEN_VARYINGS,
        &SCENE_LIGHTMAP_BINDINGS,
        SCENE_SCREEN_VERTEX_BODY,
        SCENE_PROBE_HELPERS,
        SCENE_PROBE_GATHER_FRAGMENT_BODY,
    )
}

/// The probes' states as the light map's probe texels
/// (`viso_gpu_abi::scene::SceneProgram::ProbePack`), as
/// `viso_gpu_abi::scene::shade_probe_pack` packs them.
pub fn scene_probe_pack_ir() -> ShaderIr {
    scene_program(
        SCENE_ATTRS,
        SCENE_SCREEN_VARYINGS,
        &SCENE_LIGHTMAP_BINDINGS,
        SCENE_SCREEN_VERTEX_BODY,
        SCENE_PROBE_HELPERS,
        SCENE_PROBE_PACK_FRAGMENT_BODY,
    )
}

/// One level of the view's depth the ambient occlusion's far taps read
/// (`viso_gpu_abi::scene::SceneProgram::AoDepthDown`), as
/// `viso_gpu_abi::scene::shade_ao_depth_down` computes it.
pub fn scene_ao_depth_down_ir() -> ShaderIr {
    scene_program(
        SCENE_ATTRS,
        SCENE_SCREEN_VARYINGS,
        &SCENE_AO_BINDINGS,
        SCENE_SCREEN_VERTEX_BODY,
        SCENE_AO_DEPTH_DOWN_HELPERS,
        SCENE_AO_DEPTH_DOWN_FRAGMENT_BODY,
    )
}

/// A coarser level of the nearest depth the screen's reflections march
/// through (`viso_gpu_abi::scene::SceneProgram::SsrDepthDown`), as
/// `viso_gpu_abi::scene::shade_ssr_depth_down` computes it.
pub fn scene_ssr_depth_down_ir() -> ShaderIr {
    scene_program(
        SCENE_ATTRS,
        SCENE_SCREEN_VARYINGS,
        &SCENE_AO_BINDINGS,
        SCENE_SCREEN_VERTEX_BODY,
        SCENE_AO_DEPTH_DOWN_HELPERS,
        SCENE_SSR_DEPTH_DOWN_FRAGMENT_BODY,
    )
}

/// One axis of the depth-aware blur of the ambient occlusion
/// (`viso_gpu_abi::scene::SceneProgram::AoBlur`), as
/// `viso_gpu_abi::scene::shade_ao_blur` computes it.
pub fn scene_ao_blur_ir() -> ShaderIr {
    scene_program(
        SCENE_ATTRS,
        SCENE_SCREEN_VARYINGS,
        &SCENE_AO_BINDINGS,
        SCENE_SCREEN_VERTEX_BODY,
        "",
        SCENE_AO_BLUR_FRAGMENT_BODY,
    )
}

/// The light bounced once onto a view
/// (`viso_gpu_abi::scene::SceneProgram::Gi`), as
/// `viso_gpu_abi::scene::shade_gi` computes it.
pub fn scene_gi_ir() -> ShaderIr {
    scene_program(
        SCENE_ATTRS,
        SCENE_SCREEN_VARYINGS,
        &SCENE_AO_BINDINGS,
        SCENE_SCREEN_VERTEX_BODY,
        SCENE_AO_HELPERS,
        SCENE_GI_FRAGMENT_BODY,
    )
}

/// The screen's reflections (`viso_gpu_abi::scene::SceneProgram::Ssr`), as
/// `viso_gpu_abi::scene::shade_ssr` computes them.
pub fn scene_ssr_ir() -> ShaderIr {
    scene_program(
        SCENE_ATTRS,
        SCENE_SCREEN_VARYINGS,
        &SCENE_SSR_BINDINGS,
        SCENE_SCREEN_VERTEX_BODY,
        SCENE_AO_HELPERS,
        SCENE_SSR_FRAGMENT_BODY,
    )
}

/// The water's reflections at the ambient occlusion's size
/// (`viso_gpu_abi::scene::SceneProgram::WaterTrace`), as
/// `viso_gpu_abi::scene::shade_water_trace` computes them, its ring mesh
/// moved as `viso_gpu_abi::scene::water_vertex` moves it.
pub fn scene_water_trace_ir() -> ShaderIr {
    scene_program(
        SCENE_ATTRS,
        SCENE_WATER_VARYINGS,
        &SCENE_WATER_BINDINGS,
        SCENE_WATER_VERTEX_BODY,
        SCENE_WATER_HELPERS,
        SCENE_WATER_TRACE_FRAGMENT_BODY,
    )
}

/// What the water lets through of what lies under it
/// (`viso_gpu_abi::scene::SceneProgram::WaterFilter`), as
/// `viso_gpu_abi::scene::shade_water_filter` computes it, its ring mesh
/// moved as `viso_gpu_abi::scene::water_vertex` moves it.
pub fn scene_water_filter_ir() -> ShaderIr {
    scene_program(
        SCENE_ATTRS,
        SCENE_WATER_VARYINGS,
        &SCENE_WATER_BINDINGS,
        SCENE_WATER_VERTEX_BODY,
        SCENE_WATER_HELPERS,
        SCENE_WATER_FILTER_FRAGMENT_BODY,
    )
}

/// The water's light over what it lets through, in one draw
/// (`viso_gpu_abi::scene::SceneProgram::WaterLit`): the color
/// [`scene_water_ir`] adds and the share [`scene_water_filter_ir`] keeps of
/// what lies under it, the two sources of one dual-source blend.
pub fn scene_water_lit_ir() -> ShaderIr {
    scene_program(
        SCENE_ATTRS,
        SCENE_WATER_VARYINGS,
        &SCENE_WATER_BINDINGS,
        SCENE_WATER_VERTEX_BODY,
        SCENE_WATER_HELPERS,
        SCENE_WATER_LIT_FRAGMENT_BODY,
    )
}

/// The froxels' sum (`viso_gpu_abi::scene::SceneProgram::FroxelSum`), as
/// `viso_gpu_abi::scene::shade_froxel_sum` sums them.
pub fn scene_froxel_sum_ir() -> ShaderIr {
    scene_program(
        SCENE_ATTRS,
        SCENE_SCREEN_VARYINGS,
        &SCENE_SHAFTS_BINDINGS,
        SCENE_SCREEN_VERTEX_BODY,
        SCENE_SHAFTS_HELPERS,
        SCENE_FROXEL_SUM_FRAGMENT_BODY,
    )
}

/// The water's surface into the view's depth
/// (`viso_gpu_abi::scene::SceneProgram::WaterDepth`): its ring mesh moved
/// as the water's light moves it, each fragment's depth as
/// `viso_gpu_abi::scene::shade_world_depth` packs it.
pub fn scene_water_depth_ir() -> ShaderIr {
    scene_program(
        SCENE_ATTRS,
        SCENE_WATER_VARYINGS,
        &SCENE_WATER_BINDINGS,
        SCENE_WATER_VERTEX_BODY,
        "",
        SCENE_WORLD_DEPTH_FRAGMENT_BODY,
    )
}

/// The water's own light (`viso_gpu_abi::scene::SceneProgram::Water`), as
/// `viso_gpu_abi::scene::shade_water` computes it.
pub fn scene_water_ir() -> ShaderIr {
    scene_program(
        SCENE_ATTRS,
        SCENE_WATER_VARYINGS,
        &SCENE_WATER_BINDINGS,
        SCENE_WATER_VERTEX_BODY,
        SCENE_WATER_HELPERS,
        SCENE_WATER_FRAGMENT_BODY,
    )
}

/// Grass (`viso_gpu_abi::scene::SceneProgram::Grass`): blades grown from
/// a tile's template as `viso_gpu_abi::scene::grass_vertex` grows them, lit
/// as `viso_gpu_abi::scene::shade_grass` lights them.
pub fn scene_grass_ir() -> ShaderIr {
    scene_program(
        SCENE_ATTRS,
        SCENE_GRASS_VARYINGS,
        &SCENE_GRASS_BINDINGS,
        SCENE_GRASS_VERTEX_BODY,
        SCENE_HELPERS,
        SCENE_GRASS_FRAGMENT_BODY,
    )
}

/// Grass as shadow casters and into the view's depth
/// (`viso_gpu_abi::scene::SceneProgram::GrassDepth`): its blades grown as
/// the grass program grows them, each fragment's depth as
/// `viso_gpu_abi::scene::shade_world_depth` packs it.
pub fn scene_grass_depth_ir() -> ShaderIr {
    scene_program(
        SCENE_ATTRS,
        SCENE_GRASS_VARYINGS,
        &SCENE_GRASS_BINDINGS,
        SCENE_GRASS_VERTEX_BODY,
        "",
        SCENE_WORLD_DEPTH_FRAGMENT_BODY,
    )
}

/// Particles (`viso_gpu_abi::scene::SceneProgram::Particles`): a chunk's
/// template placed as `viso_gpu_abi::scene::particle_vertex` places it,
/// shaded as `viso_gpu_abi::scene::shade_particle` shades it.
pub fn scene_particles_ir() -> ShaderIr {
    scene_program(
        SCENE_ATTRS,
        SCENE_PARTICLE_VARYINGS,
        &SCENE_PARTICLE_BINDINGS,
        SCENE_PARTICLE_VERTEX_BODY,
        SCENE_HELPERS,
        SCENE_PARTICLE_FRAGMENT_BODY,
    )
}

/// Decals (`viso_gpu_abi::scene::SceneProgram::Decal`): a box placed as
/// a mesh is, shaded as `viso_gpu_abi::scene::shade_decal` shades it, over
/// the mesh program's bindings with the view's depth in slot 9.
pub fn scene_decal_ir() -> ShaderIr {
    scene_program(
        SCENE_ATTRS,
        SCENE_DECAL_VARYINGS,
        &SCENE_MESH_BINDINGS,
        SCENE_DECAL_VERTEX_BODY,
        SCENE_HELPERS,
        SCENE_DECAL_FRAGMENT_BODY,
    )
}

/// Lines (`viso_gpu_abi::scene::SceneProgram::Lines`): a quad template
/// placed over a segment or a quad as `viso_gpu_abi::scene::line_vertex`
/// places it, shaded as `viso_gpu_abi::scene::shade_line` shades it, over
/// the particle program's bindings.
pub fn scene_lines_ir() -> ShaderIr {
    scene_program(
        SCENE_ATTRS,
        SCENE_LINE_VARYINGS,
        &SCENE_PARTICLE_BINDINGS,
        SCENE_LINE_VERTEX_BODY,
        SCENE_HELPERS,
        SCENE_LINE_FRAGMENT_BODY,
    )
}

/// Gaussian splats (`viso_gpu_abi::scene::SceneProgram::Splats`): a quad
/// template placed as `viso_gpu_abi::scene::splat_vertex` places it, shaded as `viso_gpu_abi::scene::shade_splat` shades it, over the
/// particle program's bindings.
pub fn scene_splats_ir() -> ShaderIr {
    scene_program(
        SCENE_ATTRS,
        SCENE_SPLAT_VARYINGS,
        &SCENE_SPLAT_BINDINGS,
        SCENE_SPLAT_VERTEX_BODY,
        SCENE_HELPERS,
        SCENE_SPLAT_FRAGMENT_BODY,
    )
}

/// Gaussian splats as shadow casters
/// (`viso_gpu_abi::scene::SceneProgram::SplatDepth`): placed as the splat
/// program places them under a shadow tile's frame, each fragment's depth
/// as `viso_gpu_abi::scene::shade_splat_depth` computes it, over the depth
/// program's bindings.
pub fn scene_splat_depth_ir() -> ShaderIr {
    scene_program(
        SCENE_ATTRS,
        SCENE_SPLAT_VARYINGS,
        &SCENE_SPLAT_DEPTH_BINDINGS,
        SCENE_SPLAT_DEPTH_VERTEX_BODY,
        "",
        SCENE_SPLAT_DEPTH_FRAGMENT_BODY,
    )
}

/// Glass (`viso_gpu_abi::scene::SceneProgram::Glass`), as
/// `viso_gpu_abi::scene::shade_glass` computes it: the mesh program's
/// layouts and bindings, the picture under it in slot 7 and the view's
/// depth in slot 9.
pub fn scene_glass_ir() -> ShaderIr {
    scene_program(
        SCENE_ATTRS,
        SCENE_MESH_VARYINGS,
        &SCENE_MESH_BINDINGS,
        SCENE_GLASS_VERTEX_BODY,
        SCENE_HELPERS,
        SCENE_GLASS_FRAGMENT_BODY,
    )
}

/// [`scene_glass_ir`] over a skinned mesh
/// (`viso_gpu_abi::scene::SceneProgram::SkinnedGlass`).
pub fn scene_skinned_glass_ir() -> ShaderIr {
    scene_program(
        SCENE_SKINNED_ATTRS,
        SCENE_MESH_VARYINGS,
        &SCENE_SKINNED_MESH_BINDINGS,
        SCENE_SKINNED_VERTEX_BODY,
        SCENE_HELPERS,
        SCENE_SKINNED_GLASS_FRAGMENT_BODY,
    )
}

/// [`scene_glass_ir`] over vertices with extras
/// (`viso_gpu_abi::scene::SceneProgram::ExtraGlass`).
pub fn scene_extra_glass_ir() -> ShaderIr {
    scene_program(
        SCENE_EXTRA_ATTRS,
        SCENE_EXTRA_MESH_VARYINGS,
        &SCENE_MESH_BINDINGS,
        SCENE_EXTRA_GLASS_VERTEX_BODY,
        SCENE_HELPERS,
        SCENE_EXTRA_GLASS_FRAGMENT_BODY,
    )
}

/// [`scene_glass_ir`] over a skinned mesh with extras
/// (`viso_gpu_abi::scene::SceneProgram::ExtraSkinnedGlass`).
pub fn scene_extra_skinned_glass_ir() -> ShaderIr {
    scene_program(
        SCENE_EXTRA_SKINNED_ATTRS,
        SCENE_EXTRA_MESH_VARYINGS,
        &SCENE_SKINNED_MESH_BINDINGS,
        SCENE_EXTRA_SKINNED_VERTEX_BODY,
        SCENE_HELPERS,
        SCENE_EXTRA_SKINNED_GLASS_FRAGMENT_BODY,
    )
}

/// The picture under the glass copied into the glass's target
/// (`viso_gpu_abi::scene::SceneProgram::Behind`), as
/// `viso_gpu_abi::scene::shade_behind` reads it.
pub fn scene_behind_ir() -> ShaderIr {
    scene_program(
        SCENE_ATTRS,
        SCENE_SCREEN_VARYINGS,
        &SCENE_POST_BINDINGS,
        SCENE_SCREEN_VERTEX_BODY,
        "",
        SCENE_BEHIND_FRAGMENT_BODY,
    )
}

/// The blurred levels of the picture under the glass
/// (`viso_gpu_abi::scene::SceneProgram::BehindBlur`), as
/// `viso_gpu_abi::scene::shade_behind_blur` computes them.
pub fn scene_behind_blur_ir() -> ShaderIr {
    scene_program(
        SCENE_ATTRS,
        SCENE_SCREEN_VARYINGS,
        &SCENE_POST_BINDINGS,
        SCENE_SCREEN_VERTEX_BODY,
        "",
        SCENE_BEHIND_BLUR_FRAGMENT_BODY,
    )
}

/// A bloom downsample (`viso_gpu_abi::scene::SceneProgram::BloomDown`),
/// as `viso_gpu_abi::scene::shade_bloom_down` computes it.
pub fn scene_bloom_down_ir() -> ShaderIr {
    scene_program(
        SCENE_ATTRS,
        SCENE_SCREEN_VARYINGS,
        &SCENE_POST_BINDINGS,
        SCENE_SCREEN_VERTEX_BODY,
        "",
        SCENE_BLOOM_DOWN_FRAGMENT_BODY,
    )
}

/// A bloom upsample (`viso_gpu_abi::scene::SceneProgram::BloomUp`), as
/// `viso_gpu_abi::scene::shade_bloom_up` computes it.
pub fn scene_bloom_up_ir() -> ShaderIr {
    scene_program(
        SCENE_ATTRS,
        SCENE_SCREEN_VARYINGS,
        &SCENE_POST_BINDINGS,
        SCENE_SCREEN_VERTEX_BODY,
        "",
        SCENE_BLOOM_UP_FRAGMENT_BODY,
    )
}

/// The temporal resolve (`viso_gpu_abi::scene::SceneProgram::Taa`), as
/// `viso_gpu_abi::scene::shade_taa` computes it.
pub fn scene_taa_ir() -> ShaderIr {
    scene_program(
        SCENE_ATTRS,
        SCENE_SCREEN_VARYINGS,
        &SCENE_TAA_BINDINGS,
        SCENE_SCREEN_VERTEX_BODY,
        SCENE_TAA_HELPERS,
        SCENE_TAA_FRAGMENT_BODY,
    )
}

/// The depth of field's last pass
/// (`viso_gpu_abi::scene::SceneProgram::Dof`), as
/// `viso_gpu_abi::scene::shade_dof` computes it.
pub fn scene_dof_ir() -> ShaderIr {
    scene_program(
        SCENE_ATTRS,
        SCENE_SCREEN_VARYINGS,
        &SCENE_DOF_BINDINGS,
        SCENE_SCREEN_VERTEX_BODY,
        SCENE_DOF_HELPERS,
        SCENE_DOF_FRAGMENT_BODY,
    )
}

/// The depth of field's downsample
/// (`viso_gpu_abi::scene::SceneProgram::DofDown`), as
/// `viso_gpu_abi::scene::shade_dof_down` computes it.
pub fn scene_dof_down_ir() -> ShaderIr {
    scene_program(
        SCENE_ATTRS,
        SCENE_SCREEN_VARYINGS,
        &SCENE_DOF_BINDINGS,
        SCENE_SCREEN_VERTEX_BODY,
        SCENE_DOF_HELPERS,
        SCENE_DOF_DOWN_FRAGMENT_BODY,
    )
}

/// The depth of field's blur
/// (`viso_gpu_abi::scene::SceneProgram::DofGather`), as
/// `viso_gpu_abi::scene::shade_dof_gather` computes it.
pub fn scene_dof_gather_ir() -> ShaderIr {
    scene_program(
        SCENE_ATTRS,
        SCENE_SCREEN_VARYINGS,
        &SCENE_DOF_BINDINGS,
        SCENE_SCREEN_VERTEX_BODY,
        SCENE_DOF_HELPERS,
        SCENE_DOF_GATHER_FRAGMENT_BODY,
    )
}

/// The outline pass (`viso_gpu_abi::scene::SceneProgram::Outline`), as
/// `viso_gpu_abi::scene::shade_outline` computes it.
pub fn scene_outline_ir() -> ShaderIr {
    scene_program(
        SCENE_ATTRS,
        SCENE_SCREEN_VARYINGS,
        &SCENE_OUTLINE_BINDINGS,
        SCENE_SCREEN_VERTEX_BODY,
        SCENE_AO_HELPERS,
        SCENE_OUTLINE_FRAGMENT_BODY,
    )
}

/// The light shafts' march
/// (`viso_gpu_abi::scene::SceneProgram::ShaftMarch`), as
/// `viso_gpu_abi::scene::shade_shaft_march` computes it.
pub fn scene_shaft_march_ir() -> ShaderIr {
    scene_program(
        SCENE_ATTRS,
        SCENE_SCREEN_VARYINGS,
        &SCENE_SHAFTS_BINDINGS,
        SCENE_SCREEN_VERTEX_BODY,
        SCENE_SHAFTS_HELPERS,
        SCENE_SHAFT_MARCH_FRAGMENT_BODY,
    )
}

/// The light shafts over the picture
/// (`viso_gpu_abi::scene::SceneProgram::Shafts`), as
/// `viso_gpu_abi::scene::shade_shafts` computes them.
pub fn scene_shafts_ir() -> ShaderIr {
    scene_program(
        SCENE_ATTRS,
        SCENE_SCREEN_VARYINGS,
        &SCENE_SHAFTS_BINDINGS,
        SCENE_SCREEN_VERTEX_BODY,
        SCENE_SHAFTS_HELPERS,
        SCENE_SHAFTS_FRAGMENT_BODY,
    )
}

/// The motion blur's streaks
/// (`viso_gpu_abi::scene::SceneProgram::MotionStreak`), as
/// `viso_gpu_abi::scene::shade_motion_streak` computes them.
pub fn scene_motion_streak_ir() -> ShaderIr {
    scene_program(
        SCENE_ATTRS,
        SCENE_SCREEN_VARYINGS,
        &SCENE_MOTION_BLUR_BINDINGS,
        SCENE_SCREEN_VERTEX_BODY,
        SCENE_MOTION_BLUR_HELPERS,
        SCENE_MOTION_STREAK_FRAGMENT_BODY,
    )
}

/// The motion blur's tiles
/// (`viso_gpu_abi::scene::SceneProgram::MotionTile`), as
/// `viso_gpu_abi::scene::shade_motion_tile` computes them.
pub fn scene_motion_tile_ir() -> ShaderIr {
    scene_program(
        SCENE_ATTRS,
        SCENE_SCREEN_VARYINGS,
        &SCENE_MOTION_BLUR_BINDINGS,
        SCENE_SCREEN_VERTEX_BODY,
        SCENE_MOTION_BLUR_HELPERS,
        SCENE_MOTION_TILE_FRAGMENT_BODY,
    )
}

/// The motion blur's neighbourhoods
/// (`viso_gpu_abi::scene::SceneProgram::MotionNear`), as
/// `viso_gpu_abi::scene::shade_motion_near` computes them.
pub fn scene_motion_near_ir() -> ShaderIr {
    scene_program(
        SCENE_ATTRS,
        SCENE_SCREEN_VARYINGS,
        &SCENE_MOTION_BLUR_BINDINGS,
        SCENE_SCREEN_VERTEX_BODY,
        SCENE_MOTION_BLUR_HELPERS,
        SCENE_MOTION_NEAR_FRAGMENT_BODY,
    )
}

/// The motion blur (`viso_gpu_abi::scene::SceneProgram::MotionBlur`), as
/// `viso_gpu_abi::scene::shade_motion_blur` computes it.
pub fn scene_motion_blur_ir() -> ShaderIr {
    scene_program(
        SCENE_ATTRS,
        SCENE_SCREEN_VARYINGS,
        &SCENE_MOTION_BLUR_BINDINGS,
        SCENE_SCREEN_VERTEX_BODY,
        SCENE_MOTION_BLUR_HELPERS,
        SCENE_MOTION_BLUR_FRAGMENT_BODY,
    )
}

/// The scene's last pass (`viso_gpu_abi::scene::SceneProgram::Post`):
/// FXAA and the bloom, as `viso_gpu_abi::scene::shade_post` computes them.
pub fn scene_post_ir() -> ShaderIr {
    scene_program(
        SCENE_ATTRS,
        SCENE_SCREEN_VARYINGS,
        &SCENE_POST_BINDINGS,
        SCENE_SCREEN_VERTEX_BODY,
        SCENE_POST_HELPERS,
        SCENE_POST_FRAGMENT_BODY,
    )
}

/// The picture's metered brightness
/// (`viso_gpu_abi::scene::SceneProgram::Meter`), as
/// `viso_gpu_abi::scene::shade_meter` computes it.
pub fn scene_meter_ir() -> ShaderIr {
    scene_program(
        SCENE_ATTRS,
        SCENE_SCREEN_VARYINGS,
        &SCENE_POST_BINDINGS,
        SCENE_SCREEN_VERTEX_BODY,
        "",
        SCENE_METER_FRAGMENT_BODY,
    )
}

/// The mesh program over vertices that each carry a
/// `viso_gpu_abi::scene::VertexExtra`
/// (`viso_gpu_abi::scene::SceneProgram::ExtraMesh`): a second texture
/// coordinate set the material's maps may read, and a color multiplying
/// the base color.
pub fn scene_extra_ir() -> ShaderIr {
    scene_program(
        SCENE_EXTRA_ATTRS,
        SCENE_EXTRA_MESH_VARYINGS,
        &SCENE_MESH_BINDINGS,
        SCENE_EXTRA_VERTEX_BODY,
        SCENE_HELPERS,
        SCENE_EXTRA_FRAGMENT_BODY,
    )
}

/// The depth program of whole instances, dropping no fragment
/// (`viso_gpu_abi::scene::SceneProgram::WholeDepth`).
pub fn scene_whole_depth_ir() -> ShaderIr {
    scene_program(
        SCENE_ATTRS,
        SCENE_DEPTH_VARYINGS,
        &SCENE_DEPTH_BINDINGS,
        SCENE_WHOLE_DEPTH_VERTEX_BODY,
        "",
        SCENE_WHOLE_DEPTH_FRAGMENT_BODY,
    )
}

/// [`scene_whole_depth_ir`] over vertices with extras
/// (`viso_gpu_abi::scene::SceneProgram::WholeExtraDepth`).
pub fn scene_whole_extra_depth_ir() -> ShaderIr {
    scene_program(
        SCENE_EXTRA_ATTRS,
        SCENE_EXTRA_DEPTH_VARYINGS,
        &SCENE_DEPTH_BINDINGS,
        SCENE_WHOLE_EXTRA_DEPTH_VERTEX_BODY,
        "",
        SCENE_WHOLE_DEPTH_FRAGMENT_BODY,
    )
}

/// The depth program over vertices with extras
/// (`viso_gpu_abi::scene::SceneProgram::ExtraDepth`).
pub fn scene_extra_depth_ir() -> ShaderIr {
    scene_program(
        SCENE_EXTRA_ATTRS,
        SCENE_EXTRA_DEPTH_VARYINGS,
        &SCENE_DEPTH_BINDINGS,
        SCENE_EXTRA_DEPTH_VERTEX_BODY,
        reveal_helper!(),
        SCENE_EXTRA_DEPTH_FRAGMENT_BODY,
    )
}

/// The skinned mesh program over vertices with extras
/// (`viso_gpu_abi::scene::SceneProgram::ExtraSkinnedMesh`).
pub fn scene_extra_skinned_ir() -> ShaderIr {
    scene_program(
        SCENE_EXTRA_SKINNED_ATTRS,
        SCENE_EXTRA_MESH_VARYINGS,
        &SCENE_SKINNED_MESH_BINDINGS,
        SCENE_EXTRA_SKINNED_VERTEX_BODY,
        SCENE_HELPERS,
        SCENE_EXTRA_SKINNED_FRAGMENT_BODY,
    )
}

/// The mesh program for materials with a sheen or parallax
/// (`viso_gpu_abi::scene::SceneProgram::DetailMesh`): the mesh program's
/// layouts and bindings, its fragment with the paths of `shade_mesh` the
/// mesh program leaves out.
pub fn scene_detail_ir() -> ShaderIr {
    scene_program(
        SCENE_ATTRS,
        SCENE_MESH_VARYINGS,
        &SCENE_MESH_BINDINGS,
        SCENE_VERTEX_BODY,
        SCENE_HELPERS,
        SCENE_DETAIL_FRAGMENT_BODY,
    )
}

/// [`scene_detail_ir`] over a skinned mesh
/// (`viso_gpu_abi::scene::SceneProgram::DetailSkinnedMesh`).
pub fn scene_detail_skinned_ir() -> ShaderIr {
    scene_program(
        SCENE_SKINNED_ATTRS,
        SCENE_MESH_VARYINGS,
        &SCENE_SKINNED_MESH_BINDINGS,
        SCENE_SKINNED_VERTEX_BODY,
        SCENE_HELPERS,
        SCENE_DETAIL_SKINNED_FRAGMENT_BODY,
    )
}

/// [`scene_detail_ir`] over vertices with extras
/// (`viso_gpu_abi::scene::SceneProgram::DetailExtraMesh`).
pub fn scene_detail_extra_ir() -> ShaderIr {
    scene_program(
        SCENE_EXTRA_ATTRS,
        SCENE_EXTRA_MESH_VARYINGS,
        &SCENE_MESH_BINDINGS,
        SCENE_EXTRA_VERTEX_BODY,
        SCENE_HELPERS,
        SCENE_DETAIL_EXTRA_FRAGMENT_BODY,
    )
}

/// [`scene_detail_ir`] over a skinned mesh with extras
/// (`viso_gpu_abi::scene::SceneProgram::DetailExtraSkinnedMesh`).
pub fn scene_detail_extra_skinned_ir() -> ShaderIr {
    scene_program(
        SCENE_EXTRA_SKINNED_ATTRS,
        SCENE_EXTRA_MESH_VARYINGS,
        &SCENE_SKINNED_MESH_BINDINGS,
        SCENE_EXTRA_SKINNED_VERTEX_BODY,
        SCENE_HELPERS,
        SCENE_DETAIL_EXTRA_SKINNED_FRAGMENT_BODY,
    )
}

/// The mesh program of draws none of whose fragments is dropped
/// (`viso_gpu_abi::scene::SceneProgram::WholeMesh`): its fragment without
/// the discards a draw of whole, opaquely tinted instances in an opaque
/// material that is no sprite never takes, its vertex dropping the
/// instances that are not whole.
pub fn scene_whole_ir() -> ShaderIr {
    scene_program(
        SCENE_ATTRS,
        SCENE_MESH_VARYINGS,
        &SCENE_MESH_BINDINGS,
        SCENE_WHOLE_VERTEX_BODY,
        SCENE_HELPERS,
        SCENE_WHOLE_FRAGMENT_BODY,
    )
}

/// [`scene_whole_ir`] over vertices with extras
/// (`viso_gpu_abi::scene::SceneProgram::WholeExtraMesh`).
pub fn scene_whole_extra_ir() -> ShaderIr {
    scene_program(
        SCENE_EXTRA_ATTRS,
        SCENE_EXTRA_MESH_VARYINGS,
        &SCENE_MESH_BINDINGS,
        SCENE_WHOLE_EXTRA_VERTEX_BODY,
        SCENE_HELPERS,
        SCENE_WHOLE_EXTRA_FRAGMENT_BODY,
    )
}

/// [`scene_whole_ir`] in a material with a sheen or parallax
/// (`viso_gpu_abi::scene::SceneProgram::WholeDetailMesh`).
pub fn scene_whole_detail_ir() -> ShaderIr {
    scene_program(
        SCENE_ATTRS,
        SCENE_MESH_VARYINGS,
        &SCENE_MESH_BINDINGS,
        SCENE_WHOLE_VERTEX_BODY,
        SCENE_HELPERS,
        SCENE_WHOLE_DETAIL_FRAGMENT_BODY,
    )
}

/// [`scene_whole_detail_ir`] over vertices with extras
/// (`viso_gpu_abi::scene::SceneProgram::WholeDetailExtraMesh`).
pub fn scene_whole_detail_extra_ir() -> ShaderIr {
    scene_program(
        SCENE_EXTRA_ATTRS,
        SCENE_EXTRA_MESH_VARYINGS,
        &SCENE_MESH_BINDINGS,
        SCENE_WHOLE_EXTRA_VERTEX_BODY,
        SCENE_HELPERS,
        SCENE_WHOLE_DETAIL_EXTRA_FRAGMENT_BODY,
    )
}

/// The skinned depth program over vertices with extras
/// (`viso_gpu_abi::scene::SceneProgram::ExtraSkinnedDepth`).
pub fn scene_extra_skinned_depth_ir() -> ShaderIr {
    scene_program(
        SCENE_EXTRA_SKINNED_ATTRS,
        SCENE_EXTRA_DEPTH_VARYINGS,
        &SCENE_SKINNED_DEPTH_BINDINGS,
        SCENE_EXTRA_SKINNED_DEPTH_VERTEX_BODY,
        reveal_helper!(),
        SCENE_EXTRA_DEPTH_FRAGMENT_BODY,
    )
}

/// A view's motion vectors (`viso_gpu_abi::scene::SceneProgram::Motion`):
/// the depth program's vertex stage, then where the vertex was a fill ago;
/// each fragment where it is the view's surface writes how far it moved,
/// as `viso_gpu_abi::scene::shade_motion` computes it.
pub fn scene_motion_ir() -> ShaderIr {
    scene_program(
        SCENE_ATTRS,
        SCENE_MOTION_VARYINGS,
        &SCENE_MOTION_BINDINGS,
        SCENE_MOTION_VERTEX_BODY,
        "",
        SCENE_MOTION_FRAGMENT_BODY,
    )
}

/// The motion program over a skinned mesh
/// (`viso_gpu_abi::scene::SceneProgram::SkinnedMotion`).
pub fn scene_skinned_motion_ir() -> ShaderIr {
    scene_program(
        SCENE_SKINNED_ATTRS,
        SCENE_MOTION_VARYINGS,
        &SCENE_SKINNED_MOTION_BINDINGS,
        SCENE_SKINNED_MOTION_VERTEX_BODY,
        "",
        SCENE_MOTION_FRAGMENT_BODY,
    )
}

/// The motion program over vertices with extras
/// (`viso_gpu_abi::scene::SceneProgram::ExtraMotion`).
pub fn scene_extra_motion_ir() -> ShaderIr {
    scene_program(
        SCENE_EXTRA_ATTRS,
        SCENE_MOTION_VARYINGS,
        &SCENE_MOTION_BINDINGS,
        SCENE_MOTION_VERTEX_BODY,
        "",
        SCENE_MOTION_FRAGMENT_BODY,
    )
}

/// The skinned motion program over vertices with extras
/// (`viso_gpu_abi::scene::SceneProgram::ExtraSkinnedMotion`).
pub fn scene_extra_skinned_motion_ir() -> ShaderIr {
    scene_program(
        SCENE_EXTRA_SKINNED_ATTRS,
        SCENE_MOTION_VARYINGS,
        &SCENE_SKINNED_MOTION_BINDINGS,
        SCENE_SKINNED_MOTION_VERTEX_BODY,
        "",
        SCENE_MOTION_FRAGMENT_BODY,
    )
}

/// The scene lane's programs past its mesh program (the [`PrimitiveKind::Scene`]
/// built-in), in `viso_gpu_abi::scene::SceneProgram` order from code 1.
pub fn scene_program_irs() -> [ShaderIr; 72] {
    [
        scene_depth_ir(),
        scene_skinned_ir(),
        scene_skinned_depth_ir(),
        scene_sky_ir(),
        scene_ao_ir(),
        scene_ao_blur_ir(),
        scene_extra_ir(),
        scene_extra_depth_ir(),
        scene_extra_skinned_ir(),
        scene_extra_skinned_depth_ir(),
        scene_bloom_down_ir(),
        scene_bloom_up_ir(),
        scene_post_ir(),
        scene_taa_ir(),
        scene_motion_ir(),
        scene_skinned_motion_ir(),
        scene_extra_motion_ir(),
        scene_extra_skinned_motion_ir(),
        scene_gi_ir(),
        scene_meter_ir(),
        scene_dof_ir(),
        scene_dof_down_ir(),
        scene_dof_gather_ir(),
        scene_outline_ir(),
        scene_motion_streak_ir(),
        scene_motion_tile_ir(),
        scene_motion_near_ir(),
        scene_motion_blur_ir(),
        scene_shaft_march_ir(),
        scene_shafts_ir(),
        scene_ssr_ir(),
        scene_water_trace_ir(),
        scene_water_filter_ir(),
        scene_water_ir(),
        scene_grass_ir(),
        scene_glass_ir(),
        scene_behind_ir(),
        scene_particles_ir(),
        scene_decal_ir(),
        scene_detail_ir(),
        scene_detail_skinned_ir(),
        scene_detail_extra_ir(),
        scene_detail_extra_skinned_ir(),
        scene_trace_ir(),
        scene_trace_show_ir(),
        scene_trace_guide_ir(),
        scene_trace_filter_ir(),
        scene_lightmap_bake_ir(),
        scene_lightmap_dilate_ir(),
        scene_lightmap_lamp_ir(),
        scene_lightmap_pack_ir(),
        scene_ao_depth_down_ir(),
        scene_lightmap_mask_ir(),
        scene_lightmap_field_ir(),
        scene_grass_depth_ir(),
        scene_ssr_depth_down_ir(),
        scene_water_depth_ir(),
        scene_froxel_sum_ir(),
        scene_behind_blur_ir(),
        scene_skinned_glass_ir(),
        scene_extra_glass_ir(),
        scene_extra_skinned_glass_ir(),
        scene_probe_trace_ir(),
        scene_probe_gather_ir(),
        scene_probe_pack_ir(),
        scene_whole_ir(),
        scene_whole_extra_ir(),
        scene_whole_detail_ir(),
        scene_whole_detail_extra_ir(),
        scene_whole_depth_ir(),
        scene_whole_extra_depth_ir(),
        scene_water_lit_ir(),
    ]
}

/// Every program's IR: the built-ins, then the scene lane's other programs —
/// the set the portable codegens and their oracles cover.
pub fn every_ir() -> Vec<ShaderIr> {
    builtin_irs()
        .into_iter()
        .chain(scene_program_irs())
        .collect()
}

/// Every built-in's IR, in [`PrimitiveKind`] declaration order.
pub fn builtin_irs() -> [ShaderIr; 22] {
    [
        quad_ir(),
        image_ir(),
        blur_ir(),
        color_transform_ir(),
        advanced_blend_ir(),
        material_ir(),
        glyphrun_ir(),
        mtsdf_ir(),
        mesh_ir(),
        analytic_rrect_ir(),
        analytic_shadow_ir(),
        analytic_ellipse_ir(),
        analytic_capsule_ir(),
        analytic_line_ir(),
        gradient_ir(),
        scene_ir(),
        output_encode_ir(),
        line_mesh_ir(),
        curves_ir(),
        projected_ir(),
        layer_filter_ir(),
        paint_mesh_ir(),
    ]
}

// The verbatim per-primitive body math. Each string is the exact statement block
// between `vertex_main`/`fragment_main`'s braces (or, for `helpers`, a run of
// free-standing functions) as the hand-written built-in shipped it, so the
// generated declarations plus these fragments reproduce the historical MSL
// byte-for-byte. Codegen indents each non-empty line by four spaces and frames it
// with the generated signature, so the fragments are stored *un*indented and
// without their braces.

const QUAD_VERTEX_BODY: &str = "\
InstanceIn inst = instances[iid];

// The quad's corner: `vid` 0..4 at (vid & 1, vid >> 1).
float2 corner = float2(float(vid & 1u), float(vid >> 1u));

float2 pos = float2(inst.rect_pos);
float2 size = float2(inst.rect_size);
// Half a device pixel past each edge holds the AA ramp, widened by a place
// that shrinks the draw.
float shrink = min(length(float2(u.axis_x)), length(float2(u.axis_y)))
    * min(u.density.x, u.density.y);
float2 pad = float2(0.5 / max(shrink, 0.0625));
float2 pixel = pos - pad + corner * (size + 2.0 * pad);

// Pixel-space (top-left origin) → NDC. Y is flipped for Metal.
float2 vp = float2(u.viewport);
float2 at = float2(u.axis_x) * pixel.x + float2(u.axis_y) * pixel.y + float2(u.shift);
float2 ndc = float2(at.x / vp.x * 2.0 - 1.0,
                    1.0 - at.y / vp.y * 2.0);

VOut out;
out.position = float4(ndc, 0.0, 1.0);
out.local = pixel - (pos + size * 0.5);
out.half_size = size * 0.5;
out.radius = inst.radius;
out.border_width = inst.border_width;
// The colors in half floats: what the tiler stores for each corner is
// what it spends, and a byte-deep target cannot tell them from floats.
float4 fill_color = float4(inst.color);
float4 edge_color = float4(inst.border_color);
out.colors = uint4(pack_half2(fill_color.xy), pack_half2(fill_color.zw),
                   pack_half2(edge_color.xy), pack_half2(edge_color.zw));
return out;";

const QUAD_HELPERS: &str = concat!(
    "\
// Signed distance to a rounded box (IQ), negative inside. `k` is the doubled,
// clamped corner radius.
// `half_ext` is the box's half-extents. (Do not name it `half` — that is a
// reserved MSL type name, the 16-bit float.)
static inline float box_sdf(float2 p, float2 center, float2 half_ext, float k) {
    float2 q = abs(p - center) - (half_ext - k);
    float2 mx = max(q, float2(0.0));
    return length(mx) + min(max(q.x, q.y), 0.0) - k;
}
",
    "\n\n",
    view_aa_helper!(),
    "\n\n",
    clip_helper!()
);

const QUAD_FRAGMENT_BODY: &str = "\
float k = min(2.0 * in.radius, min(in.half_size.x, in.half_size.y));
float d = box_sdf(in.local, float2(0.0), in.half_size, k);

// Coverage: a ramp one device pixel wide, centred on the edge.
float aa = view_aa(u.axis_x, u.axis_y, u.density);
float fill_cov = clamp(0.5 - d * aa, 0.0, 1.0);

// Fill, premultiplied: a band the border's width inside the edge takes the
// border over the fill (both premultiplied source-over), the rest the fill.
float4 color = float4(unpack_half2(in.colors.x), unpack_half2(in.colors.y));
float4 fill = float4(color.rgb * color.a, color.a);
float4 src = fill * fill_cov;
if (in.border_width > 0.0) {
    float inner = clamp(0.5 - (d + in.border_width) * aa, 0.0, 1.0);
    float4 border_color = float4(unpack_half2(in.colors.z), unpack_half2(in.colors.w));
    float4 border = float4(border_color.rgb * border_color.a, border_color.a);
    src = fill * inner + (border + fill * (1.0 - border_color.a)) * (fill_cov - inner);
}
return src * clip_cover(in.position.xy, u.density, u.clip_shapes, u.clip_rect, u.clip_radii, u.outer_rect, u.outer_radii);";

/// The device pixels a unit of the draw spans (`view_aa`, inlined: helpers
/// follow the vertex entry) and the depth of the draw's quad `iid`: exact,
/// the later the nearer, from `1 - 2^-24` on.
macro_rules! quad_depth_prelude {
    () => {
        "\
InstanceIn inst = instances[iid];

// The quad's corner: `vid` 0..4 at (vid & 1, vid >> 1).
float2 corner = float2(float(vid & 1u), float(vid >> 1u));

float2 pos = float2(inst.rect_pos);
float2 size = float2(inst.rect_size);
float2 half_size = size * 0.5;
float k = min(2.0 * inst.radius, min(half_size.x, half_size.y));

// Device pixels a unit of the draw spans.
float2 ax = float2(u.axis_x);
float2 ay = float2(u.axis_y);
float det = ax.x * ay.y - ax.y * ay.x;
float2 dx = float2(ay.y, -ax.y) / u.density.x;
float2 dy = float2(-ay.x, ax.x) / u.density.y;
float aa = abs(det) * rsqrt(0.5 * (dot(dx, dx) + dot(dy, dy)));

// Its depth: whole numbers below 2^24 are exact, so the core and the edge
// of a quad land on the same depth.
float z = (16777215.0 - (u.clip_rect.x + float(iid))) * (1.0 / 16777216.0);
float2 vp = float2(u.viewport);
"
    };
}

const QUAD_CORE_VERTEX_BODY: &str = concat!(
    quad_depth_prelude!(),
    "
// The core: inset until the fill covers it whole, a device pixel past where
// coverage reaches one, the border inside and the corners' round cut off.
float m = inst.border_width + 1.0 / max(aa, 1e-6);
float inset = max(m, k * 0.29289322 + m * 0.70710678);
float2 inner = half_size - inset;
uint2 fill = uint2(pack_half2(float4(inst.color).xy), pack_half2(float4(inst.color).zw));

VOut out;
out.color = fill;
if (unpack_half2(fill.y).y < 1.0 || inner.x <= 0.0 || inner.y <= 0.0) {
    // Not opaque, or no core: no area.
    out.position = float4(-2.0, -2.0, 0.0, 1.0);
    return out;
}
float2 pixel = pos + half_size - inner + corner * (2.0 * inner);
float2 at = ax * pixel.x + ay * pixel.y + float2(u.shift);
out.position = float4(at.x / vp.x * 2.0 - 1.0, 1.0 - at.y / vp.y * 2.0, z, 1.0);
return out;"
);

const QUAD_OCTAGON_VERTEX_BODY: &str = concat!(
    quad_depth_prelude!(),
    "
// The core: the rounded box shrunk a device pixel past where coverage
// reaches one, the border inside, its corners' arcs cut by the octagon of
// their 22.5° and 67.5° points; `vid` 0..8 goes round it from 22.5°.
float m = inst.border_width + 1.0 / max(aa, 1e-6);
float rho = max(k - m, 0.0);
float2 inner = half_size - m;
float2 center = inner - rho;
uint2 fill = uint2(pack_half2(float4(inst.color).xy), pack_half2(float4(inst.color).zw));

VOut out;
out.color = fill;
if (unpack_half2(fill.y).y < 1.0 || center.x < 0.0 || center.y < 0.0) {
    // Not opaque, or no core: no area.
    out.position = float4(-2.0, -2.0, 0.0, 1.0);
    return out;
}
bool steep = ((vid + 1u) & 2u) != 0u;
float2 dir = steep ? float2(0.38268343, 0.92387953) : float2(0.92387953, 0.38268343);
float2 side = float2(((vid + 2u) & 4u) != 0u ? -1.0 : 1.0, (vid & 4u) != 0u ? -1.0 : 1.0);
float2 pixel = pos + half_size + side * (center + rho * dir);
float2 at = ax * pixel.x + ay * pixel.y + float2(u.shift);
out.position = float4(at.x / vp.x * 2.0 - 1.0, 1.0 - at.y / vp.y * 2.0, z, 1.0);
return out;"
);

const QUAD_CORE_FRAGMENT_BODY: &str = "\
// Opaque: what the edge's blend leaves where the fill covers whole.
return float4(unpack_half2(in.color.x), unpack_half2(in.color.y));";

const QUAD_EDGE_VERTEX_BODY: &str = concat!(
    quad_depth_prelude!(),
    "
// Half a device pixel past each edge holds the AA ramp, widened by a place
// that shrinks the draw.
float shrink = min(length(ax), length(ay)) * min(u.density.x, u.density.y);
float2 pad = float2(0.5 / max(shrink, 0.0625));
float2 pixel = pos - pad + corner * (size + 2.0 * pad);
float2 at = ax * pixel.x + ay * pixel.y + float2(u.shift);

VOut out;
out.position = float4(at.x / vp.x * 2.0 - 1.0, 1.0 - at.y / vp.y * 2.0, z, 1.0);
out.local = (pixel - (pos + half_size)) * aa;
out.core = (half_size - k) * aa;
out.corner = k * aa;
out.border_width = inst.border_width * aa;
float4 fill_color = float4(inst.color);
float4 edge_color = float4(inst.border_color);
out.colors = uint4(pack_half2(fill_color.xy), pack_half2(fill_color.zw),
                   pack_half2(edge_color.xy), pack_half2(edge_color.zw));
return out;"
);

const QUAD_EDGE_FRAGMENT_BODY: &str = "\
// The rounded box's signed distance, in device pixels.
float2 q = abs(in.local) - in.core;
float d = length(max(q, float2(0.0))) + min(max(q.x, q.y), 0.0) - in.corner;

// Coverage: a ramp one device pixel wide, centred on the edge.
float fill_cov = clamp(0.5 - d, 0.0, 1.0);

// Fill, premultiplied: a band the border's width inside the edge takes the
// border over the fill (both premultiplied source-over), the rest the fill.
float4 color = float4(unpack_half2(in.colors.x), unpack_half2(in.colors.y));
float4 fill = float4(color.rgb * color.a, color.a);
float4 src = fill * fill_cov;
if (in.border_width > 0.0) {
    float inner = clamp(0.5 - (d + in.border_width), 0.0, 1.0);
    float4 border_color = float4(unpack_half2(in.colors.z), unpack_half2(in.colors.w));
    float4 border = float4(border_color.rgb * border_color.a, border_color.a);
    src = fill * inner + (border + fill * (1.0 - border_color.a)) * (fill_cov - inner);
}
return src;";

const ANALYTIC_RRECT_VERTEX_BODY: &str = "\
InstanceIn inst = instances[iid];

// The quad's corner: `vid` 0..4 at (vid & 1, vid >> 1).
float2 corner = float2(float(vid & 1u), float(vid >> 1u));

float2 pos = float2(inst.rect_pos);
float2 size = float2(inst.rect_size);
// Half a device pixel past each edge holds the AA ramp, widened by a place
// that shrinks the draw.
float shrink = min(length(float2(u.axis_x)), length(float2(u.axis_y)))
    * min(u.density.x, u.density.y);
float2 pad = float2(0.5 / max(shrink, 0.0625));
float2 pixel = pos - pad + corner * (size + 2.0 * pad);

// Pixel-space (top-left origin) → NDC. Y is flipped for Metal.
float2 vp = float2(u.viewport);
float2 at = float2(u.axis_x) * pixel.x + float2(u.axis_y) * pixel.y + float2(u.shift);
float2 ndc = float2(at.x / vp.x * 2.0 - 1.0,
                    1.0 - at.y / vp.y * 2.0);

VOut out;
out.position = float4(ndc, 0.0, 1.0);
out.local = pixel;
out.half_size = size * 0.5;
out.center = pos + size * 0.5;
out.radius = float4(inst.radius);
out.border_width = inst.border_width;
out.color = float4(inst.color);
out.border_color = float4(inst.border_color);
out.shape = inst.shape;
return out;";

const ANALYTIC_RRECT_HELPERS: &str = concat!(view_aa_helper!(), "\n\n", clip_helper!());

const ANALYTIC_RRECT_FRAGMENT_BODY: &str = "\
// Coverage: a ramp one device pixel wide, centred on the edge.
float aa = view_aa(u.axis_x, u.axis_y, u.density);
float d = 0.0;
float fill_cov = 0.0;
if (in.shape > 8.5) {
    fill_cov = rounded_cover(in.local, in.center, in.half_size, in.radius, in.shape, aa);
} else {
    d = rounded_sdf(in.local, in.center, in.half_size, in.radius, in.shape);
    fill_cov = clamp(0.5 - d * aa, 0.0, 1.0);
}

// Fill, premultiplied: a band the border's width inside the edge takes the
// border over the fill (both premultiplied source-over), the rest the fill.
float4 fill = float4(in.color.rgb * in.color.a, in.color.a);
float4 src = fill * fill_cov;
if (in.border_width > 0.0) {
    float inner = 0.0;
    if (in.shape > 8.5) {
        // A smooth corner's inner edge is the curve of its radius less
        // the border, not its outer curve moved in.
        float w = in.border_width;
        if (fill_cov > 0.0) {
            inner = rounded_cover(in.local, in.center, max(in.half_size - w, float2(0.0)),
                                  max(in.radius - 0.5 * w, float4(0.0)), in.shape, aa);
        }
    } else {
        inner = clamp(0.5 - (d + in.border_width) * aa, 0.0, 1.0);
    }
    float4 border = float4(in.border_color.rgb * in.border_color.a, in.border_color.a);
    src = fill * inner + (border + fill * (1.0 - in.border_color.a)) * (fill_cov - inner);
}
return src * clip_cover(in.position.xy, u.density, u.clip_shapes, u.clip_rect, u.clip_radii, u.outer_rect, u.outer_radii);";

const ANALYTIC_SHADOW_VERTEX_BODY: &str = "\
InstanceIn inst = instances[iid];

// Two triangles over the padded quad. The pad must enclose the whole soft
// footprint: the blur reaches ~3 sigma past the edge, spread grows the
// silhouette, and the offset slides it — so pad = 3*sigma + spread + |offset|
// on each axis (plus 1px for the AA fallback of a spread-only shadow).
float2 corner = float2(float(vid & 1u), float(vid >> 1u));

float2 pos = float2(inst.rect_pos);
float2 size = float2(inst.rect_size);
float reach = 3.0 * inst.sigma + max(inst.spread, 0.0) + 1.0;
float2 pad = float2(reach, reach) + abs(float2(inst.offset));
float2 pixel = pos - pad + corner * (size + 2.0 * pad);

// Pixel-space (top-left origin) → NDC. Y is flipped for Metal.
float2 vp = float2(u.viewport);
float2 at = float2(u.axis_x) * pixel.x + float2(u.axis_y) * pixel.y + float2(u.shift);
float2 ndc = float2(at.x / vp.x * 2.0 - 1.0,
                    1.0 - at.y / vp.y * 2.0);

VOut out;
out.position = float4(ndc, 0.0, 1.0);
out.local = pixel;
out.half_size = size * 0.5;
out.center = pos + size * 0.5;
out.radius = float4(inst.radius);
out.offset = float2(inst.offset);
out.sigma = inst.sigma;
out.spread = inst.spread;
out.shape = inst.shape;
out.inner = inst.inner;
out.color = float4(inst.color);
return out;";

const ANALYTIC_SHADOW_HELPERS: &str = concat!(
    "\
// Signed distance to a rounded box, negative inside. `radii` is per corner
// (left-top, right-top, right-bottom, left-bottom); the sample's quadrant picks
// the active radius, clamped so it never exceeds the smaller full extent.
// `half_ext` is the box half-extents. (Never name it `half` — that is the
// reserved MSL 16-bit float type.)
static inline float shadow_rrect_sdf(float2 p, float2 half_ext, float4 radii) {
    float r = p.x < 0.0 ? (p.y < 0.0 ? radii.x : radii.w)
                        : (p.y < 0.0 ? radii.y : radii.z);
    float k = min(2.0 * r, min(half_ext.x, half_ext.y));
    float2 q = abs(p) - (half_ext - k);
    float2 mx = max(q, float2(0.0));
    return length(mx) + min(max(q.x, q.y), 0.0) - k;
}

// Signed distance to an axis-aligned ellipse inscribed in the box, negative
// inside: normalize the sample by the per-axis radii, offset by the unit
// circle, then scale back by the smaller radius. Matches the analytic-ellipse
// family's `ellipse_sdf`.
static inline float shadow_ellipse_sdf(float2 p, float2 half_ext) {
    float2 r = max(half_ext, float2(1e-4));
    float2 n = p / r;
    return (length(n) - 1.0) * min(r.x, r.y);
}

// Signed distance to a horizontal or vertical capsule (stadium): a rounded box
// whose corner radius equals the smaller half-extent, so the short axis is a
// pair of semicircle caps.
static inline float shadow_capsule_sdf(float2 p, float2 half_ext) {
    float r = min(half_ext.x, half_ext.y);
    float2 q = abs(p) - (half_ext - float2(r));
    float2 mx = max(q, float2(0.0));
    return length(mx) + min(max(q.x, q.y), 0.0) - r;
}

// Selected shadow silhouette SDF at a rect-centered sample. 0=rounded box,
// 1=ellipse, 2=capsule.
static inline float shadow_sdf(uint shape, float2 p, float2 half_ext, float4 radii) {
    if (shape == 1u) { return shadow_ellipse_sdf(p, half_ext); }
    if (shape == 2u) { return shadow_capsule_sdf(p, half_ext); }
    return shadow_rrect_sdf(p, half_ext, radii);
}

// Abramowitz & Stegun 7.1.26 error-function approximation (|error| < 1.5e-7).
static inline float erf_approx(float x) {
    float s = sign(x);
    float ax = abs(x);
    float t = 1.0 / (1.0 + 0.3275911 * ax);
    float y = 1.0 - (((((1.061405429 * t - 1.453152027) * t) + 1.421413741) * t
                    - 0.284496736) * t + 0.254829592) * t * exp(-ax * ax);
    return s * y;
}",
    "\n\n",
    view_aa_helper!(),
    "\n\n",
    clip_helper!()
);

const ANALYTIC_SHADOW_FRAGMENT_BODY: &str = "\
// Sample in rect-centered space, shifted opposite the shadow offset so the
// silhouette lands at +offset on screen.
float2 p = in.local - in.center - in.offset;
float aa = view_aa(u.axis_x, u.axis_y, u.density);
float cov;
if (in.inner != 0u) {
    // An inner shadow falls inside the box, outside its hole: the box moved by
    // the offset and shrunk by the spread, its corners with it. Coverage is the
    // complement of the hole's blurred silhouette (Phi(d/sigma), or a
    // device-pixel ramp for a near-zero sigma), cut to the box's own edge.
    float2 hole_ext = max(in.half_size - float2(in.spread), float2(0.0));
    float4 hole_radius = max(in.radius - float4(in.spread), float4(0.0));
    float dh = shadow_sdf(in.shape, p, hole_ext, hole_radius);
    float outside;
    if (in.sigma > 0.01) {
        outside = 0.5 * (1.0 + erf_approx(dh / (1.4142135 * in.sigma)));
    } else {
        outside = 1.0 - clamp(0.5 - dh * aa, 0.0, 1.0);
    }
    float db = shadow_sdf(in.shape, in.local - in.center, in.half_size, in.radius);
    cov = outside * clamp(0.5 - db * aa, 0.0, 1.0);
} else {
    // An outer drop shadow fills the silhouette grown by the spread and fades
    // outward: 1 - Phi(d/sigma) = 0.5*(1 - erf(d/(sqrt2*sigma))), or a
    // device-pixel ramp for a near-zero sigma.
    float2 half_ext = max(in.half_size + float2(in.spread), float2(0.0));
    float d = shadow_sdf(in.shape, p, half_ext, in.radius);
    if (in.sigma > 0.01) {
        cov = 0.5 * (1.0 - erf_approx(d / (1.4142135 * in.sigma)));
    } else {
        cov = clamp(0.5 - d * aa, 0.0, 1.0);
    }
}
cov = clamp(cov, 0.0, 1.0);

// Premultiplied source-over.
float fa = in.color.a * cov;
return float4(in.color.rgb * fa, fa) * clip_cover(in.position.xy, u.density, u.clip_shapes, u.clip_rect, u.clip_radii, u.outer_rect, u.outer_radii);";

const ANALYTIC_ELLIPSE_VERTEX_BODY: &str = "\
InstanceIn inst = instances[iid];

// The quad's corner: `vid` 0..4 at (vid & 1, vid >> 1).
float2 corner = float2(float(vid & 1u), float(vid >> 1u));

float2 pos = float2(inst.rect_pos);
float2 size = float2(inst.rect_size);
// Half a device pixel past each edge holds the AA ramp, widened by a place
// that shrinks the draw.
float shrink = min(length(float2(u.axis_x)), length(float2(u.axis_y)))
    * min(u.density.x, u.density.y);
float2 pad = float2(0.5 / max(shrink, 0.0625));
float2 pixel = pos - pad + corner * (size + 2.0 * pad);

// Pixel-space (top-left origin) → NDC. Y is flipped for Metal.
float2 vp = float2(u.viewport);
float2 at = float2(u.axis_x) * pixel.x + float2(u.axis_y) * pixel.y + float2(u.shift);
float2 ndc = float2(at.x / vp.x * 2.0 - 1.0,
                    1.0 - at.y / vp.y * 2.0);

VOut out;
out.position = float4(ndc, 0.0, 1.0);
out.local = pixel;
out.half_size = size * 0.5;
out.center = pos + size * 0.5;
out.border_width = inst.border_width;
out.color = float4(inst.color);
out.border_color = float4(inst.border_color);
return out;";

const ANALYTIC_ELLIPSE_HELPERS: &str = concat!(
    "\
// Signed distance to an axis-aligned ellipse, negative inside. The point is
// normalized by the per-axis radii and offset by the unit circle, then scaled
// back by the smaller radius to approximate pixel-space distance for the AA
// ramp. `radii` are the ellipse's half-extents.
static inline float ellipse_sdf(float2 p, float2 center, float2 radii) {
    float2 n = (p - center) / radii;
    return (length(n) - 1.0) * min(radii.x, radii.y);
}
",
    "\n\n",
    view_aa_helper!(),
    "\n\n",
    clip_helper!()
);

const ANALYTIC_ELLIPSE_FRAGMENT_BODY: &str = "\
float d = ellipse_sdf(in.local, in.center, in.half_size);

// Coverage: a ramp one device pixel wide, centred on the edge.
float aa = view_aa(u.axis_x, u.axis_y, u.density);
float fill_cov = clamp(0.5 - d * aa, 0.0, 1.0);

// Fill, premultiplied: a band the border's width inside the edge takes the
// border over the fill (both premultiplied source-over), the rest the fill.
float4 fill = float4(in.color.rgb * in.color.a, in.color.a);
float4 src = fill * fill_cov;
if (in.border_width > 0.0) {
    float inner = clamp(0.5 - (d + in.border_width) * aa, 0.0, 1.0);
    float4 border = float4(in.border_color.rgb * in.border_color.a, in.border_color.a);
    src = fill * inner + (border + fill * (1.0 - in.border_color.a)) * (fill_cov - inner);
}
return src * clip_cover(in.position.xy, u.density, u.clip_shapes, u.clip_rect, u.clip_radii, u.outer_rect, u.outer_radii);";

const ANALYTIC_CAPSULE_VERTEX_BODY: &str = "\
InstanceIn inst = instances[iid];

// The quad's corner: `vid` 0..4 at (vid & 1, vid >> 1).
float2 corner = float2(float(vid & 1u), float(vid >> 1u));

float2 pos = float2(inst.rect_pos);
float2 size = float2(inst.rect_size);
// Half a device pixel past each edge holds the AA ramp, widened by a place
// that shrinks the draw.
float shrink = min(length(float2(u.axis_x)), length(float2(u.axis_y)))
    * min(u.density.x, u.density.y);
float2 pad = float2(0.5 / max(shrink, 0.0625));
float2 pixel = pos - pad + corner * (size + 2.0 * pad);

// Pixel-space (top-left origin) → NDC. Y is flipped for Metal.
float2 vp = float2(u.viewport);
float2 at = float2(u.axis_x) * pixel.x + float2(u.axis_y) * pixel.y + float2(u.shift);
float2 ndc = float2(at.x / vp.x * 2.0 - 1.0,
                    1.0 - at.y / vp.y * 2.0);

VOut out;
out.position = float4(ndc, 0.0, 1.0);
out.local = pixel;
out.half_size = size * 0.5;
out.center = pos + size * 0.5;
out.border_width = inst.border_width;
out.color = float4(inst.color);
out.border_color = float4(inst.border_color);
return out;";

const ANALYTIC_CAPSULE_HELPERS: &str = concat!(
    "\
// Signed distance to a capsule (stadium), negative inside. The corner radius is
// the smaller half-extent, so the short axis rounds into a semicircle and the
// long axis stays straight — a pill. This is the rounded-box SDF with the radius
// pinned to `min(half_ext.x, half_ext.y)`. `half_ext` is the box's half-extents.
// (Do not name it `half` — that is a reserved MSL type name, the 16-bit float.)
static inline float capsule_sdf(float2 p, float2 center, float2 half_ext) {
    float k = min(half_ext.x, half_ext.y);
    float2 q = abs(p - center) - (half_ext - k);
    float2 mx = max(q, float2(0.0));
    return length(mx) + min(max(q.x, q.y), 0.0) - k;
}
",
    "\n\n",
    view_aa_helper!(),
    "\n\n",
    clip_helper!()
);

const ANALYTIC_CAPSULE_FRAGMENT_BODY: &str = "\
float d = capsule_sdf(in.local, in.center, in.half_size);

// Coverage: a ramp one device pixel wide, centred on the edge.
float aa = view_aa(u.axis_x, u.axis_y, u.density);
float fill_cov = clamp(0.5 - d * aa, 0.0, 1.0);

// Fill, premultiplied: a band the border's width inside the edge takes the
// border over the fill (both premultiplied source-over), the rest the fill.
float4 fill = float4(in.color.rgb * in.color.a, in.color.a);
float4 src = fill * fill_cov;
if (in.border_width > 0.0) {
    float inner = clamp(0.5 - (d + in.border_width) * aa, 0.0, 1.0);
    float4 border = float4(in.border_color.rgb * in.border_color.a, in.border_color.a);
    src = fill * inner + (border + fill * (1.0 - in.border_color.a)) * (fill_cov - inner);
}
return src * clip_cover(in.position.xy, u.density, u.clip_shapes, u.clip_rect, u.clip_radii, u.outer_rect, u.outer_radii);";

const ANALYTIC_LINE_VERTEX_BODY: &str = "\
InstanceIn inst = instances[iid];

// A line has no axis-aligned rect: derive a bounding quad rotated along the
// segment direction. `t` runs 0→1 along the segment, `s` runs -1→+1 across it.
// The quad's corner: `vid` 0..4 at (vid & 1, 2 * (vid >> 1) - 1).
float2 ts = float2(float(vid & 1u), float(vid >> 1u) * 2.0 - 1.0);

float2 p0 = float2(inst.p0);
float2 p1 = float2(inst.p1);
float hw = inst.width * 0.5;

// Segment direction and normal. A degenerate (zero-length) segment falls back
// to +x so the quad stays well-formed and the SDF still renders the caps.
float2 delta = p1 - p0;
float len = length(delta);
float2 dir = len > 0.0 ? delta / len : float2(1.0, 0.0);
float2 nrm = float2(-dir.y, dir.x);

// Square/round caps extend the geometry by a half-width past each end; butt
// caps do not. Pad each side (along and across) by 1px for the AA ramp; the
// border lies inside the edge.
float cap_ext = inst.cap == 0u ? 0.0 : hw;
float pad = 1.0;
float2 endpoint = p0 + dir * (ts.x * len);
float along = ts.x < 0.5 ? -(cap_ext + pad) : (cap_ext + pad);
float2 pixel = endpoint + dir * along + nrm * (ts.y * (hw + pad));

// Pixel-space (top-left origin) → NDC. Y is flipped for Metal.
float2 vp = float2(u.viewport);
float2 at = float2(u.axis_x) * pixel.x + float2(u.axis_y) * pixel.y + float2(u.shift);
float2 ndc = float2(at.x / vp.x * 2.0 - 1.0,
                    1.0 - at.y / vp.y * 2.0);

VOut out;
out.position = float4(ndc, 0.0, 1.0);
out.local = pixel;
out.seg_a = p0;
out.seg_b = p1;
out.half_width = hw;
out.cap = inst.cap;
out.join = inst.join;
out.miter_limit = inst.miter_limit;
out.color = float4(inst.color);
out.border_width = inst.border_width;
out.border_color = float4(inst.border_color);
return out;";

const ANALYTIC_LINE_HELPERS: &str = concat!(
    "\
// Signed distance to a line segment of half-width `hw` (IQ): project the sample
// onto the segment (clamped to its endpoints), then take the distance to that
// nearest point minus the half-width. Negative inside. This alone yields round
// caps (the endpoint projection rounds naturally).
static inline float segment_sdf(float2 p, float2 a, float2 b, float hw) {
    float2 pa = p - a;
    float2 ba = b - a;
    float denom = dot(ba, ba);
    float h = denom > 0.0 ? clamp(dot(pa, ba) / denom, 0.0, 1.0) : 0.0;
    return length(pa - ba * h) - hw;
}

// Signed distance for a butt or square cap: the box along the segment, its
// half-width across and reaching `cap_ext` past each end — a half-width for a
// square cap, flush for a butt one — so the ends are flat and square-cornered.
static inline float capped_segment_sdf(float2 p, float2 a, float2 b, float hw, float cap_ext) {
    float2 ba = b - a;
    float len = length(ba);
    float2 dir = len > 0.0 ? ba / len : float2(1.0, 0.0);
    float2 rel = p - (a + b) * 0.5;
    float2 q = float2(abs(dot(rel, dir)) - (len * 0.5 + cap_ext),
                      abs(dot(rel, float2(-dir.y, dir.x))) - hw);
    return length(max(q, float2(0.0, 0.0))) + min(max(q.x, q.y), 0.0);
}
",
    "\n\n",
    view_aa_helper!(),
    "\n\n",
    clip_helper!()
);

const ANALYTIC_LINE_FRAGMENT_BODY: &str = "\
// Round cap (cap==2) is the bare segment SDF; butt (0) and square (1) are the
// box along the segment, flush or reaching a half-width past each end.
float d;
if (in.cap == 2u) {
    d = segment_sdf(in.local, in.seg_a, in.seg_b, in.half_width);
} else {
    float cap_ext = in.cap == 1u ? in.half_width : 0.0;
    d = capped_segment_sdf(in.local, in.seg_a, in.seg_b, in.half_width, cap_ext);
}

// Coverage: a ramp one device pixel wide, centred on the edge.
float aa = view_aa(u.axis_x, u.axis_y, u.density);
float fill_cov = clamp(0.5 - d * aa, 0.0, 1.0);

// Fill, premultiplied: a band the border's width inside the edge takes the
// border over the fill (both premultiplied source-over), the rest the fill.
float4 fill = float4(in.color.rgb * in.color.a, in.color.a);
float4 src = fill * fill_cov;
if (in.border_width > 0.0) {
    float inner = clamp(0.5 - (d + in.border_width) * aa, 0.0, 1.0);
    float4 border = float4(in.border_color.rgb * in.border_color.a, in.border_color.a);
    src = fill * inner + (border + fill * (1.0 - in.border_color.a)) * (fill_cov - inner);
}
return src * clip_cover(in.position.xy, u.density, u.clip_shapes, u.clip_rect, u.clip_radii, u.outer_rect, u.outer_radii);";

const IMAGE_VERTEX_BODY: &str = "\
InstanceIn inst = instances[iid];

float2 corner = float2(float(vid & 1u), float(vid >> 1u));

float2 pos = float2(inst.rect_pos);
float2 size = float2(inst.rect_size);
float2 pixel = pos + corner * size;

// Turned about the rect's centre by (cos, sin), as a step off the upright
// corner, so an upright draw (1, 0) lands on exactly that corner.
float2 turn = float2(inst.turn);
float2 off = pixel - (pos + size * 0.5);
float2 turned = pixel + float2(off.x * (turn.x - 1.0) - off.y * turn.y,
                               off.x * turn.y + off.y * (turn.x - 1.0));

float2 vp = float2(u.viewport);
float2 at = float2(u.axis_x) * turned.x + float2(u.axis_y) * turned.y + float2(u.shift);
float2 ndc = float2(at.x / vp.x * 2.0 - 1.0,
                    1.0 - at.y / vp.y * 2.0);

VOut out;
out.position = float4(ndc, 0.0, 1.0);
out.uv = float2(inst.uv_pos) + corner * float2(inst.uv_size);
out.tint = float4(inst.color);
out.local = pixel;
out.mask_center = float2(inst.mask_pos) + float2(inst.mask_size) * 0.5;
out.mask_half = float2(inst.mask_size) * 0.5;
out.mask_radius = float4(inst.mask_radius);
out.mask_shape = inst.mask_shape;
out.tone = float2(inst.tone);
out.slot = inst.slot;
out.recolor = inst.recolor;
return out;";

const IMAGE_HELPERS: &str = concat!(
    view_aa_helper!(),
    "\n\n",
    clip_helper!(),
    "\n\n",
    "\
// Light relative to SDR white (203 nits) as its PQ code, and back.
static inline float pq_of(float l) {
    float y = pow(max(l * 0.0203, 0.0), 0.1593017578125);
    return pow((0.8359375 + 18.8515625 * y) / (1.0 + 18.6875 * y), 78.84375);
}

static inline float light_of_pq(float e) {
    float p = pow(max(e, 0.0), 0.0126833135);
    return pow(max(p - 0.8359375, 0.0) / (18.8515625 - 18.6875 * p), 6.277394636) * 49.26108374;
}

// Light `v` of a texture reaching `peak` brought within `shown`: unchanged
// below the knee, rolled off above it so `peak` lands on `shown`, in PQ's
// perceptual space.
static inline float tone_curve(float v, float peak, float shown) {
    float top = pq_of(peak);
    float e = pq_of(min(v, peak)) / top;
    float most = pq_of(shown) / top;
    float knee = 1.5 * most - 0.5;
    if (e > knee) {
        float t = (e - knee) / (1.0 - knee);
        float t2 = t * t;
        float t3 = t2 * t;
        e = (2.0 * t3 - 3.0 * t2 + 1.0) * knee + (t3 - 2.0 * t2 + t) * (1.0 - knee) + (3.0 * t2 - 2.0 * t3) * most;
    }
    return light_of_pq(e * top);
}"
);

const IMAGE_FRAGMENT_BODY: &str = "\
// Texel is premultiplied linear (Viso texture convention). Scale it by the
// straight tint's premultiplied form: rgb by (tint.rgb * tint.a), a by
// tint.a — keeping the result premultiplied.
float4 texel = tex.sample(samp, in.uv);
// An HDR texture's highlights past what the display shows roll off into
// it, by each texel's brightest channel so its hue holds.
if (in.tone.x > 0.0) {
    float m = max(max(texel.r, texel.g), texel.b) / max(texel.a, 0.000001);
    if (m > 0.0) {
        texel = float4(texel.rgb * (tone_curve(m, in.tone.x, in.tone.y) / m), texel.a);
    }
}
// A recolored image keeps only its coverage: the tint is its color.
if (in.recolor > 0.0) {
    texel = float4(texel.a);
}
float4 t = float4(in.tint.rgb * in.tint.a, in.tint.a);
// A rounded mask (a clip's composite, a rounded box's image) covers what lies
// inside it, antialiased over one device pixel; without one every sample is in.
// The derivative is taken outside the branch, which is not uniform.
float aa = view_aa(u.axis_x, u.axis_y, u.density);
float4 r = in.mask_radius;
float cov = 1.0;
if (max(max(r.x, r.y), max(r.z, r.w)) > 0.0) {
    cov = rounded_cover(in.local, in.mask_center, in.mask_half, r, in.mask_shape, aa);
}
return texel * (t * (cov * clip_cover(in.position.xy, u.density, u.clip_shapes, u.clip_rect, u.clip_radii, u.outer_rect, u.outer_radii)));";

const BLUR_VERTEX_BODY: &str = "\
InstanceIn inst = instances[iid];

float2 corner = float2(float(vid & 1u), float(vid >> 1u));

float2 pos = float2(inst.rect_pos);
float2 size = float2(inst.rect_size);
float2 pixel = pos + corner * size;

float2 vp = float2(u.viewport);
float2 at = float2(u.axis_x) * pixel.x + float2(u.axis_y) * pixel.y + float2(u.shift);
float2 ndc = float2(at.x / vp.x * 2.0 - 1.0,
                    1.0 - at.y / vp.y * 2.0);

VOut out;
out.position = float4(ndc, 0.0, 1.0);
out.uv = float2(inst.uv_pos) + corner * float2(inst.uv_size);
out.dir = float2(inst.dir);
out.sigma = float(inst.sigma);
out.radius = float(inst.radius);
out.uv_bounds = float4(float2(inst.uv_pos),
                       float2(inst.uv_pos) + float2(inst.uv_size));
return out;";

const BLUR_FRAGMENT_BODY: &str = "\
// Separable 1D Gaussian tap loop along `dir` (normalized uv step). The source
// texel is premultiplied linear; weights are exp(-(i*i)/(2*sigma*sigma)),
// normalized by their sum. sigma<=0 degrades to a single center tap.
//
// Taps are clamped to the source sub-rect, inset by half a texel so the outer
// texel row/column is held rather than blended with whatever lies beyond it:
// a pooled render target is larger than the region written into it, so the
// sampler's own clamp-to-edge would hold cleared padding, not the content edge.
float sigma = in.sigma;
int R = (sigma > 0.0) ? int(in.radius) : 0;
float two_sigma_sq = 2.0 * sigma * sigma;
float2 half_texel = 0.5 / float2(float(tex.get_width()), float(tex.get_height()));
float2 lo = in.uv_bounds.xy + half_texel;
float2 hi = max(in.uv_bounds.zw - half_texel, lo);
float4 acc = float4(0.0);
float wsum = 0.0;
for (int i = -R; i <= R; ++i) {
    float fi = float(i);
    float w = (two_sigma_sq > 0.0) ? exp(-(fi * fi) / two_sigma_sq) : 1.0;
    float2 suv = clamp(in.uv + fi * in.dir, lo, hi);
    acc += w * tex.sample(samp, suv);
    wsum += w;
}
return (wsum > 0.0) ? acc / wsum : float4(0.0);";

const COLOR_TRANSFORM_VERTEX_BODY: &str = "\
InstanceIn inst = instances[iid];

float2 corner = float2(float(vid & 1u), float(vid >> 1u));

float2 pos = float2(inst.rect_pos);
float2 size = float2(inst.rect_size);
float2 pixel = pos + corner * size;

float2 vp = float2(u.viewport);
float2 at = float2(u.axis_x) * pixel.x + float2(u.axis_y) * pixel.y + float2(u.shift);
float2 ndc = float2(at.x / vp.x * 2.0 - 1.0,
                    1.0 - at.y / vp.y * 2.0);

VOut out;
out.position = float4(ndc, 0.0, 1.0);
out.uv = float2(inst.uv_pos) + corner * float2(inst.uv_size);
out.row0 = float4(inst.row0);
out.row1 = float4(inst.row1);
out.row2 = float4(inst.row2);
out.row3 = float4(inst.row3);
out.offset = float4(inst.offset);
out.gamma = float(inst.gamma);
return out;";

const COLOR_TRANSFORM_FRAGMENT_BODY: &str = "\
// The source texel is premultiplied linear, but a color matrix is defined on
// straight RGBA (brightness must not depend on coverage), so unpremultiply
// first. Then map through the four output rows plus the constant column, clamp
// to the representable range, apply the optional gamma, and repremultiply.
// A fully transparent texel carries no color: it enters the matrix as zero, so
// it keeps whatever the constant column says (normally still transparent).
float4 texel = tex.sample(samp, in.uv);
float a = texel.a;
float4 src = (a > 0.0) ? float4(texel.rgb / a, a) : float4(0.0);

float4 dst = float4(dot(in.row0, src) + in.offset.r,
                    dot(in.row1, src) + in.offset.g,
                    dot(in.row2, src) + in.offset.b,
                    dot(in.row3, src) + in.offset.a);
dst = clamp(dst, 0.0, 1.0);
if (in.gamma != 1.0) {
    dst.rgb = pow(dst.rgb, float3(in.gamma));
}
return float4(dst.rgb * dst.a, dst.a);";

const LAYER_FILTER_VERTEX_BODY: &str = "\
InstanceIn inst = instances[iid];

float2 corner = float2(float(vid & 1u), float(vid >> 1u));

float2 pos = float2(inst.rect_pos);
float2 size = float2(inst.rect_size);
float2 pixel = pos + corner * size;

float2 vp = float2(u.viewport);
float2 at = float2(u.axis_x) * pixel.x + float2(u.axis_y) * pixel.y + float2(u.shift);
float2 ndc = float2(at.x / vp.x * 2.0 - 1.0,
                    1.0 - at.y / vp.y * 2.0);

float3 nx = float3(inst.noise_x);
float3 ny = float3(inst.noise_y);

VOut out;
out.position = float4(ndc, 0.0, 1.0);
out.uv = float2(inst.uv_pos) + corner * float2(inst.uv_size);
out.texel = corner * size;
out.noise_at = float2(dot(nx.xy, pixel) + nx.z, dot(ny.xy, pixel) + ny.z);
out.kind = inst.kind;
out.octaves = inst.octaves;
out.flags = inst.flags;
out.texel_uv = float4(float2(inst.uv_pos), float2(inst.uv_size) / max(size, float2(1.0)));
out.frequency = float2(inst.frequency);
out.stitch = float4(inst.stitch);
out.displace = float4(inst.displace);
out.taps = float3(inst.taps);
out.extent = size;
return out;";

const LAYER_FILTER_HELPERS: &str = "\
static inline float filter_encode(float c) {
    return (c <= 0.0031308) ? c * 12.92 : 1.055 * pow(c, 1.0 / 2.4) - 0.055;
}

static inline float filter_decode(float c) {
    return (c <= 0.04045) ? c / 12.92 : pow((c + 0.055) / 1.055, 2.4);
}

static inline float3 filter_encode3(float3 c) {
    return float3(filter_encode(c.x), filter_encode(c.y), filter_encode(c.z));
}

static inline float3 filter_decode3(float3 c) {
    return float3(filter_decode(c.x), filter_decode(c.y), filter_decode(c.z));
}

static inline float filter_wrap(float k) {
    return k - 256.0 * floor(k / 256.0);
}

static inline float filter_pick(float4 v, uint c) {
    return (c == 0u) ? v.x : ((c == 1u) ? v.y : ((c == 2u) ? v.z : v.w));
}

static inline float2 filter_cell(float k, float row) {
    return float2((k + 0.5) / 256.0, (row + 0.5) / 8.0);
}

static inline float2 filter_grad(float4 t) {
    float4 b = floor(t * 255.0 + 0.5);
    return float2(b.x * 256.0 + b.y, b.z * 256.0 + b.w) * (2.0 / 65535.0) - 1.0;
}

static inline float4 filter_dot(float4 t0, float4 t1, float4 t2, float4 t3, float2 r) {
    return float4(dot(filter_grad(t0), r), dot(filter_grad(t1), r),
                  dot(filter_grad(t2), r), dot(filter_grad(t3), r));
}";

const LAYER_FILTER_FRAGMENT_BODY: &str = "\
// Every source texel is premultiplied linear. A lookup reads each straight
// channel through its curve, the curves sampled between their 256 texels; the
// morphology keeps each channel's least or greatest over the taps that fall on
// what the content drew; the noise is the Filter Effects turbulence, its
// lattice and gradients read texel by texel from the table: rows 0..4 each
// channel's gradients, two bytes a component, row 4 the lattice selector.
uint kind = in.kind;
if (kind == 0u) {
    float4 texel = tex.sample(samp, in.uv);
    float a = texel.a;
    float4 c = (a > 0.0) ? float4(texel.rgb / a, a) : float4(0.0);
    bool encoded = (in.flags & 8u) != 0u;
    if (encoded) {
        c.rgb = filter_encode3(c.rgb);
    }
    c = clamp(c, 0.0, 1.0) * (255.0 / 256.0) + (0.5 / 256.0);
    float4 o = float4(dst_tex.sample(samp, float2(c.r, 0.5)).r,
                      dst_tex.sample(samp, float2(c.g, 0.5)).g,
                      dst_tex.sample(samp, float2(c.b, 0.5)).b,
                      dst_tex.sample(samp, float2(c.a, 0.5)).a);
    if (encoded) {
        o.rgb = filter_decode3(o.rgb);
    }
    return float4(o.rgb * o.a, o.a);
}
if (kind <= 2u) {
    bool dilate = kind == 2u;
    int count = int(in.taps.z);
    float2 lo = in.texel_uv.xy;
    float2 hi = lo + in.extent * in.texel_uv.zw;
    float4 acc = tex.sample(samp, in.uv);
    for (int k = 1; k <= count; ++k) {
        float2 d = float(k) * in.taps.xy;
        float2 p = in.uv + d;
        if (p.x >= lo.x && p.y >= lo.y && p.x <= hi.x && p.y <= hi.y) {
            float4 s = tex.sample(samp, p);
            acc = dilate ? max(acc, s) : min(acc, s);
        }
        float2 q = in.uv - d;
        if (q.x >= lo.x && q.y >= lo.y && q.x <= hi.x && q.y <= hi.y) {
            float4 s = tex.sample(samp, q);
            acc = dilate ? max(acc, s) : min(acc, s);
        }
    }
    return acc;
}
uint flags = in.flags;
bool fractal = (flags & 1u) != 0u;
bool stitched = (flags & 2u) != 0u;
float2 v = in.noise_at * in.frequency;
float4 st = in.stitch;
float4 sum = float4(0.0);
float ratio = 1.0;
int octaves = int(in.octaves);
for (int o = 0; o < octaves; ++o) {
    float tx = v.x + 4096.0;
    float ty = v.y + 4096.0;
    float bx0 = floor(tx);
    float by0 = floor(ty);
    float rx0 = tx - bx0;
    float ry0 = ty - by0;
    float bx1 = bx0 + 1.0;
    float by1 = by0 + 1.0;
    if (stitched) {
        if (bx0 >= st.z) {
            bx0 = bx0 - st.x;
        }
        if (bx1 >= st.z) {
            bx1 = bx1 - st.x;
        }
        if (by0 >= st.w) {
            by0 = by0 - st.y;
        }
        if (by1 >= st.w) {
            by1 = by1 - st.y;
        }
    }
    bx0 = filter_wrap(bx0);
    bx1 = filter_wrap(bx1);
    by0 = filter_wrap(by0);
    by1 = filter_wrap(by1);
    float i = floor(dst_tex.sample(samp, filter_cell(bx0, 4.0)).x * 255.0 + 0.5);
    float j = floor(dst_tex.sample(samp, filter_cell(bx1, 4.0)).x * 255.0 + 0.5);
    float b00 = floor(dst_tex.sample(samp, filter_cell(filter_wrap(i + by0), 4.0)).x * 255.0 + 0.5);
    float b10 = floor(dst_tex.sample(samp, filter_cell(filter_wrap(j + by0), 4.0)).x * 255.0 + 0.5);
    float b01 = floor(dst_tex.sample(samp, filter_cell(filter_wrap(i + by1), 4.0)).x * 255.0 + 0.5);
    float b11 = floor(dst_tex.sample(samp, filter_cell(filter_wrap(j + by1), 4.0)).x * 255.0 + 0.5);
    float rx1 = rx0 - 1.0;
    float ry1 = ry0 - 1.0;
    float sx = rx0 * rx0 * (3.0 - 2.0 * rx0);
    float sy = ry0 * ry0 * (3.0 - 2.0 * ry0);
    float4 u00 = filter_dot(dst_tex.sample(samp, filter_cell(b00, 0.0)),
                            dst_tex.sample(samp, filter_cell(b00, 1.0)),
                            dst_tex.sample(samp, filter_cell(b00, 2.0)),
                            dst_tex.sample(samp, filter_cell(b00, 3.0)), float2(rx0, ry0));
    float4 u10 = filter_dot(dst_tex.sample(samp, filter_cell(b10, 0.0)),
                            dst_tex.sample(samp, filter_cell(b10, 1.0)),
                            dst_tex.sample(samp, filter_cell(b10, 2.0)),
                            dst_tex.sample(samp, filter_cell(b10, 3.0)), float2(rx1, ry0));
    float4 u01 = filter_dot(dst_tex.sample(samp, filter_cell(b01, 0.0)),
                            dst_tex.sample(samp, filter_cell(b01, 1.0)),
                            dst_tex.sample(samp, filter_cell(b01, 2.0)),
                            dst_tex.sample(samp, filter_cell(b01, 3.0)), float2(rx0, ry1));
    float4 u11 = filter_dot(dst_tex.sample(samp, filter_cell(b11, 0.0)),
                            dst_tex.sample(samp, filter_cell(b11, 1.0)),
                            dst_tex.sample(samp, filter_cell(b11, 2.0)),
                            dst_tex.sample(samp, filter_cell(b11, 3.0)), float2(rx1, ry1));
    float4 a = u00 + sx * (u10 - u00);
    float4 b = u01 + sx * (u11 - u01);
    float4 n = a + sy * (b - a);
    sum = sum + (fractal ? n : abs(n)) / ratio;
    v = v * 2.0;
    ratio = ratio * 2.0;
    if (stitched) {
        st = float4(st.x * 2.0, st.y * 2.0, 2.0 * st.z - 4096.0, 2.0 * st.w - 4096.0);
    }
}
float4 c = clamp(fractal ? (sum + 1.0) * 0.5 : sum, 0.0, 1.0);
bool noise_srgb = (flags & 4u) != 0u;
if (kind == 3u) {
    float cover = tex.sample(samp, in.uv).a;
    float3 rgb = noise_srgb ? filter_decode3(c.rgb) : c.rgb;
    return float4(rgb * c.a, c.a) * cover;
}
// A displacement reads its map straight, in its own space; a map with no
// alpha carries no color.
bool map_srgb = (flags & 8u) != 0u;
float4 m = (c.a > 0.0) ? c : float4(0.0);
if (noise_srgb && !map_srgb) {
    m.rgb = filter_decode3(m.rgb);
}
if (map_srgb && !noise_srgb) {
    m.rgb = filter_encode3(m.rgb);
}
float dx = filter_pick(m, (flags >> 8u) & 3u) - 0.5;
float dy = filter_pick(m, (flags >> 10u) & 3u) - 0.5;
float2 moved = floor(in.texel + float2(in.displace.x * dx + in.displace.z * dy,
                                       in.displace.y * dx + in.displace.w * dy));
if (moved.x < 0.0 || moved.y < 0.0 || moved.x >= in.extent.x || moved.y >= in.extent.y) {
    return float4(0.0);
}
return tex.sample(samp, in.texel_uv.xy + (moved + 0.5) * in.texel_uv.zw);";

const OUTPUT_ENCODE_VERTEX_BODY: &str = "\
InstanceIn inst = instances[iid];

float2 corner = float2(float(vid & 1u), float(vid >> 1u));

float2 pos = float2(inst.rect_pos);
float2 size = float2(inst.rect_size);
float2 pixel = pos + corner * size;

float2 vp = float2(u.viewport);
float2 at = float2(u.axis_x) * pixel.x + float2(u.axis_y) * pixel.y + float2(u.shift);
float2 ndc = float2(at.x / vp.x * 2.0 - 1.0,
                    1.0 - at.y / vp.y * 2.0);

VOut out;
out.position = float4(ndc, 0.0, 1.0);
out.uv = float2(inst.uv_pos) + corner * float2(inst.uv_size);
out.local = pixel;
out.dither = float(inst.dither);
out.encode = float(inst.encode);
out.gain = float(inst.gain);
return out;";

const OUTPUT_ENCODE_HELPERS: &str = "\
// An ordered offset in [-0.5, 0.5] from an integer-lattice hash of the pixel:
// exactly defined integer mixing, so the CPU rasterizer matches it bit for bit
// and a still frame encodes the same every time.
static inline float lattice(float2 p) {
    uint x = uint(int(floor(p.x)));
    uint y = uint(int(floor(p.y)));
    uint h = (x * 0x9E3779B9u) ^ (y * 0x85EBCA6Bu);
    h ^= h >> 15;
    h *= 0x2C1B3C6Du;
    h ^= h >> 12;
    h *= 0x297A2D39u;
    h ^= h >> 15;
    return float(h & 0x00FFFFFFu) / 16777215.0 - 0.5;
}";

const OUTPUT_ENCODE_FRAGMENT_BODY: &str = "\
// The working texel is premultiplied linear light; a surface that cannot
// encode stores the sRGB encoding of it, `enc(dec(c) * a)`, as an `*Srgb`
// target would have, and one that encodes itself takes it as it is, scaled
// by the gain.
float4 texel = tex.sample(samp, in.uv);
if (in.encode == 0.0) {
    // An extended surface whose SDR white is not 1 (scRGB's 80 nits) takes
    // linear light scaled to it.
    return float4(texel.rgb * in.gain, texel.a);
}
if (in.encode > 1.5) {
    // Extended sRGB: the transfer past `[0, 1]` as well, its sign kept.
    float3 v = texel.rgb * in.gain;
    float3 m = abs(v);
    float3 e = mix(1.055 * pow(m, float3(1.0 / 2.4)) - 0.055, m * 12.92, step(m, float3(0.0031308)));
    return float4(sign(v) * e, texel.a);
}
float3 c = clamp(texel.rgb, 0.0, 1.0);
float3 lo = c * 12.92;
float3 hi = 1.055 * pow(c, float3(1.0 / 2.4)) - 0.055;
float3 enc = mix(hi, lo, step(c, float3(0.0031308)));
enc = clamp(enc + in.dither * lattice(in.local), 0.0, 1.0);
return float4(enc, texel.a);";

const MATERIAL_VERTEX_BODY: &str = "\
InstanceIn inst = instances[iid];

// Padded by 1px each side like every analytic shape, so the mask's AA ramp at
// the panel edge is covered. The uv of that ring lands outside the backdrop
// sub-rect; the fragment clamps it back, and its coverage is ~0 anyway.
float2 corner = float2(float(vid & 1u), float(vid >> 1u));

float4 rect = float4(inst.rect);
float2 pos = rect.xy;
float2 size = rect.zw;
float2 pad = float2(1.0, 1.0);
float2 pixel = pos - pad + corner * (size + 2.0 * pad);

float2 vp = float2(u.viewport);
float2 at = float2(u.axis_x) * pixel.x + float2(u.axis_y) * pixel.y + float2(u.shift);
float2 ndc = float2(at.x / vp.x * 2.0 - 1.0,
                    1.0 - at.y / vp.y * 2.0);

float2 half_ext = size * 0.5;
float2 center = pos + half_ext;
float4 uv = float4(inst.uv);
float2 outline = float2(inst.outline);
float4 glow = float4(inst.glow);

VOut out;
out.position = float4(ndc, 0.0, 1.0);
out.at = float4(pixel - center, pixel);
out.uv_map = float4(uv.xy + uv.zw * 0.5, uv.zw / max(size, float2(1.0, 1.0)));
out.frame = float4(half_ext, outline);
out.radius = float4(inst.radius);
out.red = float4(inst.red);
out.green = float4(inst.green);
out.blue = float4(inst.blue);
out.lens = float4(inst.lens);
out.glint = float4(inst.glint);
out.tone = float4(inst.tone);
out.adapt = float4(inst.adapt);
out.glow = float4(glow.xy - center, glow.zw);
out.shapes01 = uint4(inst.shapes01);
out.shapes23 = uint4(inst.shapes23);
return out;";

const MATERIAL_HELPERS: &str = concat!(
    clip_helper!(),
    "\n\n",
    "\
// Device pixels one unit of the sampling position spans: the root mean square
// of its screen derivatives, so a uniform scale `s` gives `s`.
static inline float aa_factor(float2 p) {
    float2 dx = dfdx(p);
    float2 dy = dfdy(p);
    return rsqrt(0.5 * (dot(dx, dx) + dot(dy, dy)));
}

// The smooth union of the fields `a` and `b`: within `k` of each other they
// blend, sinking k/4 where they are equal, and the blend's second and third
// derivatives are nothing where it meets either field. Its value, and the
// share of its slope that is `a`'s; the rest is `b`'s.
static inline float2 melt(float a, float b, float k) {
    float x = (a - b) / max(k, 0.000001);
    if (x <= -1.0) {
        return float2(a, 1.0);
    }
    if (x >= 1.0) {
        return float2(b, 0.0);
    }
    float x2 = x * x;
    float c = (8.0 + x2 * (3.0 + x2 * (13.0 + x2 * (-11.0 + 3.0 * x2)))) / 32.0;
    float dc = x * (6.0 + x2 * (52.0 + x2 * (-66.0 + 24.0 * x2))) / 32.0;
    return float2(0.5 * (a + b) - k * c, 0.5 - dc);
}

// The field `f` (a distance and its way out) melted with `g` within `k`.
static inline float3 melt_field(float3 f, float3 g, float k) {
    float2 m = melt(f.x, g.x, k);
    return float3(m.x, f.yz * m.y + g.yz * (1.0 - m.y));
}

// A melted shape (x, y, w, h) from the center of a glass of half extents
// `half_ext`: its origin and extent, 16-bit fractions of the glass, two to a
// word.
static inline float4 melted(uint2 s, float2 half_ext) {
    float2 size = 2.0 * half_ext;
    float2 origin = float2(float(s.x & 0xFFFFu), float(s.x >> 16u)) / 65535.0 * size - half_ext;
    float2 ext = float2(float(s.y & 0xFFFFu), float(s.y >> 16u)) / 65535.0 * size;
    return float4(origin, ext);
}

// The distance from `p` to a box at `center`, `half_ext` from it each way,
// its corners rounded by `radii` to curves of shape `shape`, and the way out
// of it there. A distance all through the box, not only near its edge: the
// bevel's depth and a melt's blend read it. A smooth corner's is from its
// curve's point on the ray from the corner's center, two Newton steps out
// from the circle, which also gives the way out; a round corner's is exact;
// any other shape's is `rounded_sdf`'s, its way out by differences.
static inline float3 glass_box(float2 p, float2 center, float2 half_ext, float4 radii, float shape) {
    float2 d = p - center;
    float2 side = float2(d.x < 0.0 ? -1.0 : 1.0, d.y < 0.0 ? -1.0 : 1.0);
    float r = d.x < 0.0 ? (d.y < 0.0 ? radii.x : radii.w)
                        : (d.y < 0.0 ? radii.y : radii.z);
    float m = min(half_ext.x, half_ext.y);
    float k = min(2.0 * r, m);
    if (shape != 1.0 && shape < 8.5 && k > 0.0) {
        float2 ex = float2(0.5, 0.0);
        float2 ey = float2(0.0, 0.5);
        float2 g = float2(rounded_sdf(p + ex, center, half_ext, radii, shape)
                            - rounded_sdf(p - ex, center, half_ext, radii, shape),
                          rounded_sdf(p + ey, center, half_ext, radii, shape)
                            - rounded_sdf(p - ey, center, half_ext, radii, shape));
        float gl = length(g);
        return float3(rounded_sdf(p, center, half_ext, radii, shape), gl > 0.0 ? g / gl : float2(0.0));
    }
    float reach = shape > 8.5 ? min(1.6 * k, m) : k;
    float2 q = abs(d) - (half_ext - reach);
    if (q.x > 0.0 && q.y > 0.0) {
        float n = length(q);
        if (shape > 8.5) {
            float a = 0.0;
            if (half_ext.x != half_ext.y || k < half_ext.x) {
                float t = 1.0 - 0.29289322 * k / reach;
                float t2 = t * t;
                a = max((2.0 * t2 * t2 - t2) / max(1.0 - t2, 0.000001), 0.02);
            }
            float2 v = q / n;
            float2 g = float2(0.0);
            for (int i = 0; i < 2; ++i) {
                v = q / n;
                float2 v2 = v * v;
                float2 den = max(a + (1.0 - a) * v2, float2(0.000000000001));
                g = 2.0 * v * v2 * (2.0 * a + (1.0 - a) * v2) / (den * den);
                n = n * (1.0 + (v2.x * v2.x / den.x + v2.y * v2.y / den.y - 1.0) / max(dot(v, g), 0.000001));
            }
            float gl = max(length(g), 0.000001);
            return float3((n - reach) * dot(v, g) / gl, side * g / gl);
        }
        return float3(n - reach, side * q / n);
    }
    return float3(max(q.x, q.y) - reach, q.x > q.y ? float2(side.x, 0.0) : float2(0.0, side.y));
}

// The glass's field at `p` from its center: its distance and the way out of
// it, not of unit length. The smooth union of its melted shapes, each of the
// radius `radii` gives it, or its own box when nothing melts; a melted shape
// with no extent is not there.
static inline float3 glass_field(float2 p, float2 half_ext, float4 radii, float shape,
                                 uint4 s01, uint4 s23, float k) {
    if (s01.y == 0u) {
        return glass_box(p, float2(0.0), half_ext, radii, shape);
    }
    float4 s = melted(s01.xy, half_ext);
    float3 f = glass_box(p, s.xy + s.zw * 0.5, s.zw * 0.5, float4(radii.x), shape);
    if (s01.w != 0u) {
        s = melted(s01.zw, half_ext);
        f = melt_field(f, glass_box(p, s.xy + s.zw * 0.5, s.zw * 0.5, float4(radii.y), shape), k);
    }
    if (s23.y != 0u) {
        s = melted(s23.xy, half_ext);
        f = melt_field(f, glass_box(p, s.xy + s.zw * 0.5, s.zw * 0.5, float4(radii.z), shape), k);
    }
    if (s23.w != 0u) {
        s = melted(s23.zw, half_ext);
        f = melt_field(f, glass_box(p, s.xy + s.zw * 0.5, s.zw * 0.5, float4(radii.w), shape), k);
    }
    return f;
}

// `c` lifted by `k` as the eye sees it: added at a gamma of two, not in linear
// light, so a faint lift stays faint over dark.
static inline float3 lift(float3 c, float k) {
    float3 g = sqrt(max(c, float3(0.0))) + k;
    return min(g * g, float3(1.0));
}

// Grain in [-0.5, 0.5] from an integer-lattice hash of the device pixel.
//
// Integer mixing rather than a trigonometric hash: unsigned wraparound multiply and shift
// are exactly defined, so the value matches the CPU rasterizer bit for bit and
// carries no time input — a static frosted surface therefore renders identically
// every frame, which is what keeps an idle screen from re-uploading.
static inline float grain(float2 p) {
    uint x = uint(int(floor(p.x)));
    uint y = uint(int(floor(p.y)));
    uint h = (x * 0x9E3779B9u) ^ (y * 0x85EBCA6Bu);
    h ^= h >> 15;
    h *= 0x2C1B3C6Du;
    h ^= h >> 12;
    h *= 0x297A2D39u;
    h ^= h >> 15;
    return float(h & 0x00FFFFFFu) / 16777215.0 - 0.5;
}"
);

const MATERIAL_FRAGMENT_BODY: &str = "\
// Where the pixel is from the glass's center, and the backdrop under it.
float2 p = in.at.xy;
float2 half_ext = in.frame.xy;
float2 per_px = in.uv_map.zw;
float2 uv = in.uv_map.xy + p * per_px;
float2 uv_lo = in.uv_map.xy - half_ext * per_px;
float2 uv_span = 2.0 * half_ext * per_px;
// Taps are clamped to the backdrop's sub-rect, inset by half a texel: a pooled
// render target is larger than the region written into it, so the sampler's own
// clamp-to-edge would hold cleared padding rather than the content edge.
float2 half_texel = 0.5 / float2(float(tex.get_width()), float(tex.get_height()));
float2 lo = uv_lo + half_texel;
float2 hi = max(uv_lo + uv_span - half_texel, lo);
float3 field = glass_field(p, half_ext, in.radius, in.frame.z, in.shapes01, in.shapes23, in.frame.w);
float d = field.x;
float2 gx = dfdx(uv);
float2 gy = dfdy(uv);

// Liquid glass: the surface is flat across the middle with a quarter-circle
// bevel at the rim; the backdrop seen through the bevel shifts inward along
// the outward normal, most at the edge, and dispersion splits it per channel.
float inward = max(-d, 0.0);
float nl = length(field.yz);
float2 n = nl > 0.0 ? field.yz / nl : float2(0.0);
float shift = 0.0;
if (in.lens.x > 0.0 && in.lens.y > 0.0) {
    float x = 1.0 - clamp(inward / in.lens.y, 0.0, 1.0);
    shift = in.lens.x * (1.0 - sqrt(max(1.0 - x * x, 0.0)));
}
// A press's ripple: a ring of the backdrop pushed out from where it landed,
// running out as the press spreads, the glass dented inside it.
float ring = 0.0;
float2 push = float2(0.0);
if (in.glow.w > 0.0) {
    float2 dv = p - in.glow.xy;
    float dl = length(dv);
    float r = 0.7 * in.glow.z;
    float x = (dl - r) / max(0.3 * r, 6.0);
    ring = exp(-x * x) * in.glow.w;
    float2 dir = dl > 0.001 ? dv / dl : float2(0.0);
    float dent = 0.17 * in.glow.w * clamp(1.0 - dl / max(r, 1.0), 0.0, 1.0);
    push = dir * (ring * (16.0 + in.lens.x)) - dv * dent;
}
float2 bend = (n * shift - push) * per_px;
float4 texel = tex.sample(samp, clamp(uv - bend, lo, hi), gradient2d(gx, gy));
if (in.lens.z > 0.0 && (shift > 0.0 || ring > 0.0)) {
    float4 r = tex.sample(samp, clamp(uv - bend * (1.0 + in.lens.z), lo, hi), gradient2d(gx, gy));
    float4 b = tex.sample(samp, clamp(uv - bend * (1.0 - in.lens.z), lo, hi), gradient2d(gx, gy));
    texel = float4(r.r, texel.g, b.b, texel.a);
}

// Tint: the fused color op's rows over the straight color, so brightness never
// depends on coverage; alpha passes through.
float a = texel.a;
float3 src = (a > 0.0) ? texel.rgb / a : float3(0.0);
float4 dst = float4(dot(in.red.xyz, src) + in.red.w,
                    dot(in.green.xyz, src) + in.green.w,
                    dot(in.blue.xyz, src) + in.blue.w,
                    a);
dst = clamp(dst, 0.0, 1.0);
if (in.lens.w != 1.0) {
    dst.rgb = pow(dst.rgb, float3(in.lens.w));
}
// The adaptive tint: the backdrop's mean light, from five fixed taps every
// pixel of the surface shares, sets the tint's tone, its hue kept: dark over
// dark content, light over light.
if (in.adapt.w > 0.0) {
    float m = 0.0;
    for (int k = 0; k < 5; ++k) {
        float2 tap = k == 0 ? float2(0.5, 0.5)
                   : float2(k == 1 || k == 3 ? 0.25 : 0.75, k < 3 ? 0.25 : 0.75);
        float4 t = tex.sample(samp, clamp(uv_lo + uv_span * tap, lo, hi), level(0.0));
        float3 c = t.a > 0.0 ? t.rgb / t.a : float3(0.0);
        m = m + dot(c, float3(0.2126, 0.7152, 0.0722)) * 0.2;
    }
    float e = clamp((m - 0.1) / 0.25, 0.0, 1.0);
    float tone = mix(0.12, 0.92, e * e * (3.0 - 2.0 * e));
    float tl = dot(in.adapt.rgb, float3(0.2126, 0.7152, 0.0722));
    float3 toned = tl > 0.001 ? clamp(in.adapt.rgb * (tone / tl), 0.0, 1.0) : float3(tone);
    dst.rgb = mix(dst.rgb, toned, in.adapt.w);
}
// Acrylic's luminosity layer: the backdrop's light gives way to a fixed one,
// so what lies on the glass reads whatever is behind it.
if (in.tone.x > 0.0) {
    float l = dot(dst.rgb, float3(0.2126, 0.7152, 0.0722));
    float3 lit = clamp(dst.rgb + (in.tone.y - l), 0.0, 1.0);
    dst.rgb = mix(dst.rgb, lit, in.tone.x);
}
// The bevel's shade: a faint band just inside the rim of a lens, on the walls
// away from the light, left out on light glass where it would muddy the rim.
// Glass that bends nothing has no bevel to shade.
if (in.lens.x > 0.0 && in.lens.y > 0.0) {
    float b = in.lens.y;
    float band = smoothstep(0.0, 0.5 * b, inward) * (1.0 - smoothstep(0.5 * b, 1.3 * b, inward));
    float y = dot(dst.rgb, float3(0.2126, 0.7152, 0.0722));
    float lit = clamp(dot(n, in.glint.xy), 0.0, 1.0);
    dst.rgb = dst.rgb * (1.0 - 0.055 * (1.0 - smoothstep(0.22, 0.76, y)) * band * (1.0 - lit));
}
// The glint: a thin line at the edge with a faint bleed inside it, on the two
// walls along the light's axis, fainter on the one facing away. It pulls the
// face toward a bright tone of its own hue. A faint sheen falls across the
// face from the light's side.
if (in.glint.z > 0.0) {
    float s = clamp(0.5 + 0.5 * dot(p / max(half_ext, float2(1.0)), in.glint.xy), 0.0, 1.0);
    dst.rgb = lift(dst.rgb, in.glint.z * 0.045 * s * s);
}
if (in.glint.z > 0.0 && in.glint.w > 0.0) {
    float w = in.glint.w;
    float rim = clamp(1.0 - inward / w, 0.0, 1.0) + 0.21 * clamp(1.0 - inward / (4.0 * w), 0.0, 1.0);
    float2 l = in.glint.xy;
    float lobe = 1.0 - abs(dot(n, float2(-l.y, l.x)));
    float toward = dot(n, l) >= 0.0 ? 1.0 : 0.35;
    float g = clamp(in.glint.z * 0.6 * lobe * toward * rim, 0.0, 1.0);
    float y = dot(dst.rgb, float3(0.2126, 0.7152, 0.0722));
    float3 bright = clamp(float3(1.0) + (dst.rgb - y) * 2.85, 0.0, 1.0);
    dst.rgb = mix(dst.rgb, bright, g);
    dst.a = max(dst.a, g);
}
// A press's glow: light from where it landed, fading out to its reach,
// across every shape melted into this one.
if (in.glow.w > 0.0) {
    float t = clamp(1.0 - length(p - in.glow.xy) / in.glow.z, 0.0, 1.0);
    float g = in.glow.w * t * t;
    dst.rgb = dst.rgb + g * (1.0 - dst.rgb);
    dst.rgb = lift(dst.rgb, ring * 0.3 * (0.4 + in.glint.z));
    dst.a = max(dst.a, g);
}
if (in.tone.z > 0.0) {
    dst.rgb = clamp(dst.rgb + in.tone.z * grain(in.at.zw), 0.0, 1.0);
}

// Material mask: the panel's own rounded rect, antialiased over one device pixel.
float cov = clamp(0.5 - d * aa_factor(p), 0.0, 1.0);

float oa = dst.a * cov * in.tone.w;
return float4(dst.rgb * oa, oa);";

const ADVANCED_BLEND_VERTEX_BODY: &str = "\
InstanceIn inst = instances[iid];

float2 corner = float2(float(vid & 1u), float(vid >> 1u));

float2 pos = float2(inst.rect_pos);
float2 size = float2(inst.rect_size);
float2 pixel = pos + corner * size;

float2 vp = float2(u.viewport);
float2 at = float2(u.axis_x) * pixel.x + float2(u.axis_y) * pixel.y + float2(u.shift);
float2 ndc = float2(at.x / vp.x * 2.0 - 1.0,
                    1.0 - at.y / vp.y * 2.0);

VOut out;
out.position = float4(ndc, 0.0, 1.0);
out.uv = float2(inst.uv_pos) + corner * float2(inst.uv_size);
out.dst_uv = float2(inst.dst_uv_pos) + corner * float2(inst.dst_uv_size);
out.dst_rect = float4(float2(inst.dst_uv_pos), float2(inst.dst_uv_size));
out.light = float4(inst.light);
out.dark = float4(inst.dark);
out.red = float4(inst.red);
out.green = float4(inst.green);
out.blue = float4(inst.blue);
out.adapt = float4(inst.adapt);
out.glass = float4(inst.glass);
out.tone = float4(inst.tone);
out.mode = inst.mode;
out.opacity = float(inst.opacity);
return out;";

const ADVANCED_BLEND_HELPERS: &str = "\
// The Porter-Duff coverage pair (fa, fb) for modes 0..12, applied to
// premultiplied source and destination: co = fa*Cs + fb*Cb, ao = fa*as + fb*ab.
// `Plus` (12) is (1, 1) and relies on the caller's clamp, which is also the
// safe default for an out-of-range mode.
static inline float2 porter_duff(uint mode, float sa, float da) {
    switch (mode) {
        case 0u:  return float2(0.0, 0.0);
        case 1u:  return float2(1.0, 0.0);
        case 2u:  return float2(0.0, 1.0);
        case 3u:  return float2(1.0, 1.0 - sa);
        case 4u:  return float2(1.0 - da, 1.0);
        case 5u:  return float2(da, 0.0);
        case 6u:  return float2(0.0, sa);
        case 7u:  return float2(1.0 - da, 0.0);
        case 8u:  return float2(0.0, 1.0 - sa);
        case 9u:  return float2(da, 1.0 - sa);
        case 10u: return float2(1.0 - da, sa);
        case 11u: return float2(1.0 - da, 1.0 - sa);
        default:  return float2(1.0, 1.0);
    }
}

// One channel of the separable blend functions, on straight (unpremultiplied)
// values. Screen and hard-light are factored out because overlay and soft-light
// are defined in terms of them.
static inline float blend_screen(float cb, float cs) {
    return cb + cs - cb * cs;
}

static inline float blend_hard_light(float cb, float cs) {
    return (cs <= 0.5) ? (cb * 2.0 * cs) : blend_screen(cb, 2.0 * cs - 1.0);
}

static inline float blend_soft_light(float cb, float cs) {
    float d = (cb <= 0.25) ? (((16.0 * cb - 12.0) * cb + 4.0) * cb) : sqrt(cb);
    return (cs <= 0.5) ? (cb - (1.0 - 2.0 * cs) * cb * (1.0 - cb))
                       : (cb + (2.0 * cs - 1.0) * (d - cb));
}

// B(cb, cs) for the separable artistic modes 13..23. Overlay is hard-light with
// its arguments swapped; the dodge/burn guards are the W3C limits, which keep the
// divisions finite at full coverage.
static inline float blend_separable(uint mode, float cb, float cs) {
    switch (mode) {
        case 13u: return cb * cs;
        case 14u: return blend_screen(cb, cs);
        case 15u: return blend_hard_light(cs, cb);
        case 16u: return min(cb, cs);
        case 17u: return max(cb, cs);
        case 18u: return (cb <= 0.0) ? 0.0
                       : (cs >= 1.0) ? 1.0
                       : min(1.0, cb / (1.0 - cs));
        case 19u: return (cb >= 1.0) ? 1.0
                       : (cs <= 0.0) ? 0.0
                       : 1.0 - min(1.0, (1.0 - cb) / cs);
        case 20u: return blend_hard_light(cb, cs);
        case 21u: return blend_soft_light(cb, cs);
        case 22u: return fabs(cb - cs);
        default:  return cb + cs - 2.0 * cb * cs;
    }
}

// The non-separable HSL helpers, verbatim from the W3C compositing model:
// luminosity is the Rec.601 luma, and clipping keeps a relit color in gamut by
// scaling it about its own luminosity rather than clamping per channel.
static inline float blend_lum(float3 c) {
    return dot(c, float3(0.3, 0.59, 0.11));
}

static inline float3 blend_clip_color(float3 c) {
    float l = blend_lum(c);
    float n = min(c.r, min(c.g, c.b));
    float x = max(c.r, max(c.g, c.b));
    if (n < 0.0) {
        c = l + (c - l) * l / max(l - n, 1e-6);
    }
    if (x > 1.0) {
        c = l + (c - l) * (1.0 - l) / max(x - l, 1e-6);
    }
    return c;
}

static inline float3 blend_set_lum(float3 c, float l) {
    return blend_clip_color(c + (l - blend_lum(c)));
}

static inline float blend_sat(float3 c) {
    return max(c.r, max(c.g, c.b)) - min(c.r, min(c.g, c.b));
}

static inline float3 blend_set_sat(float3 c, float s) {
    float n = min(c.r, min(c.g, c.b));
    float x = max(c.r, max(c.g, c.b));
    return (x > n) ? ((c - n) * s / (x - n)) : float3(0.0);
}

// B(cb, cs) for the non-separable modes 24..27, which mix a hue/saturation/
// luminosity component of one operand into the other.
static inline float3 blend_nonseparable(uint mode, float3 cb, float3 cs) {
    switch (mode) {
        case 24u: return blend_set_lum(blend_set_sat(cs, blend_sat(cb)), blend_lum(cb));
        case 25u: return blend_set_lum(blend_set_sat(cb, blend_sat(cs)), blend_lum(cb));
        case 26u: return blend_set_lum(cs, blend_lum(cb));
        default:  return blend_set_lum(cb, blend_lum(cs));
    }
}";

const ADVANCED_BLEND_FRAGMENT_BODY: &str = "\
// Source is the isolated layer, destination the bounded snapshot of what is
// behind it. Both are premultiplied; the layer opacity scales the whole source
// (a premultiplied scale is exactly a coverage scale). The result is final —
// the pipeline writes it with `Replace`, so the destination contributes here and
// nowhere else. Ink alone is drawn over the target by a pipeline of its own.
float4 s = tex.sample(samp, in.uv) * in.opacity;
float4 d = dst_tex.sample(samp, in.dst_uv);
float sa = s.a;
float da = d.a;

float4 result;
if (in.mode == 28u) {
    // Ink: the layer's coverage in one of two colors, from the mean light of
    // what lies behind the layer, nine taps every pixel of it shares, as the
    // glass it lies on shows it. Black and white read alike near 0.46 as the
    // eye sees it.
    float3 c = float3(0.0);
    for (int i = 0; i < 3; ++i) {
        for (int j = 0; j < 3; ++j) {
            float2 tap = (float2(float(i), float(j)) + 0.5) / 3.0;
            float4 t = dst_tex.sample(samp, in.dst_rect.xy + in.dst_rect.zw * tap, level(0.0));
            c = c + (t.a > 0.0 ? t.rgb / t.a : float3(0.0)) / 9.0;
        }
    }
    // The glass's look, as its own shader takes it: its color rows, its
    // exponent, its adaptive tint from the mean light of the whole glass,
    // its luminosity layer, at its opacity.
    if (in.tone.w > 0.0) {
        float3 g = clamp(float3(dot(in.red.xyz, c) + in.red.w,
                                dot(in.green.xyz, c) + in.green.w,
                                dot(in.blue.xyz, c) + in.blue.w), 0.0, 1.0);
        if (in.tone.x != 1.0) {
            g = pow(g, float3(in.tone.x));
        }
        if (in.adapt.w > 0.0) {
            float gm = 0.0;
            for (int k = 0; k < 5; ++k) {
                float2 tap = k == 0 ? float2(0.5, 0.5)
                           : float2(k == 1 || k == 3 ? 0.25 : 0.75, k < 3 ? 0.25 : 0.75);
                float4 t = dst_tex.sample(samp, in.glass.xy + in.glass.zw * tap, level(0.0));
                float3 tc = t.a > 0.0 ? t.rgb / t.a : float3(0.0);
                gm = gm + dot(tc, float3(0.2126, 0.7152, 0.0722)) * 0.2;
            }
            float e = clamp((gm - 0.1) / 0.25, 0.0, 1.0);
            float tone = mix(0.12, 0.92, e * e * (3.0 - 2.0 * e));
            float tl = dot(in.adapt.rgb, float3(0.2126, 0.7152, 0.0722));
            float3 toned = tl > 0.001 ? clamp(in.adapt.rgb * (tone / tl), 0.0, 1.0) : float3(tone);
            g = mix(g, toned, in.adapt.w);
        }
        if (in.tone.y > 0.0) {
            float l = dot(g, float3(0.2126, 0.7152, 0.0722));
            g = mix(g, clamp(g + (in.tone.z - l), 0.0, 1.0), in.tone.y);
        }
        c = mix(c, g, in.tone.w);
    }
    float m = dot(c, float3(0.2126, 0.7152, 0.0722));
    float4 ink = mix(in.light, in.dark, smoothstep(0.42, 0.5, sqrt(m)));
    float ia = ink.a * sa;
    result = float4(ink.rgb * ia, ia);
} else if (in.mode <= 12u) {
    // Porter-Duff: linear in the premultiplied operands, no unpremultiply.
    float2 f = porter_duff(in.mode, sa, da);
    result = float4(f.x * s.rgb + f.y * d.rgb, f.x * sa + f.y * da);
} else {
    // The advanced modes are defined on straight color, with the union of the
    // two coverages as the output alpha:
    //   co = as*(1-ab)*cs + as*ab*B(cb,cs) + (1-as)*ab*cb
    float3 cs = (sa > 0.0) ? (s.rgb / sa) : float3(0.0);
    float3 cb = (da > 0.0) ? (d.rgb / da) : float3(0.0);
    float3 b = (in.mode <= 23u)
        ? float3(blend_separable(in.mode, cb.r, cs.r),
                 blend_separable(in.mode, cb.g, cs.g),
                 blend_separable(in.mode, cb.b, cs.b))
        : blend_nonseparable(in.mode, cb, cs);
    float ao = sa + da - sa * da;
    float3 co = sa * (1.0 - da) * cs + sa * da * b + (1.0 - sa) * da * cb;
    result = float4(co, ao);
}
return clamp(result, 0.0, 1.0);";

const PROJECTED_VERTEX_BODY: &str = "\
InstanceIn inst = instances[iid];

float2 corner = float2(float(vid & 1u), float(vid >> 1u));

float2 pos = float2(inst.rect_pos);
float2 size = float2(inst.rect_size);
float pad = float(inst.pad);
float2 pixel = pos - float2(pad) + corner * (size + float2(2.0 * pad));

// The corner on the turned plane, homogeneous, then placed: the place is
// affine, so it moves the homogeneous point whole and keeps its w.
float3 h = float3(inst.hx) * pixel.x + float3(inst.hy) * pixel.y + float3(inst.ho);
float2 vp = float2(u.viewport);
float2 at = float2(u.axis_x) * h.x + float2(u.axis_y) * h.y + float2(u.shift) * h.z;

VOut out;
out.position = float4(at.x / vp.x * 2.0 - h.z, h.z - at.y / vp.y * 2.0, 0.0, h.z);
out.uv = float2(inst.uv_pos) + (pixel - pos) / size * float2(inst.uv_size);
out.local = pixel;
out.uv_bounds = float4(float2(inst.uv_pos), float2(inst.uv_pos) + float2(inst.uv_size));
out.rect = float4(pos + size * 0.5, size * 0.5);
out.mask = float4(float2(inst.mask_pos) + float2(inst.mask_size) * 0.5, float2(inst.mask_size) * 0.5);
out.mask_radius = float4(inst.mask_radius);
out.mask_shape = inst.mask_shape;
out.opacity = float(inst.opacity);
return out;";

const PROJECTED_HELPERS: &str = clip_helper!();

const PROJECTED_FRAGMENT_BODY: &str = "\
// Held half a texel inside what the layer drew: a pooled target is larger
// than its content, and the grown edge reaches past it.
float2 half_texel = 0.5 / float2(float(tex.get_width()), float(tex.get_height()));
float2 lo = in.uv_bounds.xy + half_texel;
float2 hi = max(in.uv_bounds.zw - half_texel, lo);
float4 texel = tex.sample(samp, clamp(in.uv, lo, hi));
// Device pixels outside the box: each axis's distance to its edges over how
// fast that coordinate changes across the screen, so a corner stays a sharp
// corner however the plane is turned. A rounded mask's distance goes over its
// own slope.
float2 gx = float2(dfdx(in.local.x), dfdy(in.local.x));
float2 gy = float2(dfdx(in.local.y), dfdy(in.local.y));
float2 q = (abs(in.local - in.rect.xy) - in.rect.zw) / max(float2(length(gx), length(gy)), float2(1e-6));
float px = length(max(q, float2(0.0))) + min(max(q.x, q.y), 0.0);
float dm = rounded_sdf(in.local, in.mask.xy, in.mask.zw, in.mask_radius, in.mask_shape);
float gm = length(float2(dfdx(dm), dfdy(dm)));
float4 r = in.mask_radius;
if (max(max(r.x, r.y), max(r.z, r.w)) > 0.0) {
    px = max(px, dm / max(gm, 1e-6));
}
float cov = clamp(0.5 - px, 0.0, 1.0);
return texel * (in.opacity * cov * clip_cover(in.position.xy, u.density, u.clip_shapes, u.clip_rect, u.clip_radii, u.outer_rect, u.outer_radii));";

const GLYPHRUN_VERTEX_BODY: &str = "\
InstanceIn inst = instances[iid];

float2 corner = float2(float(vid & 1u), float(vid >> 1u));

float2 pos = float2(inst.rect_pos);
float2 size = float2(inst.rect_size);
float2 pixel = pos + corner * size;

// Turned about the rect's centre by (cos, sin), as a step off the upright
// corner, so an upright glyph (1, 0) lands on exactly that corner.
float2 turn = float2(inst.turn);
float2 off = pixel - (pos + size * 0.5);
float2 turned = pixel + float2(off.x * (turn.x - 1.0) - off.y * turn.y,
                               off.x * turn.y + off.y * (turn.x - 1.0));

float2 vp = float2(u.viewport);
float2 at = float2(u.axis_x) * turned.x + float2(u.axis_y) * turned.y + float2(u.shift);
float2 ndc = float2(at.x / vp.x * 2.0 - 1.0,
                    1.0 - at.y / vp.y * 2.0);

VOut out;
out.position = float4(ndc, 0.0, 1.0);
out.uv = float2(inst.uv_pos) + corner * float2(inst.uv_size);
out.color = float4(inst.color);
return out;";

/// The weight a glyph's coverage is given by its ink.
macro_rules! ink_helper {
    () => {
        "\
// An sRGB-encoded value in linear light.
static inline float srgb_decode(float v) {
    return v <= 0.04045 ? v / 12.92 : pow((v + 0.055) / 1.055, 2.4);
}

// Glyph coverage `cov` adjusted by the luminance of the linear `ink`, so a
// glyph blended in linear light keeps the weight it has blended in encoded
// space: exactly so for a black ink on white and a white one on black.
static inline float ink_coverage(float cov, float3 ink) {
    float l = clamp(dot(ink, float3(0.2126, 0.7152, 0.0722)), 0.0, 1.0);
    return (1.0 - l) * (1.0 - srgb_decode(1.0 - cov)) + l * srgb_decode(cov);
}"
    };
}

const INK_HELPERS: &str = concat!(ink_helper!(), "\n\n", clip_helper!());

const GLYPHRUN_FRAGMENT_BODY: &str = "\
// Single-channel A8 coverage sampled directly: the atlas texel's red channel
// is exact per-pixel coverage. Modulate the run color by it, premultiplied.
float cov = ink_coverage(tex.sample(samp, in.uv).r, in.color.rgb);
float a = in.color.a * cov;
return float4(in.color.rgb * a, a) * clip_cover(in.position.xy, u.density, u.clip_shapes, u.clip_rect, u.clip_radii, u.outer_rect, u.outer_radii);";

const MTSDF_VERTEX_BODY: &str = "\
InstanceIn inst = instances[iid];

float2 corner = float2(float(vid & 1u), float(vid >> 1u));

float2 pos = float2(inst.rect_pos);
float2 size = float2(inst.rect_size);
float2 pixel = pos + corner * size;

// Turned about the rect's centre by (cos, sin), as a step off the upright
// corner, so an upright glyph (1, 0) lands on exactly that corner.
float2 turn = float2(inst.turn);
float2 off = pixel - (pos + size * 0.5);
float2 turned = pixel + float2(off.x * (turn.x - 1.0) - off.y * turn.y,
                               off.x * turn.y + off.y * (turn.x - 1.0));

float2 vp = float2(u.viewport);
float2 at = float2(u.axis_x) * turned.x + float2(u.axis_y) * turned.y + float2(u.shift);

// Font smoothing grows the glyph by its radius on screen, at most 0.3 device
// pixels, and moves it up as far: the bottom edge stays where it was. Device
// pixels a point spans: the root mean square of the place's reach, as
// `view_aa` reads it.
float2 ax = float2(u.axis_x);
float2 ay = float2(u.axis_y);
float2 dn = 1.0 / float2(u.density);
float2 gx = float2(ay.y, -ax.y) * dn.x;
float2 gy = float2(-ay.x, ax.x) * dn.y;
float px_per_pt = abs(ax.x * ay.y - ax.y * ay.x) * rsqrt(0.5 * (dot(gx, gx) + dot(gy, gy)));
float grow = min(inst.grow * px_per_pt, 0.3);
at.y = at.y - grow * dn.y;
float2 ndc = float2(at.x / vp.x * 2.0 - 1.0,
                    1.0 - at.y / vp.y * 2.0);

VOut out;
out.position = float4(ndc, 0.0, 1.0);
out.uv = float2(inst.uv_pos) + corner * float2(inst.uv_size);
out.color = float4(inst.color);
out.grow = grow;
return out;";

const MTSDF_FRAGMENT_BODY: &str = "\
// The median of the three channels reconstructs the glyph's edge, including a
// sharp corner where a single channel would round it. Alpha carries the true
// signed distance: where the two disagree on which side of the edge this texel
// is, the median is a multi-channel interpolation artifact and the true distance
// wins.
float4 s = tex.sample(samp, in.uv);
float md = max(min(s.r, s.g), min(max(s.r, s.g), s.b));
float sd = ((md > 0.5) != (s.a > 0.5)) ? s.a : md;

// Distances are stored in field texels. How many of them one device pixel
// spans, read off the uv's screen derivatives, turns them into pixels, so the
// edge stays one pixel wide at every scale, rotation and display density.
float distance_range = 4.0;
float2 texels = float2(float(tex.get_width()), float(tex.get_height()));
float per_px = 0.5 * (length(dfdx(in.uv) * texels) + length(dfdy(in.uv) * texels));
float px_range = distance_range / max(per_px, 1e-6);
float d = (sd - 0.5) * px_range;

// Smoothing moves each piece of the outline to a corner of a square the
// radius across, so an edge reaches out by the square's extent along its
// normal, read off the field's screen derivatives: the radius across an
// upright or level edge, 1.41 of it across a diagonal.
float2 g = float2(dfdx(sd), dfdy(sd));
float reach = (abs(g.x) + abs(g.y)) * rsqrt(max(dot(g, g), 1e-20));
float cov = ink_coverage(clamp(d + 0.5 + in.grow * reach, 0.0, 1.0), in.color.rgb);
float a = in.color.a * cov;
return float4(in.color.rgb * a, a) * clip_cover(in.position.xy, u.density, u.clip_shapes, u.clip_rect, u.clip_radii, u.outer_rect, u.outer_radii);";

const CURVES_VERTEX_BODY: &str = "\
InstanceIn inst = instances[iid];

float2 corner = float2(float(vid & 1u), float(vid >> 1u));

float2 pos = float2(inst.rect_pos);
float2 size = float2(inst.rect_size);
float2 pixel = pos + corner * size;

float2 turn = float2(inst.turn);
float2 off = pixel - (pos + size * 0.5);
float2 turned = pixel + float2(off.x * (turn.x - 1.0) - off.y * turn.y,
                               off.x * turn.y + off.y * (turn.x - 1.0));

float2 vp = float2(u.viewport);
float2 at = float2(u.axis_x) * turned.x + float2(u.axis_y) * turned.y + float2(u.shift);
float2 ndc = float2(at.x / vp.x * 2.0 - 1.0,
                    1.0 - at.y / vp.y * 2.0);

// The quad reaches `margin` of the glyph's box past each edge, so the
// pixels an edge half covers are drawn.
float2 block = float2(inst.uv_pos);
float margin = block.y;

VOut out;
out.position = float4(ndc, 0.0, 1.0);
out.uv = corner * (1.0 + 2.0 * margin) - margin;
out.block = block.x;
out.color = float4(inst.color);
return out;";

const CURVES_HELPERS: &str = concat!(
    "\
// Where texel `i` of the block starting at row `row0` is sampled.
static inline float2 curve_at(uint i, float row0, float2 texels) {
    uint w = uint(texels.x);
    float x = float(i % w);
    float y = row0 + float(i / w);
    return float2((x + 0.5) / texels.x, (y + 0.5) / texels.y);
}

// A texel's first and second 16-bit words, high byte first.
static inline uint curve_word0(float4 t) {
    return uint(t.x * 255.0 + 0.5) * 256u + uint(t.y * 255.0 + 0.5);
}

static inline uint curve_word1(float4 t) {
    return uint(t.z * 255.0 + 0.5) * 256u + uint(t.w * 255.0 + 0.5);
}

// A point of a curve, in the glyph's box.
static inline float2 curve_point(float4 t) {
    return float2(float(curve_word0(t)), float(curve_word1(t))) / 65535.0;
}

// One curve's crossing of the ray along +x from the pixel's centre, its
// points relative to it in pixels: the coverage it adds and how near the
// crossing lies.
static inline float2 curve_ray(float2 p1, float2 p2, float2 p3) {
    uint code = (11892u >> ((p1.y > 0.0 ? 2u : 0u) + (p2.y > 0.0 ? 4u : 0u) + (p3.y > 0.0 ? 8u : 0u))) & 3u;
    if (code == 0u) {
        return float2(0.0, 0.0);
    }
    float ax = p1.x - 2.0 * p2.x + p3.x;
    float ay = p1.y - 2.0 * p2.y + p3.y;
    float bx = p1.x - p2.x;
    float by = p1.y - p2.y;
    float t1 = p1.y * 0.5 / by;
    float t2 = t1;
    if (abs(ay) > 0.0001 * abs(by)) {
        float d = sqrt(max(by * by - ay * p1.y, 0.0));
        float q = by >= 0.0 ? by + d : by - d;
        float near = q != 0.0 ? p1.y / q : 0.0;
        t1 = by >= 0.0 ? near : q / ay;
        t2 = by >= 0.0 ? q / ay : near;
    }
    float x1 = (ax * t1 - 2.0 * bx) * t1 + p1.x;
    float x2 = (ax * t2 - 2.0 * bx) * t2 + p1.x;
    float cov = 0.0;
    float wgt = 0.0;
    if ((code & 1u) != 0u) {
        cov += clamp(x1 + 0.5, 0.0, 1.0);
        wgt = max(wgt, clamp(1.0 - abs(x1) * 2.0, 0.0, 1.0));
    }
    if (code > 1u) {
        cov -= clamp(x2 + 0.5, 0.0, 1.0);
        wgt = max(wgt, clamp(1.0 - abs(x2) * 2.0, 0.0, 1.0));
    }
    return float2(cov, wgt);
}",
    "\n\n",
    ink_helper!(),
    "\n\n",
    clip_helper!()
);

const CURVES_FRAGMENT_BODY: &str = "\
// Two rays from the pixel's centre, along x through the curves of its row
// of bands and along y through its column's, each sorted so the ray stops
// at the first curve wholly behind it.
float row0 = floor(in.block + 0.5);
float2 texels = float2(float(tex.get_width()), float(tex.get_height()));
float2 uv = in.uv;
float2 fw = abs(dfdx(uv)) + abs(dfdy(uv));
float2 ppu = 1.0 / max(fw, float2(0.0000001, 0.0000001));
float4 head = tex.sample(samp, curve_at(0u, row0, texels));
uint hb = curve_word0(head);
uint vb = curve_word1(head);
float cov_x = 0.0;
float wgt_x = 0.0;
float cov_y = 0.0;
float wgt_y = 0.0;
if (hb > 0u && vb > 0u) {
    uint band = uint(clamp(uv.y * float(hb), 0.0, float(hb) - 1.0));
    float4 e = tex.sample(samp, curve_at(1u + band, row0, texels));
    uint start = curve_word0(e);
    uint n = curve_word1(e);
    // A curve wholly behind the ray ends the walk: the loop's bound comes
    // down to where it is.
    uint n_end = n;
    for (uint k = 0u; k < n_end; k++) {
        float4 pr = tex.sample(samp, curve_at(start + k / 2u, row0, texels));
        uint c = (k & 1u) == 0u ? curve_word0(pr) : curve_word1(pr);
        float2 p1 = (curve_point(tex.sample(samp, curve_at(c, row0, texels))) - uv) * ppu;
        float2 p2 = (curve_point(tex.sample(samp, curve_at(c + 1u, row0, texels))) - uv) * ppu;
        float2 p3 = (curve_point(tex.sample(samp, curve_at(c + 2u, row0, texels))) - uv) * ppu;
        if (max(max(p1.x, p2.x), p3.x) < -0.5) {
            n_end = k;
        } else {
            float2 r = curve_ray(p1, p2, p3);
            cov_x += r.x;
            wgt_x = max(wgt_x, r.y);
        }
    }
    uint column = uint(clamp(uv.x * float(vb), 0.0, float(vb) - 1.0));
    float4 f = tex.sample(samp, curve_at(1u + hb + column, row0, texels));
    uint first = curve_word0(f);
    uint m = curve_word1(f);
    uint m_end = m;
    for (uint k = 0u; k < m_end; k++) {
        float4 pr = tex.sample(samp, curve_at(first + k / 2u, row0, texels));
        uint c = (k & 1u) == 0u ? curve_word0(pr) : curve_word1(pr);
        float2 q1 = (curve_point(tex.sample(samp, curve_at(c, row0, texels))) - uv) * ppu;
        float2 q2 = (curve_point(tex.sample(samp, curve_at(c + 1u, row0, texels))) - uv) * ppu;
        float2 q3 = (curve_point(tex.sample(samp, curve_at(c + 2u, row0, texels))) - uv) * ppu;
        if (max(max(q1.y, q2.y), q3.y) < -0.5) {
            m_end = k;
        } else {
            float2 r = curve_ray(q1.yx, q2.yx, q3.yx);
            cov_y += r.x;
            wgt_y = max(wgt_y, r.y);
        }
    }
}
// Swapping the axes mirrors the outline: the column's count runs the other
// way round.
cov_y = -cov_y;
float mixed = abs(cov_x * wgt_x + cov_y * wgt_y) / max(wgt_x + wgt_y, 1.0 / 65536.0);
float covered = clamp(max(mixed, min(abs(cov_x), abs(cov_y))), 0.0, 1.0);
float cov = ink_coverage(covered, in.color.rgb);
float a = in.color.a * cov;
return float4(in.color.rgb * a, a) * clip_cover(in.position.xy, u.density, u.clip_shapes, u.clip_rect, u.clip_radii, u.outer_rect, u.outer_radii);";

const MESH_HELPERS: &str = concat!(
    clip_helper!(),
    "\n\n",
    dither_helper!(),
    "\n\n",
    ink_helper!()
);

const MESH_VERTEX_BODY: &str = "\
VertexIn v = verts[vid];

float2 pixel = float2(v.pos);
float2 vp = float2(u.viewport);
float2 ax = float2(u.axis_x);
float2 ay = float2(u.axis_y);
float2 ex = float2(v.extrude);
float2 at = ax * pixel.x + ay * pixel.y + float2(u.shift)
    + ax * (ex.x / max(length(ax), 0.000001)) + ay * (ex.y / max(length(ay), 0.000001));
float2 ndc = float2(at.x / vp.x * 2.0 - 1.0,
                    1.0 - at.y / vp.y * 2.0);

VOut out;
out.position = float4(ndc, 0.0, 1.0);
out.color = float4(v.color);
out.edge = v.edge;
return out;";

const MESH_FRAGMENT_BODY: &str = "\
// A dithered mesh's straight alpha carries how the target stores color in
// its whole part, two per code; the alpha is the fraction above it.
float store = floor(in.color.a * 0.5 + 0.25);
// A text fill's edge weights run below zero, one less their weight: its
// coverage weighs as a glyph's does, by its ink.
float edge = in.edge;
float cov = clamp(edge < -0.5 ? -1.0 - edge : edge, 0.0, 1.0);
if (edge < -0.5) {
    cov = ink_coverage(cov, in.color.rgb);
}
float a = (in.color.a - 2.0 * store) * cov;
float4 color = float4(in.color.rgb * a, a) * clip_cover(in.position.xy, u.density, u.clip_shapes, u.clip_rect, u.clip_radii, u.outer_rect, u.outer_radii);
if (store > 0.5) {
    color = dither(color, in.position.xy, uint(store));
}
return color;";

const PAINT_MESH_HELPERS: &str = concat!(
    gradient_ramp_helper!(),
    "\n\n",
    dither_helper!(),
    "\n\n",
    clip_helper!()
);

const PAINT_MESH_VERTEX_BODY: &str = "\
VertexIn v = verts[vid];

float2 pixel = float2(v.pos);
float2 vp = float2(u.viewport);
float2 ax = float2(u.axis_x);
float2 ay = float2(u.axis_y);
float2 ex = float2(v.extrude);
float2 at = ax * pixel.x + ay * pixel.y + float2(u.shift)
    + ax * (ex.x / max(length(ax), 0.000001)) + ay * (ex.y / max(length(ay), 0.000001));
float2 ndc = float2(at.x / vp.x * 2.0 - 1.0,
                    1.0 - at.y / vp.y * 2.0);

VOut out;
out.position = float4(ndc, 0.0, 1.0);
out.edge = v.edge;
out.ramp = float2(v.ramp);
out.conic = float2(v.conic);
out.lut_v = v.lut_v;
out.alpha = v.alpha;
out.mode = v.mode;
return out;";

const PAINT_MESH_FRAGMENT_BODY: &str = "\
float cov = clamp(in.edge, 0.0, 1.0);
// The ramp's raw parameter at the sample, then whether it reaches it:
// linear carries it, radial solves its circles, sweep turns about the
// center from the start angle.
uint kind = in.mode & 255u;
float2 t = float2(in.ramp.x, 1.0);
if (kind == 1u) {
    t = gradient_conic(in.ramp, in.conic.x, in.conic.y);
}
if (kind == 2u) {
    float turn = (atan2(in.ramp.y, in.ramp.x) - in.conic.x) * (1.0 / (2.0 * M_PI_F));
    t = float2(turn - floor(turn), 1.0);
}
float at = gradient_extend((in.mode >> 8u) & 255u, t.x);
// The LUT texel is premultiplied linear.
float4 grad = tex.sample(samp, float2(at, in.lut_v));
float4 color = grad * (in.alpha * cov * t.y * clip_cover(in.position.xy, u.density, u.clip_shapes, u.clip_rect, u.clip_radii, u.outer_rect, u.outer_radii));
uint store = in.mode >> 16u;
if (store != 0u) {
    color = dither(color, in.position.xy, store);
}
return color;";

const LINE_MESH_HELPERS: &str = concat!(
    clip_helper!(),
    "

// How far past the nearest dash of `dash` (dash, gap, dash, gap in quarter
// units) a point `t` along the line lies, in pattern units: negative
// inside a dash.
static inline float dash_outside(float t, uint dash) {
    float d0 = float(dash & 255u) * 0.25;
    float g0 = float((dash >> 8u) & 255u) * 0.25;
    float d1 = float((dash >> 16u) & 255u) * 0.25;
    float g1 = float(dash >> 24u) * 0.25;
    float period = max(d0 + g0 + d1 + g1, 0.000001);
    float p = t - floor(t / period) * period;
    float o = d0 + g0;
    float s = min(max(-p, p - d0), max(period - p, p - period - d0));
    if (d1 > 0.0) {
        s = min(s, min(max(o - p, p - o - d1), max(o - period - p, p + period - o - d1)));
    }
    return s;
}"
);

const LINE_MESH_VERTEX_BODY: &str = "\
VertexIn v = verts[vid];

float2 vp = float2(u.viewport);
float2 ax = float2(u.axis_x);
float2 ay = float2(u.axis_y);
uint p = v.pos;
float2 q = float2(float(p & 65535u), float(p >> 16u));
float2 ex = unpack_half2(v.extrude);
float2 at = ax * q.x + ay * q.y + float2(u.shift)
    + ax * (ex.x / max(length(ax), 0.000001)) + ay * (ex.y / max(length(ay), 0.000001));
float2 ndc = float2(at.x / vp.x * 2.0 - 1.0,
                    1.0 - at.y / vp.y * 2.0);
uint c = v.color;
float3 e = float3(float(c & 255u), float((c >> 8u) & 255u), float((c >> 16u) & 255u)) / 255.0;
float3 lo = e / 12.92;
float3 hi = pow((e + 0.055) / 1.055, float3(2.4));
float2 shape = unpack_half2(v.shape);

VOut out;
out.position = float4(ndc, 0.0, 1.0);
out.color = float4(mix(hi, lo, step(e, float3(0.04045))), float(c >> 24u) / 255.0);
out.dist = v.dist;
out.across = shape.y;
out.half_width = shape.x;
out.dash = v.dash;
return out;";

const LINE_MESH_FRAGMENT_BODY: &str = "\
float px = u.density.x;
float h = abs(in.half_width);
float span = max(h * px, 0.5);
float thin = min(2.0 * h * px, 1.0);
float across = abs(in.across) * px;
float cov = clamp(span + 0.5 - across, 0.0, 1.0);
float step_along = length(float2(dfdx(in.dist), dfdy(in.dist)));
if (in.dash != 0u) {
    float outside = dash_outside(in.dist, in.dash) / max(step_along, 0.000001);
    if (in.half_width < 0.0) {
        cov = clamp(span + 0.5 - length(float2(max(outside, 0.0), across)), 0.0, 1.0);
    } else {
        cov = cov * clamp(0.5 - outside, 0.0, 1.0);
    }
}
float a = in.color.a * cov * thin;
return float4(in.color.rgb * a, a) * clip_cover(in.position.xy, u.density, u.clip_shapes, u.clip_rect, u.clip_radii, u.outer_rect, u.outer_radii);";

/// The opening of a mesh's vertex body: its vertex and instance, and the
/// vertex's position, normal and tangent in the mesh's space.
macro_rules! scene_vertex_head {
    () => {
        "\
VertexIn v = verts[vid];
InstanceIn inst = instances[iid];
float3 p = float3(v.position);
float3 n = float3(v.normal);
float4 t = float4(v.tangent);
"
    };
}

/// The opening of a skinned mesh's vertex body: the vertex moved by its
/// joints, the weighted sum of their affines (three rows each), its normal
/// through the sum's cofactor, turned back out where the sum mirrors.
macro_rules! scene_skinned_head {
    () => {
        concat!(
            scene_vertex_head!(),
            "\
uint2 jp = v.joints;
uint2 wp = v.weights;
float4 w = float4(float(wp.x & 65535u), float(wp.x >> 16u), float(wp.y & 65535u),
    float(wp.y >> 16u)) / 65535.0;
float wsum = w.x + w.y + w.z + w.w;
if (wsum > 0.0) {
    w = w / wsum;
} else {
    w = float4(1.0, 0.0, 0.0, 0.0);
}
int j0 = int(min(jp.x & 65535u, 255u)) * 3;
int j1 = int(min(jp.x >> 16u, 255u)) * 3;
int j2 = int(min(jp.y & 65535u, 255u)) * 3;
int j3 = int(min(jp.y >> 16u, 255u)) * 3;
float4 s0 = float4(skin.joints[j0]) * w.x + float4(skin.joints[j1]) * w.y
    + float4(skin.joints[j2]) * w.z + float4(skin.joints[j3]) * w.w;
float4 s1 = float4(skin.joints[j0 + 1]) * w.x + float4(skin.joints[j1 + 1]) * w.y
    + float4(skin.joints[j2 + 1]) * w.z + float4(skin.joints[j3 + 1]) * w.w;
float4 s2 = float4(skin.joints[j0 + 2]) * w.x + float4(skin.joints[j1 + 2]) * w.y
    + float4(skin.joints[j2 + 2]) * w.z + float4(skin.joints[j3 + 2]) * w.w;
float3 a0 = float3(s0.x, s1.x, s2.x);
float3 a1 = float3(s0.y, s1.y, s2.y);
float3 a2 = float3(s0.z, s1.z, s2.z);
float sk = dot(a0, cross(a1, a2)) < 0.0 ? -1.0 : 1.0;
p = float3(dot(s0.xyz, p) + s0.w, dot(s1.xyz, p) + s1.w, dot(s2.xyz, p) + s2.w);
n = (cross(a1, a2) * n.x + cross(a2, a0) * n.y + cross(a0, a1) * n.z) * sk;
t = float4(a0 * t.x + a1 * t.y + a2 * t.z, t.w * sk);
"
        )
    };
}

/// The vertex in the world swayed by the frame's wind, where its material
/// asks (`MATERIAL_SWAY`), as `viso_gpu_abi::scene::sway` moves it, and how
/// its push changes about it (`Bend`): `bend`, `bend_v` along the texture's
/// `v`, and the wind's way, `blow`.
macro_rules! scene_sway {
    () => {
        "\
float3 bend = float3(0.0);
float bend_v = 0.0;
float2 blow = float2(0.0);
if ((uint(float4(material.mode).w) & 524288u) != 0u) {
    float4 sw = float4(material.sway);
    float4 wa = float4(u.wind[0]);
    float4 wb = float4(u.wind[1]);
    if (wa.z > 0.0) {
        float sh = max(sw.y, 0.001);
        float rise = (world.y - r1.w) / sh;
        float reach = clamp(rise, 0.0, 1.5);
        float3 at = float3(r0.w, r1.w, r2.w);
        if (sw.w > 0.5) {
            reach = clamp(float2(v.uv).y, 0.0, 1.0);
            at = world;
        }
        float gph = wa.w * (wa.x * at.x + wa.y * at.z) - wb.x;
        float gust = sin(gph) * 0.5 + 0.5;
        blow = wa.xy;
        if (sw.w > 0.5) {
            bend_v = wa.z * sw.x * (0.4 + 0.6 * gust) * 2.0 * reach;
            float ripple = wa.z * sw.x * sh * 0.3 * wa.w * cos(gph) * reach * reach;
            bend = float3(wa.x * ripple, 0.0, wa.y * ripple);
        } else if (rise > 0.0 && rise < 1.5) {
            bend = float3(0.0, wa.z * sw.x * (0.4 + 0.6 * gust) * 2.0 * rise, 0.0);
        }
        float push = wa.z * sw.x * sh * (0.4 + 0.6 * gust) * reach * reach;
        float shiver = sin(wb.y + (world.x * 1.7 + world.y * 2.3 + world.z * 1.3) * 2.0)
            * sw.z * wa.z * sh * 0.03 * reach;
        world = world + float3(wa.x * (push + shiver), shiver * 0.5, wa.y * (push + shiver));
    }
}
"
    };
}

/// The rest of the mesh program's vertex body, from the vertex's `p`, `n`
/// and `t`.
macro_rules! scene_mesh_tail {
    () => {
        concat!(
            "\
// The vertex in the world: the instance's affine, as three rows.
float4 r0 = float4(inst.row0);
float4 r1 = float4(inst.row1);
float4 r2 = float4(inst.row2);
// Drawn back along the latest step's motion by the frame's lag.
float3 world = float3(dot(r0.xyz, p) + r0.w, dot(r1.xyz, p) + r1.w, dot(r2.xyz, p) + r2.w)
    - float4(inst.motion).xyz * float4(u.motion).x;
",
            scene_sway!(),
            "\
// The normal through the cofactor of the linear part, so a non-uniform scale
// keeps it perpendicular to the surface, and turned back out by a mirroring
// instance, whose bitangents flip; the tangent through the linear part.
float3 c0 = float3(r0.x, r1.x, r2.x);
float3 c1 = float3(r0.y, r1.y, r2.y);
float3 c2 = float3(r0.z, r1.z, r2.z);
float side = dot(c0, cross(c1, c2)) < 0.0 ? -1.0 : 1.0;

VOut out;
out.position = float4(u.view_proj0) * world.x + float4(u.view_proj1) * world.y
    + float4(u.view_proj2) * world.z + float4(u.view_proj3);
out.world = world;
float3 wn = (cross(c1, c2) * n.x + cross(c2, c0) * n.y + cross(c0, c1) * n.z) * side;
float3 wt = c0 * t.x + c1 * t.y + c2 * t.z;
// A swayed surface sheared along the wind: its normal tilts back along the
// push's change, cloth's along its `v`, which falls along the bitangent.
if (bend_v != 0.0) {
    float3 bit = cross(wn, wt);
    float bl = length(bit);
    if (bl > 0.000001) {
        bend = bend - bit * (bend_v * t.w * side / bl);
    }
}
out.normal = wn - bend * (blow.x * wn.x + blow.y * wn.z);
out.tangent = float4(wt, t.w * side);
out.uv = float2(v.uv);
out.color = float4(inst.color);
// How much of the instance is drawn: all of it nearer than its fade band,
// none at its fade distance; a band of thresholds kept, below zero.
float fade_at = float4(inst.motion).w;
out.fade = fade_at > 0.0
    ? clamp((fade_at - length(float3(r0.w, r1.w, r2.w) - float4(u.camera).xyz)) / (0.2 * fade_at), 0.0, 1.0)
    : (fade_at < 0.0 ? fade_at : 1.0);
"
        )
    };
}

/// The vertex of a program that drops no fragment, past the instances it
/// cannot draw whole: one fading, in a band of thresholds or tinted clear
/// collapses to a point outside the view, left to the full program.
macro_rules! scene_whole_drop {
    () => {
        "\
if (out.fade < 1.0 || float4(inst.color).w <= 0.0) {
    out.position = float4(2.0, 2.0, 2.0, 1.0);
}
"
    };
}

/// The mesh and depth programs' vertex of an instance past its fade or
/// tinted clear, whose every fragment they drop: collapsed.
macro_rules! scene_gone_drop {
    () => {
        "\
if (float4(inst.color).w <= 0.0 || (float4(inst.motion).w > 0.0 && out.fade <= 0.0)) {
    out.position = float4(2.0, 2.0, 2.0, 1.0);
}
"
    };
}

/// The full mesh program's vertex as the second of a pair of draws (its
/// material's `fade.y`): the instances the program that drops no fragment
/// drew whole before it collapse, by a margin inside their fade band so
/// that none is left to neither.
macro_rules! scene_after_whole {
    () => {
        "\
float pair_at = float4(inst.motion).w;
if (float4(material.fade).y > 0.5 && float4(inst.color).w > 0.0
    && (pair_at == 0.0 || (pair_at > 0.0
        && pair_at - length(float3(r0.w, r1.w, r2.w) - float4(u.camera).xyz) >= 0.21 * pair_at))) {
    out.position = float4(2.0, 2.0, 2.0, 1.0);
}
"
    };
}

/// The rest of the depth program's vertex body, from the vertex's `p`.
macro_rules! scene_depth_tail {
    () => {
        scene_depth_tail!(scene_sway!())
    };
    ($sway:expr) => {
        concat!(
            "\
float4 r0 = float4(inst.row0);
float4 r1 = float4(inst.row1);
float4 r2 = float4(inst.row2);
float3 world = float3(dot(r0.xyz, p) + r0.w, dot(r1.xyz, p) + r1.w, dot(r2.xyz, p) + r2.w)
    - float4(inst.motion).xyz * float4(u.motion).x;
",
            $sway,
            "\
float4 clip = float4(u.view_proj0) * world.x + float4(u.view_proj1) * world.y
    + float4(u.view_proj2) * world.z + float4(u.view_proj3);

VOut out;
out.position = clip;
out.uv = float2(v.uv);
// Reversed depth: the clip depth falls away from the light. Divided per
// fragment, so a spot's perspective depth is the fragment's own.
out.light_zw = float2(clip.z, clip.w);
out.world = world;
out.tint_alpha = float4(inst.color).w;
// How much of the instance is drawn: all of it nearer than its fade band,
// none at its fade distance; a band of thresholds kept, below zero.
float fade_at = float4(inst.motion).w;
out.fade = fade_at > 0.0
    ? clamp((fade_at - length(float3(r0.w, r1.w, r2.w) - float4(u.camera).xyz)) / (0.2 * fade_at), 0.0, 1.0)
    : (fade_at < 0.0 ? fade_at : 1.0);
"
        )
    };
}

/// Where `q` falls in the tile of the impostor's view at grid point `$g`
/// (`float2`), into `$out`, as `viso_gpu_abi::scene::impostor_tile_uv`:
/// the view's direction on the hemi-octahedron, its right and up, the
/// point across them.
macro_rules! scene_impostor_tile {
    ($g:literal, $out:literal, $k:literal) => {
        concat!(
            "float2 io",
            $k,
            " = ",
            $g,
            " / (im_views - 1.0) * 2.0 - 1.0;
float3 iv",
            $k,
            " = float3((io",
            $k,
            ".x + io",
            $k,
            ".y) * 0.5, 0.0, (io",
            $k,
            ".x - io",
            $k,
            ".y) * 0.5);
iv",
            $k,
            ".y = 1.0 - abs(iv",
            $k,
            ".x) - abs(iv",
            $k,
            ".z);
iv",
            $k,
            " = iv",
            $k,
            " / max(length(iv",
            $k,
            "), 0.000000000001);
float3 ih",
            $k,
            " = iv",
            $k,
            ".y > 0.999 ? float3(0.0, 0.0, -1.0) : float3(0.0, 1.0, 0.0);
float3 ir",
            $k,
            " = cross(-iv",
            $k,
            ", ih",
            $k,
            ");
ir",
            $k,
            " = ir",
            $k,
            " / max(length(ir",
            $k,
            "), 0.000000000001);
float3 iu",
            $k,
            " = cross(iv",
            $k,
            ", ir",
            $k,
            ");
",
            $out,
            " = float2((",
            $g,
            ".x + 0.5 + dot(im_q, ir",
            $k,
            ") * im_k) / im_views,
    (",
            $g,
            ".y + 0.5 - dot(im_q, iu",
            $k,
            ") * im_k) / im_views);
"
        )
    };
}

/// An impostor's corner (`MATERIAL_IMPOSTOR`), before the tail places it,
/// as `viso_gpu_abi::scene::impostor_corner`: its quad across its sphere
/// turned to face the eye (solved from the view's projection, or the
/// direction toward it for an orthographic one) in the instance, which
/// corner by the vertex's `x` and `y` from the centre over the radius; `p`,
/// `n` and `t` its corner, normal and right; its three views about the eye's
/// direction, their weights `im_w` and its corner in each's tile, `im_t0`
/// to `im_t2`.
macro_rules! scene_impostor_head {
    () => {
        concat!(
            "\
bool im_on = (uint(float4(material.mode).w) & 4194304u) != 0u;
float2 im_t0 = float2(0.0);
float2 im_t1 = float2(0.0);
float2 im_t2 = float2(0.0);
float3 im_w = float3(1.0, 0.0, 0.0);
if (im_on) {
    float4 im_sphere = float4(material.interior[0]);
    float im_views = max(floor(float4(material.interior[1]).x), 2.0);
    float4 iq0 = float4(inst.row0);
    float4 iq1 = float4(inst.row1);
    float4 iq2 = float4(inst.row2);
    float3 ia0 = float3(iq0.x, iq1.x, iq2.x);
    float3 ia1 = float3(iq0.y, iq1.y, iq2.y);
    float3 ia2 = float3(iq0.z, iq1.z, iq2.z);
    float3 ic = im_sphere.xyz;
    float3 icw = float3(dot(iq0.xyz, ic) + iq0.w, dot(iq1.xyz, ic) + iq1.w, dot(iq2.xyz, ic) + iq2.w);
    float4 vp0 = float4(u.view_proj0);
    float4 vp1 = float4(u.view_proj1);
    float4 vp2 = float4(u.view_proj2);
    float4 vp3 = float4(u.view_proj3);
    float3 rx = float3(vp0.x, vp1.x, vp2.x);
    float3 ry = float3(vp0.y, vp1.y, vp2.y);
    float3 rz = float3(vp0.z, vp1.z, vp2.z);
    float3 rw = float3(vp0.w, vp1.w, vp2.w);
    float3 itoward = rz;
    if (dot(rw, rw) > 0.000000000001) {
        float3 ieye = -(cross(ry, rw) * vp3.x + cross(rw, rx) * vp3.y + cross(rx, ry) * vp3.w)
            / dot(rx, cross(ry, rw));
        itoward = ieye - icw;
    }
    float3 id = float3(dot(ia0, itoward) / max(dot(ia0, ia0), 0.000000000001),
        dot(ia1, itoward) / max(dot(ia1, ia1), 0.000000000001),
        dot(ia2, itoward) / max(dot(ia2, ia2), 0.000000000001));
    id.y = max(id.y, 0.0);
    float idl = length(id);
    id = idl > 0.000000000001 ? id / idl : float3(0.0, 1.0, 0.0);
    float3 ihint0 = id.y > 0.999 ? float3(0.0, 0.0, -1.0) : float3(0.0, 1.0, 0.0);
    float3 iright = cross(-id, ihint0);
    iright = iright / max(length(iright), 0.000000000001);
    float3 iup = cross(id, iright);
    float2 icorner = (p.xy - ic.xy) / max(im_sphere.w, 0.000000000001);
    float3 im_q = (iright * icorner.x + iup * icorner.y) * im_sphere.w;
    p = ic + im_q;
    n = id;
    t = float4(iright, 1.0);
    // The three views about it: the triangle of its grid cell it is in.
    float is = max(abs(id.x) + abs(id.y) + abs(id.z), 0.000000000001);
    float2 igrid = float2((id.x + id.z) / is * 0.5 + 0.5, (id.x - id.z) / is * 0.5 + 0.5);
    float2 iat = clamp(igrid, float2(0.0), float2(1.0)) * (im_views - 1.0);
    float2 icell = min(floor(iat), float2(im_views - 2.0));
    float2 if0 = iat - icell;
    float2 ig0 = icell;
    float2 ig1 = icell + float2(1.0, 0.0);
    float2 ig2 = icell + float2(0.0, 1.0);
    im_w = float3(1.0 - if0.x - if0.y, if0.x, if0.y);
    if (if0.x + if0.y > 1.0) {
        ig0 = icell + float2(1.0, 1.0);
        ig1 = icell + float2(0.0, 1.0);
        ig2 = icell + float2(1.0, 0.0);
        im_w = float3(if0.x + if0.y - 1.0, 1.0 - if0.x, 1.0 - if0.y);
    }
",
            "float im_k = 0.5 / max(im_sphere.w, 0.000000000001);\n",
            scene_impostor_tile!("ig0", "im_t0", "0"),
            scene_impostor_tile!("ig1", "im_t1", "1"),
            scene_impostor_tile!("ig2", "im_t2", "2"),
            "}\n"
        )
    };
}

/// An impostor's varyings, after the mesh program's extra: its three
/// views' tiles in its two texture coordinate sets and its color's first
/// two, the first two views' weights in its last two.
macro_rules! scene_impostor_mesh_out {
    () => {
        "\
if (im_on) {
    out.uv = im_t0;
    out.uv1 = im_t1;
    out.vertex_color = float4(im_t2, im_w.x, im_w.y);
}
"
    };
}

/// An impostor's varyings, after the depth program's extra: the tile of
/// the view that weighs most, opaque.
macro_rules! scene_impostor_depth_out {
    () => {
        "\
if (im_on) {
    out.uv = im_t0;
    if (im_w.y > im_w.x && im_w.y >= im_w.z) {
        out.uv = im_t1;
    } else if (im_w.z > im_w.x && im_w.z > im_w.y) {
        out.uv = im_t2;
    }
    out.uv1 = out.uv;
    out.vertex_alpha = 1.0;
}
"
    };
}

/// The mesh program's varyings of a vertex's extra: its second texture
/// coordinate set and its color, unpacked.
macro_rules! scene_mesh_extra {
    () => {
        "\
out.uv1 = float2(v.uv1);
uint2 cp = v.color;
out.vertex_color = float4(float(cp.x & 65535u), float(cp.x >> 16u), float(cp.y & 65535u),
    float(cp.y >> 16u)) / 65535.0;
"
    };
}

/// The depth program's varyings of a vertex's extra: its second texture
/// coordinate set and its color's alpha.
macro_rules! scene_depth_extra {
    () => {
        "\
out.uv1 = float2(v.uv1);
out.vertex_alpha = float(v.color.y >> 16u) / 65535.0;
"
    };
}

const SCENE_VERTEX_BODY: &str = concat!(
    scene_vertex_head!(),
    scene_mesh_tail!(),
    scene_after_whole!(),
    scene_gone_drop!(),
    "return out;"
);
/// [`SCENE_VERTEX_BODY`] of glass, which keeps an instance past its fade.
const SCENE_GLASS_VERTEX_BODY: &str = concat!(
    scene_vertex_head!(),
    scene_mesh_tail!(),
    scene_after_whole!(),
    "return out;"
);
const SCENE_WHOLE_VERTEX_BODY: &str = concat!(
    scene_vertex_head!(),
    scene_mesh_tail!(),
    scene_whole_drop!(),
    "return out;"
);
const SCENE_SKINNED_VERTEX_BODY: &str =
    concat!(scene_skinned_head!(), scene_mesh_tail!(), "return out;");
const SCENE_DEPTH_VERTEX_BODY: &str = concat!(
    scene_vertex_head!(),
    scene_depth_tail!(),
    scene_after_whole!(),
    scene_gone_drop!(),
    "return out;"
);
const SCENE_WHOLE_DEPTH_VERTEX_BODY: &str = concat!(
    scene_vertex_head!(),
    scene_depth_tail!(),
    scene_whole_drop!(),
    "return out;"
);
const SCENE_SKINNED_DEPTH_VERTEX_BODY: &str =
    concat!(scene_skinned_head!(), scene_depth_tail!(), "return out;");
/// The mesh program's vertex occlusion baked on the device: where the
/// material's `parallax.y` gives its map's width, the vertex's texel of the
/// map in the occlusion map's slot in place of its color's alpha.
macro_rules! scene_vertex_occlusion {
    () => {
        "\
uint vo_width = uint(float4(material.parallax).y);
if (vo_width > 0u) {
    float2 vo_size = float2(float(vo_width), float(occlusion_tex.get_height()));
    float2 vo_at = float2(float(vid % vo_width), float(vid / vo_width)) + 0.5;
    out.vertex_color.w = occlusion_tex.sample(material_samp, vo_at / vo_size).x;
}
"
    };
}

const SCENE_EXTRA_VERTEX_BODY: &str = concat!(
    scene_vertex_head!(),
    scene_impostor_head!(),
    scene_mesh_tail!(),
    scene_mesh_extra!(),
    scene_vertex_occlusion!(),
    scene_impostor_mesh_out!(),
    scene_after_whole!(),
    scene_gone_drop!(),
    "return out;"
);
/// [`SCENE_EXTRA_VERTEX_BODY`] of glass, which keeps an instance past its
/// fade.
const SCENE_EXTRA_GLASS_VERTEX_BODY: &str = concat!(
    scene_vertex_head!(),
    scene_impostor_head!(),
    scene_mesh_tail!(),
    scene_mesh_extra!(),
    scene_vertex_occlusion!(),
    scene_impostor_mesh_out!(),
    scene_after_whole!(),
    "return out;"
);
const SCENE_WHOLE_EXTRA_VERTEX_BODY: &str = concat!(
    scene_vertex_head!(),
    scene_impostor_head!(),
    scene_mesh_tail!(),
    scene_mesh_extra!(),
    scene_vertex_occlusion!(),
    scene_impostor_mesh_out!(),
    scene_whole_drop!(),
    "return out;"
);
const SCENE_EXTRA_SKINNED_VERTEX_BODY: &str = concat!(
    scene_skinned_head!(),
    scene_mesh_tail!(),
    scene_mesh_extra!(),
    "return out;"
);
const SCENE_EXTRA_DEPTH_VERTEX_BODY: &str = concat!(
    scene_vertex_head!(),
    scene_impostor_head!(),
    scene_depth_tail!(),
    scene_depth_extra!(),
    scene_impostor_depth_out!(),
    scene_after_whole!(),
    scene_gone_drop!(),
    "return out;"
);
const SCENE_WHOLE_EXTRA_DEPTH_VERTEX_BODY: &str = concat!(
    scene_vertex_head!(),
    scene_impostor_head!(),
    scene_depth_tail!(),
    scene_depth_extra!(),
    scene_impostor_depth_out!(),
    scene_whole_drop!(),
    "return out;"
);
const SCENE_EXTRA_SKINNED_DEPTH_VERTEX_BODY: &str = concat!(
    scene_skinned_head!(),
    scene_depth_tail!(),
    scene_depth_extra!(),
    "return out;"
);

/// The motion program's sway, in the depth program's place: a swaying
/// material's vertex where the wind moves it now, by the material's row in
/// the motion block; `still` where it stands.
macro_rules! scene_motion_sway {
    () => {
        "\
float3 still = world;
float4 msw = float4(mvec.sway);
if (msw.y > 0.0) {
    float4 nwa = float4(u.wind[0]);
    float4 nwb = float4(u.wind[1]);
    if (nwa.z > 0.0) {
        float nsh = max(msw.y, 0.001);
        float nreach = clamp((world.y - r1.w) / nsh, 0.0, 1.5);
        float3 nat = float3(r0.w, r1.w, r2.w);
        if (msw.w > 0.5) {
            nreach = clamp(float2(v.uv).y, 0.0, 1.0);
            nat = world;
        }
        float ngust = sin(nwa.w * (nwa.x * nat.x + nwa.y * nat.z) - nwb.x) * 0.5 + 0.5;
        float npush = nwa.z * msw.x * nsh * (0.4 + 0.6 * ngust) * nreach * nreach;
        float nshiver = sin(nwb.y + (world.x * 1.7 + world.y * 2.3 + world.z * 1.3) * 2.0)
            * msw.z * nwa.z * nsh * 0.03 * nreach;
        world = world + float3(nwa.x * (npush + nshiver), nshiver * 0.5, nwa.y * (npush + nshiver));
    }
}
"
    };
}

/// The rest of the motion program's vertex body, after the depth
/// program's: where the vertex was a fill ago, drawn back along its
/// instance's motion by how much of it it moved since, and swayed by the
/// wind of the fill before where its material sways; an instance that
/// neither moved nor sways draws nothing.
macro_rules! scene_motion_tail {
    () => {
        "\
float3 moved = float4(inst.motion).xyz;
float mk = float4(mvec.params).x;
float3 was = still - moved * mk;
if (msw.y > 0.0) {
    float4 pwa = float4(mvec.prev_wind[0]);
    float4 pwb = float4(mvec.prev_wind[1]);
    if (pwa.z > 0.0) {
        float3 porigin = float3(r0.w, r1.w, r2.w) - moved * mk;
        float psh = max(msw.y, 0.001);
        float preach = clamp((was.y - porigin.y) / psh, 0.0, 1.5);
        float3 pat = porigin;
        if (msw.w > 0.5) {
            preach = clamp(float2(v.uv).y, 0.0, 1.0);
            pat = was;
        }
        float pgust = sin(pwa.w * (pwa.x * pat.x + pwa.y * pat.z) - pwb.x) * 0.5 + 0.5;
        float ppush = pwa.z * msw.x * psh * (0.4 + 0.6 * pgust) * preach * preach;
        float pshiver = sin(pwb.y + (was.x * 1.7 + was.y * 2.3 + was.z * 1.3) * 2.0)
            * msw.z * pwa.z * psh * 0.03 * preach;
        was = was + float3(pwa.x * (ppush + pshiver), pshiver * 0.5, pwa.y * (ppush + pshiver));
    }
}
out.clip_xy = float2(clip.x, clip.y);
out.prev_clip = float4(mvec.prev_view_proj0) * was.x + float4(mvec.prev_view_proj1) * was.y
    + float4(mvec.prev_view_proj2) * was.z + float4(mvec.prev_view_proj3);
if (moved.x == 0.0 && moved.y == 0.0 && moved.z == 0.0 && msw.y <= 0.0) {
    out.position = float4(2.0, 2.0, 0.5, 1.0);
}
"
    };
}

const SCENE_MOTION_VERTEX_BODY: &str = concat!(
    scene_vertex_head!(),
    scene_depth_tail!(scene_motion_sway!()),
    scene_motion_tail!(),
    "return out;"
);
const SCENE_SKINNED_MOTION_VERTEX_BODY: &str = concat!(
    scene_skinned_head!(),
    scene_depth_tail!(scene_motion_sway!()),
    scene_motion_tail!(),
    "return out;"
);

/// A screen program's vertex body: the vertex's position is its clip-space
/// `x` and `y`, at the far plane; its instance is unread.
const SCENE_SCREEN_VERTEX_BODY: &str = "\
VertexIn v = verts[vid];
InstanceIn inst = instances[iid];
float3 p = float3(v.position);
VOut out;
out.position = float4(p.x, p.y, 0.0, 1.0);
out.ndc = float2(p.x, p.y);
return out;";

const SCENE_SKY_FRAGMENT_BODY: &str = "\
// The view ray: from the near plane toward twice as far in depth.
float2 ndc = in.ndc;
float4 i0 = float4(u.inv_view_proj0);
float4 i1 = float4(u.inv_view_proj1);
float4 i2 = float4(u.inv_view_proj2);
float4 i3 = float4(u.inv_view_proj3);
float4 pn = i0 * ndc.x + i1 * ndc.y + i2 * 1.0 + i3;
float4 pf = i0 * ndc.x + i1 * ndc.y + i2 * 0.5 + i3;
float3 d = normalize(pf.xyz / pf.w - pn.xyz / pn.w);
// How far apart a pixel's view rays are, taken before any branch.
float foot = max(length(dfdx(d)), length(dfdy(d)));
float4 dome = float4(sky.dome);
float3 c = float3(0.0);
if (dome.x > 0.0) {
    // The environment as the dome: its full map, or its prefiltered atlas.
    float2 du = env_direction(d);
    if (dome.y < 0.5) {
        c = dome_tex.sample(dome_samp, du, level(0.0)).xyz;
    } else {
        float k0 = floor(dome.z);
        float k1 = min(k0 + 1.0, 5.0);
        float3 e0 = env_tex.sample(env_samp, env_atlas(du, k0), level(0.0)).xyz;
        float3 e1 = env_tex.sample(env_samp, env_atlas(du, k1), level(0.0)).xyz;
        c = e0 + (e1 - e0) * (dome.z - k0);
    }
    c = c * dome.x;
} else {
// The Perez functions of the luminance and the two chromaticities.
float altitude = d.y;
float cos_theta = max(altitude, 0.01);
float cos_gamma = clamp(dot(d, float4(sky.sun_model).xyz), -1.0, 1.0);
float gamma = acos(cos_gamma);
float4 py = float4(sky.perez_y);
float4 px = float4(sky.perez_x);
float4 pc = float4(sky.perez_yc);
float4 pe = float4(sky.perez_e);
float4 zen = float4(sky.zenith);
float big_y = zen.x * ((1.0 + py.x * exp(py.y / cos_theta))
    * (1.0 + py.z * exp(py.w * gamma) + pe.x * cos_gamma * cos_gamma)) * pe.w;
float cx = zen.y * ((1.0 + px.x * exp(px.y / cos_theta))
    * (1.0 + px.z * exp(px.w * gamma) + pe.y * cos_gamma * cos_gamma));
float cy = max(zen.z * ((1.0 + pc.x * exp(pc.y / cos_theta))
    * (1.0 + pc.z * exp(pc.w * gamma) + pe.z * cos_gamma * cos_gamma)), 0.0001);
float below = clamp(-altitude * 3.0, 0.0, 1.0);

// xyY to XYZ to linear sRGB.
float big_x = cx * (big_y / cy);
float big_z = (1.0 - cx - cy) * (big_y / cy);
float4 blend = float4(sky.blend);
float day_weight = (1.0 - below * zen.w) * blend.x;
float3 day = float3(max(3.2406 * big_x - 1.5372 * big_y - 0.4986 * big_z, 0.0),
    max(-0.9689 * big_x + 1.8758 * big_y + 0.0415 * big_z, 0.0),
    max(0.0557 * big_x - 0.204 * big_y + 1.057 * big_z, 0.0)) * day_weight;

// The night dome as the day fades, and the twilight's glow.
float height = sqrt(max(altitude, 0.0));
float night_weight = (1.0 - blend.x) * (1.0 - 0.55 * below);
float4 sun = float4(sky.sun);
float facing = dot(d, sun.xyz);
float sun_gamma = acos(clamp(facing, -1.0, 1.0));
float glow = exp(-abs(altitude) * 7.0) * exp(-sun_gamma * 3.5);
float3 night = float3(0.0035, 0.0055, 0.011)
    + (float3(0.001, 0.0018, 0.0045) - float3(0.0035, 0.0055, 0.011)) * height;
float3 dusk = (float3(0.01, 0.018, 0.045) * (0.35 + 0.65 * height)
    + float3(0.1, 0.032, 0.006) * glow) * blend.y;
c = day + night * night_weight + dusk;

// The sun's disc, its rim smoothed, by the angle from its centre.
if (sun.w > 0.0 && facing > 0.0) {
    float angle = length(cross(d, sun.xyz));
    float t = clamp((angle - sun.w * 0.85) / (sun.w * 1.15 - sun.w * 0.85), 0.0, 1.0);
    c = c + float4(sky.sun_radiance).xyz * (1.0 - t * t * (3.0 - 2.0 * t));
}

// The stars: a cell of a cube's face about the eye each, holding one by
// its hash, round and no smaller than the pixel, as bright however large.
float4 st = float4(sky.stars);
float star_night = (1.0 - blend.x) * clamp((altitude + 0.02) * 20.0, 0.0, 1.0);
if (st.x > 0.0 && star_night > 0.0) {
    float sc = cos(st.w);
    float ss = sin(st.w);
    float3 r = float3(d.x * sc - d.z * ss, d.y, d.x * ss + d.z * sc);
    float3 ar = abs(r);
    int face = 0;
    float2 fuv = float2(0.0);
    float major = 1.0;
    if (ar.x >= ar.y && ar.x >= ar.z) {
        face = 1;
        if (r.x > 0.0) {
            face = 0;
        }
        fuv = float2(r.z, r.y) / ar.x;
        major = ar.x;
    } else if (ar.y >= ar.z) {
        face = 3;
        if (r.y > 0.0) {
            face = 2;
        }
        fuv = float2(r.x, r.z) / ar.y;
        major = ar.y;
    } else {
        face = 5;
        if (r.z > 0.0) {
            face = 4;
        }
        fuv = float2(r.x, r.y) / ar.z;
        major = ar.z;
    }
    float fine = max(foot * st.y * 0.5 / (major * major), 0.0001);
    float lod = max(ceil(log2(fine / 0.25)), 0.0);
    float cells = st.y * exp2(-lod);
    float per_pixel = fine * exp2(-lod);
    float2 g = (fuv * 0.5 + 0.5) * cells;
    float2 cell = floor(g);
    uint hx = uint(int(cell.x) + 1048576);
    uint hy = uint(int(cell.y) + face * 8192 + 1048576);
    uint h = (hx * 2376512323u) ^ (hy * 3625334849u);
    h = h ^ (h >> 16u);
    h = h * 2146121005u;
    h = h ^ (h >> 15u);
    h = h * 2221713035u;
    h = h ^ (h >> 16u);
    if (float(h & 1023u) / 1024.0 < st.z) {
        uint h2 = h * 747796405u + 2891336453u;
        h2 = h2 ^ (h2 >> 16u);
        h2 = h2 * 2246822519u;
        h2 = h2 ^ (h2 >> 13u);
        float2 at = cell + float2(0.25) + float2(float(h2 & 1023u), float((h2 >> 10u) & 1023u)) / 1024.0 * 0.5;
        float sm = float((h2 >> 20u) & 1023u) / 1024.0;
        float bright = sm * sm * sm * sm * sm * sm;
        float rad = clamp(per_pixel * 0.8, 0.03, 0.2);
        float2 off = g - at;
        float e = exp(-dot(off, off) / (rad * rad));
        float warm = float(h2 >> 30u) / 3.0;
        float k = st.x * bright * e * star_night * 0.1 / (rad * rad);
        c = c + float3(0.75 + 0.25 * warm, 0.85, 1.0 - 0.35 * warm) * k;
    }
}
}
// Under the water, below its surface the view meets only its depths.
if (float4(u.water[1]).z > 0.5 && d.y <= 0.0) {
    return float4(float4(u.fog).xyz, 1.0);
}
float3 m = c * float4(u.camera).w;
// The fog over the sky: its depth out along the ray, thinning with height as
// the frame's fog does, or from the eye's height where that is as thick
// everywhere, so the horizon is fogged as wholly as the far ground.
float4 sky_fog_color = float4(u.fog);
float sky_k = float4(u.light_color).w;
float sky_base = float4(u.motion).y;
if (sky_k <= 0.0) {
    sky_k = 1.0 / 120.0;
    sky_base = float4(u.camera).y;
}
float sky_y0 = float4(u.camera).y + float4(u.ambient).z * d.y;
float sky_depth = sky_fog_color.w * exp(min(-sky_k * (sky_y0 - sky_base), 80.0)) / (sky_k * max(d.y, 1e-4));
// Under the water, the sky is seen through the water up to its surface.
if (float4(u.water[1]).z > 0.5) {
    sky_depth = sky_fog_color.w * max(float4(u.water[0]).w - float4(u.camera).y, 0.0) / max(d.y, 1e-4);
}
float sky_fog = sky_fog_color.w > 0.0 ? 1.0 - exp(-sky_depth) : 0.0;
if (float4(u.ambient).w > 0.5) {
    float3 hm = min(max(m, float3(0.0)), float3(60000.0));
    return float4(min(max(hm + (sky_fog_color.xyz - hm) * sky_fog, float3(0.0)), float3(60000.0)), 1.0);
}
float3 tm = clamp(tonemap(m), 0.0, 1.0);
return float4(clamp(tm + (sky_fog_color.xyz - tm) * sky_fog, 0.0, 1.0), 1.0);";

/// Reading the view's packed depth back into the world, shared by the
/// occlusion and the temporal resolve.
macro_rules! scene_depth_helpers {
    () => {
        "\
// The depth a packed texel holds: 24 bits, the most significant byte in red.
static inline float unpack_depth(float4 t) {
    float3 b = floor(t.xyz * 255.0 + 0.5);
    return (b.x * 65536.0 + b.y * 256.0 + b.z) / 16777215.0;
}

// The world point at clip-space `ndc` and depth `z`, by the four columns of
// the inverse view-projection.
static inline float3 unproject(float4 i0, float4 i1, float4 i2, float4 i3, float2 ndc, float z) {
    float4 p = i0 * ndc.x + i1 * ndc.y + i2 * z + i3;
    return p.xyz / p.w;
}"
    };
}

const SCENE_TAA_HELPERS: &str = scene_depth_helpers!();

const SCENE_AO_HELPERS: &str = concat!(
    scene_depth_helpers!(),
    "

// Smoothstep over [0, 1].
static inline float ramp(float t) {
    float c = clamp(t, 0.0, 1.0);
    return c * c * (3.0 - 2.0 * c);
}"
);

const SCENE_AO_FRAGMENT_BODY: &str = "\
float4 i0 = float4(ao.inv_view_proj0);
float4 i1 = float4(ao.inv_view_proj1);
float4 i2 = float4(ao.inv_view_proj2);
float4 i3 = float4(ao.inv_view_proj3);
float3 eye = float4(u.camera).xyz;
float2 ndc = in.ndc;
float2 uv = float2(ndc.x * 0.5 + 0.5, 0.5 - ndc.y * 0.5);
float z = 1.0 - unpack_depth(depth_tex.sample(point_samp, uv, level(0.0)));
if (z <= 0.0) {
    return float4(1.0, 0.0, 0.0, 1.0);
}
float3 p = unproject(i0, i1, i2, i3, ndc, z);
float d = length(p - eye);

// The neighbours' points, each axis's slope from the side nearer in depth.
float4 texel = float4(ao.texel);
float2 ul = uv + float2(-texel.x, 0.0);
float2 ur = uv + float2(texel.x, 0.0);
float2 uu = uv + float2(0.0, -texel.y);
float2 ud = uv + float2(0.0, texel.y);
float zl = 1.0 - unpack_depth(depth_tex.sample(point_samp, ul, level(0.0)));
float zr = 1.0 - unpack_depth(depth_tex.sample(point_samp, ur, level(0.0)));
float zu = 1.0 - unpack_depth(depth_tex.sample(point_samp, uu, level(0.0)));
float zd = 1.0 - unpack_depth(depth_tex.sample(point_samp, ud, level(0.0)));
float3 pl = float3(0.0);
float3 pr = float3(0.0);
float3 pu = float3(0.0);
float3 pd = float3(0.0);
float dl = 0.0;
float dr = 0.0;
float du = 0.0;
float dd = 0.0;
if (zl > 0.0) {
    pl = unproject(i0, i1, i2, i3, float2(ul.x * 2.0 - 1.0, 1.0 - ul.y * 2.0), zl);
    dl = length(pl - eye);
}
if (zr > 0.0) {
    pr = unproject(i0, i1, i2, i3, float2(ur.x * 2.0 - 1.0, 1.0 - ur.y * 2.0), zr);
    dr = length(pr - eye);
}
if (zu > 0.0) {
    pu = unproject(i0, i1, i2, i3, float2(uu.x * 2.0 - 1.0, 1.0 - uu.y * 2.0), zu);
    du = length(pu - eye);
}
if (zd > 0.0) {
    pd = unproject(i0, i1, i2, i3, float2(ud.x * 2.0 - 1.0, 1.0 - ud.y * 2.0), zd);
    dd = length(pd - eye);
}
float3 ddx = pr - p;
if (dr <= 0.0 || (dl > 0.0 && abs(dl - d) < abs(dr - d))) {
    ddx = p - pl;
}
float3 ddy = pd - p;
if (dd <= 0.0 || (du > 0.0 && abs(du - d) < abs(dd - d))) {
    ddy = p - pu;
}
float3 to_eye = eye - p;
float3 n = cross(ddx, ddy);
if (length(n) < 0.000000000001) {
    n = to_eye;
}
n = normalize(n);
if (dot(n, to_eye) < 0.0) {
    n = -n;
}
float3 view = normalize(eye - p);
float4 params = float4(ao.params);
float radius = params.x;
float bias = params.y + d * params.z;
float3 lifted = p + n * bias;
int slices = max(int(params.w), 1);
int steps = max(int(float4(ao.gi).w), 1);

// The radius on screen, in texels, by the world one texel spans here.
float3 across = unproject(i0, i1, i2, i3, float2(ndc.x + 2.0 * texel.x, ndc.y), z);
float reach = min(radius / max(length(across - p), 0.000000001), 256.0);
float a = 1.0;
if (reach >= 1.0) {
    // Interleaved gradient noise of the texel turns the slices and moves
    // the steps.
    float px = floor(uv.x * texel.z);
    float py = floor(uv.y * texel.w);
    float inner = 0.06711056 * px + 0.00583715 * py;
    float outer = 52.9829189 * (inner - floor(inner));
    float turn = outer - floor(outer);
    float inner2 = 0.06711056 * (px + 5.588238) + 0.00583715 * (py + 5.588238);
    float outer2 = 52.9829189 * (inner2 - floor(inner2));
    float shift = outer2 - floor(outer2);
    float fall_from = radius * 0.4;
    float seen = 0.0;
    for (int i = 0; i < slices; ++i) {
        float phi = (float(i) + turn) / float(slices) * 3.14159265;
        float2 dir = float2(cos(phi), sin(phi)) * texel.xy;
        float2 au = uv + dir;
        float3 t = unproject(i0, i1, i2, i3, float2(au.x * 2.0 - 1.0, 1.0 - au.y * 2.0), z) - p;
        float3 ortho = normalize(t - view * dot(t, view));
        float3 axis = normalize(cross(ortho, view));
        float3 projected = n - axis * dot(n, axis);
        float len = length(projected);
        if (len >= 0.000001) {
            float cos_n = clamp(dot(projected, view) / len, 0.0, 1.0);
            float gamma = (dot(ortho, projected) < 0.0 ? -1.0 : 1.0) * acos(cos_n);
            float low0 = cos(gamma + 1.57079633);
            float low1 = cos(gamma - 1.57079633);
            float high0 = low0;
            float high1 = low1;
            for (int j = 0; j < steps; ++j) {
                float sj = (float(j) + shift) / float(steps);
                float r = max(sj * sj * reach, 1.0);
                float2 u0 = uv + dir * r;
                float2 u1 = uv - dir * r;
                // The farther the tap, the coarser the level it reads, at
                // the centre of the level's texel there.
                float lv = clamp(floor(log2(r) - 3.3), 0.0, 3.0);
                float2 cells = ceil(texel.zw / exp2(lv));
                float2 s0 = (clamp(floor(u0 * cells), float2(0.0), cells - float2(1.0)) + float2(0.5)) / cells;
                float2 s1 = (clamp(floor(u1 * cells), float2(0.0), cells - float2(1.0)) + float2(0.5)) / cells;
                float4 t0 = float4(0.0);
                float4 t1 = float4(0.0);
                if (lv < 0.5) {
                    t0 = depth_tex.sample(point_samp, s0, level(0.0));
                    t1 = depth_tex.sample(point_samp, s1, level(0.0));
                } else {
                    if (lv < 1.5) {
                        t0 = depth1_tex.sample(light_samp, s0, level(0.0));
                        t1 = depth1_tex.sample(light_samp, s1, level(0.0));
                    } else {
                        if (lv < 2.5) {
                            t0 = depth2_tex.sample(light_samp, s0, level(0.0));
                            t1 = depth2_tex.sample(light_samp, s1, level(0.0));
                        } else {
                            t0 = depth3_tex.sample(light_samp, s0, level(0.0));
                            t1 = depth3_tex.sample(light_samp, s1, level(0.0));
                        }
                    }
                }
                if (u0.x >= 0.0 && u0.y >= 0.0 && u0.x <= 1.0 && u0.y <= 1.0) {
                    float z0 = 1.0 - unpack_depth(t0);
                    if (z0 > 0.0) {
                        float3 q0 = unproject(i0, i1, i2, i3, float2(s0.x * 2.0 - 1.0, 1.0 - s0.y * 2.0), z0);
                        float3 e0 = q0 - lifted;
                        float l0 = max(length(e0), 0.000000001);
                        float f0 = clamp(1.0 - (l0 - fall_from) / (radius - fall_from), 0.0, 1.0);
                        high0 = max(high0, low0 + (dot(e0, view) / l0 - low0) * f0);
                    }
                }
                if (u1.x >= 0.0 && u1.y >= 0.0 && u1.x <= 1.0 && u1.y <= 1.0) {
                    float z1 = 1.0 - unpack_depth(t1);
                    if (z1 > 0.0) {
                        float3 q1 = unproject(i0, i1, i2, i3, float2(s1.x * 2.0 - 1.0, 1.0 - s1.y * 2.0), z1);
                        float3 e1 = q1 - lifted;
                        float l1 = max(length(e1), 0.000000001);
                        float f1 = clamp(1.0 - (l1 - fall_from) / (radius - fall_from), 0.0, 1.0);
                        high1 = max(high1, low1 + (dot(e1, view) / l1 - low1) * f1);
                    }
                }
            }
            float h1 = acos(clamp(high0, -1.0, 1.0));
            float h0 = -acos(clamp(high1, -1.0, 1.0));
            h0 = gamma + clamp(h0 - gamma, -1.57079633, 1.57079633);
            h1 = gamma + clamp(h1 - gamma, -1.57079633, 1.57079633);
            float arc0 = (cos_n + 2.0 * h0 * sin(gamma) - cos(2.0 * h0 - gamma)) * 0.25;
            float arc1 = (cos_n + 2.0 * h1 * sin(gamma) - cos(2.0 * h1 - gamma)) * 0.25;
            seen = seen + len * (arc0 + arc1);
        }
    }
    a = clamp(seen / float(slices), 0.0, 1.0);
}

// The occlusion, and the distance in sixteen bits for the blur.
float e = clamp(log2(1.0 + d) / 16.0, 0.0, 1.0);
float v = floor(e * 65535.0);
float hi = floor(v / 256.0);
float lo = v - hi * 256.0;
return float4(a, hi / 255.0, lo / 255.0, 1.0);";

const SCENE_AO_DEPTH_DOWN_HELPERS: &str = concat!(
    scene_depth_helpers!(),
    "

// A depth packed into 24 bits, the most significant byte in red.
static inline float4 pack_depth(float z) {
    float v = floor(clamp(z, 0.0, 1.0) * 16777215.0);
    float hi = floor(v * (1.0 / 65536.0));
    float rest = v - hi * 65536.0;
    float mid = floor(rest * (1.0 / 256.0));
    float lo = rest - mid * 256.0;
    return float4(hi, mid, lo, 255.0) / 255.0;
}"
);

const SCENE_SSR_DEPTH_DOWN_FRAGMENT_BODY: &str = "\
float2 ndc = in.ndc;
float2 uv = float2(ndc.x * 0.5 + 0.5, 0.5 - ndc.y * 0.5);
float2 h = float4(ao.texel).xy * 0.25;
float za = 1.0 - unpack_depth(depth_tex.sample(point_samp, uv + float2(-h.x, -h.y), level(0.0)));
float zb = 1.0 - unpack_depth(depth_tex.sample(point_samp, uv + float2(h.x, -h.y), level(0.0)));
float zc = 1.0 - unpack_depth(depth_tex.sample(point_samp, uv + float2(-h.x, h.y), level(0.0)));
float zd = 1.0 - unpack_depth(depth_tex.sample(point_samp, uv + float2(h.x, h.y), level(0.0)));
return pack_depth(1.0 - max(max(za, zb), max(zc, zd)));";

const SCENE_AO_DEPTH_DOWN_FRAGMENT_BODY: &str = "\
float4 i0 = float4(ao.inv_view_proj0);
float4 i1 = float4(ao.inv_view_proj1);
float4 i2 = float4(ao.inv_view_proj2);
float4 i3 = float4(ao.inv_view_proj3);
float3 eye = float4(u.camera).xyz;
float2 ndc = in.ndc;
float2 uv = float2(ndc.x * 0.5 + 0.5, 0.5 - ndc.y * 0.5);
float4 texel = float4(ao.texel);
float2 h = texel.xy * 0.25;
float2 ua = uv + float2(-h.x, -h.y);
float2 ub = uv + float2(h.x, -h.y);
float2 uc = uv + float2(-h.x, h.y);
float2 ud = uv + float2(h.x, h.y);
float za = 1.0 - unpack_depth(depth_tex.sample(point_samp, ua, level(0.0)));
float zb = 1.0 - unpack_depth(depth_tex.sample(point_samp, ub, level(0.0)));
float zc = 1.0 - unpack_depth(depth_tex.sample(point_samp, uc, level(0.0)));
float zd = 1.0 - unpack_depth(depth_tex.sample(point_samp, ud, level(0.0)));
float da = 0.0;
float db = 0.0;
float dc = 0.0;
float dd = 0.0;
if (za > 0.0) {
    da = length(unproject(i0, i1, i2, i3, float2(ua.x * 2.0 - 1.0, 1.0 - ua.y * 2.0), za) - eye);
}
if (zb > 0.0) {
    db = length(unproject(i0, i1, i2, i3, float2(ub.x * 2.0 - 1.0, 1.0 - ub.y * 2.0), zb) - eye);
}
if (zc > 0.0) {
    dc = length(unproject(i0, i1, i2, i3, float2(uc.x * 2.0 - 1.0, 1.0 - uc.y * 2.0), zc) - eye);
}
if (zd > 0.0) {
    dd = length(unproject(i0, i1, i2, i3, float2(ud.x * 2.0 - 1.0, 1.0 - ud.y * 2.0), zd) - eye);
}
float farthest = max(max(da, db), max(dc, dd));
if (farthest <= 0.0) {
    return pack_depth(1.0);
}
float reach = float4(ao.params).x * 0.75;
float fall_from = reach * 0.4;
float sum = 0.0;
float weight = 0.0;
if (da > 0.0) {
    float wa = clamp(1.0 - (farthest - da - fall_from) / (reach - fall_from), 0.0, 1.0);
    sum = sum + wa * za;
    weight = weight + wa;
}
if (db > 0.0) {
    float wb = clamp(1.0 - (farthest - db - fall_from) / (reach - fall_from), 0.0, 1.0);
    sum = sum + wb * zb;
    weight = weight + wb;
}
if (dc > 0.0) {
    float wc = clamp(1.0 - (farthest - dc - fall_from) / (reach - fall_from), 0.0, 1.0);
    sum = sum + wc * zc;
    weight = weight + wc;
}
if (dd > 0.0) {
    float wd = clamp(1.0 - (farthest - dd - fall_from) / (reach - fall_from), 0.0, 1.0);
    sum = sum + wd * zd;
    weight = weight + wd;
}
return pack_depth(1.0 - sum / weight);";

const SCENE_AO_BLUR_FRAGMENT_BODY: &str = "\
float2 ndc = in.ndc;
float2 uv = float2(ndc.x * 0.5 + 0.5, 0.5 - ndc.y * 0.5);
float4 c = depth_tex.sample(point_samp, uv, level(0.0));
float d = exp2((floor(c.y * 255.0 + 0.5) * 256.0 + floor(c.z * 255.0 + 0.5)) / 65535.0 * 16.0) - 1.0;
float4 st = float4(ao.step);
float4 light = float4(0.0);
if (st.z > 0.5) {
    light = light_tex.sample(light_samp, uv, level(0.0));
}
if (d <= 0.0) {
    if (st.z > 0.5) {
        return float4(c.x, light.x, light.y, light.z);
    }
    return float4(c.x, c.y, c.z, 1.0);
}
float sigma = 0.03 * d + 0.02;
float sum = 0.0;
float weight = 0.0;
for (int k = 0; k < 9; ++k) {
    float kf = float(k) - 4.0;
    float4 s = depth_tex.sample(point_samp, uv + st.xy * kf, level(0.0));
    float sd = exp2((floor(s.y * 255.0 + 0.5) * 256.0 + floor(s.z * 255.0 + 0.5)) / 65535.0 * 16.0) - 1.0;
    float dz = (sd - d) / sigma;
    if (sd > 0.0) {
        float w = exp(-kf * kf * 0.1033) * exp(-dz * dz);
        sum = sum + s.x * w;
        weight = weight + w;
    }
}
if (st.z > 0.5) {
    return float4(sum / max(weight, 0.0001), light.x, light.y, light.z);
}
return float4(sum / max(weight, 0.0001), c.y, c.z, 1.0);";

const SCENE_SSR_FRAGMENT_BODY: &str = "\
float4 i0 = float4(ssr.inv_view_proj0);
float4 i1 = float4(ssr.inv_view_proj1);
float4 i2 = float4(ssr.inv_view_proj2);
float4 i3 = float4(ssr.inv_view_proj3);
float4 params = float4(ssr.params);
float3 eye = float4(u.camera).xyz;
float2 ndc = in.ndc;
float2 uv = float2(ndc.x * 0.5 + 0.5, 0.5 - ndc.y * 0.5);
float z = 1.0 - unpack_depth(depth_tex.sample(point_samp, uv, level(0.0)));
int steps = int(params.z);
if (z <= 0.0 || steps < 1) {
    return float4(0.0);
}
float3 p = unproject(i0, i1, i2, i3, ndc, z);
float d = length(p - eye);

// The neighbours' points, each axis's slope from the side nearer in depth.
float4 texel = float4(ssr.texel);
float2 ul = uv + float2(-texel.x, 0.0);
float2 ur = uv + float2(texel.x, 0.0);
float2 uu = uv + float2(0.0, -texel.y);
float2 ud = uv + float2(0.0, texel.y);
float zl = 1.0 - unpack_depth(depth_tex.sample(point_samp, ul, level(0.0)));
float zr = 1.0 - unpack_depth(depth_tex.sample(point_samp, ur, level(0.0)));
float zu = 1.0 - unpack_depth(depth_tex.sample(point_samp, uu, level(0.0)));
float zd = 1.0 - unpack_depth(depth_tex.sample(point_samp, ud, level(0.0)));
float3 pl = float3(0.0);
float3 pr = float3(0.0);
float3 pu = float3(0.0);
float3 pd = float3(0.0);
float dl = 0.0;
float dr = 0.0;
float du = 0.0;
float dd = 0.0;
if (zl > 0.0) {
    pl = unproject(i0, i1, i2, i3, float2(ul.x * 2.0 - 1.0, 1.0 - ul.y * 2.0), zl);
    dl = length(pl - eye);
}
if (zr > 0.0) {
    pr = unproject(i0, i1, i2, i3, float2(ur.x * 2.0 - 1.0, 1.0 - ur.y * 2.0), zr);
    dr = length(pr - eye);
}
if (zu > 0.0) {
    pu = unproject(i0, i1, i2, i3, float2(uu.x * 2.0 - 1.0, 1.0 - uu.y * 2.0), zu);
    du = length(pu - eye);
}
if (zd > 0.0) {
    pd = unproject(i0, i1, i2, i3, float2(ud.x * 2.0 - 1.0, 1.0 - ud.y * 2.0), zd);
    dd = length(pd - eye);
}
float3 ddx = pr - p;
if (dr <= 0.0 || (dl > 0.0 && abs(dl - d) < abs(dr - d))) {
    ddx = p - pl;
}
float3 ddy = pd - p;
if (dd <= 0.0 || (du > 0.0 && abs(du - d) < abs(dd - d))) {
    ddy = p - pu;
}
float3 to_eye = eye - p;
float3 n = cross(ddx, ddy);
if (length(n) < 0.000000000001) {
    n = to_eye;
}
n = normalize(n);
if (dot(n, to_eye) < 0.0) {
    n = -n;
}
float3 v = (p - eye) / max(d, 0.000001);
float3 r = v - n * (2.0 * dot(v, n));
float3 from = p + n * (0.01 * d);
float reach = params.x;
float2 px = floor(uv * texel.zw);
float jitter = fract(fract(52.982918 * fract(0.06711056 * px.x + 0.00583715 * px.y)) + params.w);
float4 v0 = float4(u.view_proj0);
float4 v1 = float4(u.view_proj1);
float4 v2 = float4(u.view_proj2);
float4 v3 = float4(u.view_proj3);

// The ray on the view, out to its reach or the near plane: where it
// starts and how it runs, its depth straight along it.
float4 c0 = v0 * from.x + v1 * from.y + v2 * from.z + v3;
if (c0.w <= 0.0001) {
    return float4(0.0);
}
float3 far_end = from + r * reach;
float4 c1 = v0 * far_end.x + v1 * far_end.y + v2 * far_end.z + v3;
float ray_span = 1.0;
if (c1.w < 0.0001) {
    ray_span = (c0.w - 0.0001) / (c0.w - c1.w);
    c1 = c0 + (c1 - c0) * ray_span;
}
float3 s0 = float3(c0.x / c0.w * 0.5 + 0.5, 0.5 - c0.y / c0.w * 0.5, c0.z / c0.w);
float3 ray_run = float3(c1.x / c1.w * 0.5 + 0.5, 0.5 - c1.y / c1.w * 0.5, c1.z / c1.w) - s0;
float long_run = length(ray_run.xy * texel.zw);
if (long_run < 0.001) {
    return float4(0.0);
}
// As far as it stays on the view.
float t_end = 1.0;
if (ray_run.x > 0.000000001) {
    t_end = min(t_end, (1.0 - s0.x) / ray_run.x);
} else if (ray_run.x < -0.000000001) {
    t_end = min(t_end, -s0.x / ray_run.x);
}
if (ray_run.y > 0.000000001) {
    t_end = min(t_end, (1.0 - s0.y) / ray_run.y);
} else if (ray_run.y < -0.000000001) {
    t_end = min(t_end, -s0.y / ray_run.y);
}
// The march through the nearest depth's levels: past a cell it stays in
// front of, a level coarser; else a level finer, as far as it stays in
// front; at the finest, met where it lies behind by no more than the
// thickness and the texel's length along it.
float t = (1.5 + jitter) / long_run;
int lvl = 0;
int met = 0;
float lo = 0.0;
float hi = 0.0;
for (int i = 0; i < steps; ++i) {
    if (met == 0 && t < t_end) {
        float3 q = s0 + ray_run * t;
        float2 cells = ceil(texel.zw / exp2(float(lvl)));
        float2 cell = floor(q.xy * cells);
        float out_t = t_end;
        if (ray_run.x > 0.000000001) {
            out_t = min(out_t, ((cell.x + 1.0) / cells.x - s0.x) / ray_run.x);
        } else if (ray_run.x < -0.000000001) {
            out_t = min(out_t, (cell.x / cells.x - s0.x) / ray_run.x);
        }
        if (ray_run.y > 0.000000001) {
            out_t = min(out_t, ((cell.y + 1.0) / cells.y - s0.y) / ray_run.y);
        } else if (ray_run.y < -0.000000001) {
            out_t = min(out_t, (cell.y / cells.y - s0.y) / ray_run.y);
        }
        out_t = max(out_t, t) + 0.01 / long_run;
        float2 centre = (cell + float2(0.5)) / cells;
        float4 held = float4(0.0);
        if (lvl == 0) {
            held = depth_tex.sample(point_samp, centre, level(0.0));
        } else if (lvl == 1) {
            held = near1_tex.sample(point_samp, centre, level(0.0));
        } else if (lvl == 2) {
            held = near2_tex.sample(point_samp, centre, level(0.0));
        } else if (lvl == 3) {
            held = near3_tex.sample(point_samp, centre, level(0.0));
        } else {
            held = near4_tex.sample(point_samp, centre, level(0.0));
        }
        float nearest = 1.0 - unpack_depth(held);
        // Nearer is larger.
        float ray_z = min(s0.z + ray_run.z * t, s0.z + ray_run.z * out_t);
        if (nearest <= 0.0 || ray_z > nearest) {
            t = out_t;
            lvl = min(lvl + 1, 4);
        } else if (lvl > 0) {
            if (ray_run.z < 0.0) {
                t = max(t, min((nearest - s0.z) / ray_run.z, out_t));
            }
            lvl = lvl - 1;
        } else {
            float oe = min(out_t, 1.0);
            float3 sq = unproject(i0, i1, i2, i3, float2(centre.x * 2.0 - 1.0, 1.0 - centre.y * 2.0), nearest);
            float w_out = ray_span * reach * oe * c0.w / (oe * c0.w + (1.0 - oe) * c1.w);
            float w_t = ray_span * reach * t * c0.w / (t * c0.w + (1.0 - t) * c1.w);
            float3 rq = from + r * w_out;
            float behind = length(rq - eye) - length(sq - eye);
            if (behind <= params.y + (w_out - w_t)) {
                met = 1;
                lo = t;
                hi = oe;
            } else {
                t = out_t;
            }
        }
    }
}
if (met == 0) {
    return float4(0.0);
}
// The texel it met the surface in, halved.
for (int k = 0; k < 4; ++k) {
    float mid = 0.5 * (lo + hi);
    float3 mq = s0 + ray_run * mid;
    float mz = 1.0 - unpack_depth(depth_tex.sample(point_samp, mq.xy, level(0.0)));
    if (mz > 0.0 && mq.z < mz) {
        hi = mid;
    } else {
        lo = mid;
    }
}
float2 hu = (s0 + ray_run * hi).xy;
float hz = 1.0 - unpack_depth(depth_tex.sample(point_samp, hu, level(0.0)));
if (hz <= 0.0) {
    return float4(0.0);
}
float3 met_at = unproject(i0, i1, i2, i3, float2(hu.x * 2.0 - 1.0, 1.0 - hu.y * 2.0), hz);
float4 pc = float4(ssr.prev_view_proj0) * met_at.x + float4(ssr.prev_view_proj1) * met_at.y
    + float4(ssr.prev_view_proj2) * met_at.z + float4(ssr.prev_view_proj3);
if (pc.w <= 0.000001) {
    return float4(0.0);
}
float2 pu2 = float2(pc.x / pc.w * 0.5 + 0.5, 0.5 - pc.y / pc.w * 0.5);
float4 bound = float4(ssr.bound);
if (!(pu2.x > 0.0 && pu2.x < bound.x && pu2.y > 0.0 && pu2.y < bound.y)) {
    return float4(0.0);
}
float edge = min(min(hu.x, 1.0 - hu.x), min(hu.y, 1.0 - hu.y));
float w_hi = ray_span * reach * hi * c0.w / (hi * c0.w + (1.0 - hi) * c1.w);
float trust = ramp(edge / 0.1) * (1.0 - ramp((w_hi / max(reach, 0.000001) - 0.8) / 0.2));
float4 lc = light_tex.sample(light_samp, pu2, level(0.0));
return float4(lc.xyz, trust);";

const SCENE_GI_FRAGMENT_BODY: &str = "\
float4 i0 = float4(ao.inv_view_proj0);
float4 i1 = float4(ao.inv_view_proj1);
float4 i2 = float4(ao.inv_view_proj2);
float4 i3 = float4(ao.inv_view_proj3);
float4 m0 = float4(ao.prev_view_proj0);
float4 m1 = float4(ao.prev_view_proj1);
float4 m2 = float4(ao.prev_view_proj2);
float4 m3 = float4(ao.prev_view_proj3);
float4 g = float4(ao.gi);
float3 eye = float4(u.camera).xyz;
float2 ndc = in.ndc;
float2 uv = float2(ndc.x * 0.5 + 0.5, 0.5 - ndc.y * 0.5);
float z = 1.0 - unpack_depth(depth_tex.sample(point_samp, uv, level(0.0)));
if (z <= 0.0) {
    return float4(0.0, 0.0, 0.0, 1.0);
}
float3 p = unproject(i0, i1, i2, i3, ndc, z);
float d = length(p - eye);

// The neighbours' points, each axis's slope from the side nearer in depth.
float4 texel = float4(ao.texel);
float2 ul = uv + float2(-texel.x, 0.0);
float2 ur = uv + float2(texel.x, 0.0);
float2 uu = uv + float2(0.0, -texel.y);
float2 ud = uv + float2(0.0, texel.y);
float zl = 1.0 - unpack_depth(depth_tex.sample(point_samp, ul, level(0.0)));
float zr = 1.0 - unpack_depth(depth_tex.sample(point_samp, ur, level(0.0)));
float zu = 1.0 - unpack_depth(depth_tex.sample(point_samp, uu, level(0.0)));
float zd = 1.0 - unpack_depth(depth_tex.sample(point_samp, ud, level(0.0)));
float3 pl = float3(0.0);
float3 pr = float3(0.0);
float3 pu = float3(0.0);
float3 pd = float3(0.0);
float dl = 0.0;
float dr = 0.0;
float du = 0.0;
float dd = 0.0;
if (zl > 0.0) {
    pl = unproject(i0, i1, i2, i3, float2(ul.x * 2.0 - 1.0, 1.0 - ul.y * 2.0), zl);
    dl = length(pl - eye);
}
if (zr > 0.0) {
    pr = unproject(i0, i1, i2, i3, float2(ur.x * 2.0 - 1.0, 1.0 - ur.y * 2.0), zr);
    dr = length(pr - eye);
}
if (zu > 0.0) {
    pu = unproject(i0, i1, i2, i3, float2(uu.x * 2.0 - 1.0, 1.0 - uu.y * 2.0), zu);
    du = length(pu - eye);
}
if (zd > 0.0) {
    pd = unproject(i0, i1, i2, i3, float2(ud.x * 2.0 - 1.0, 1.0 - ud.y * 2.0), zd);
    dd = length(pd - eye);
}
float3 ddx = pr - p;
if (dr <= 0.0 || (dl > 0.0 && abs(dl - d) < abs(dr - d))) {
    ddx = p - pl;
}
float3 ddy = pd - p;
if (dd <= 0.0 || (du > 0.0 && abs(du - d) < abs(dd - d))) {
    ddy = p - pu;
}
float3 to_eye = eye - p;
float3 n = cross(ddx, ddy);
if (length(n) < 0.000000000001) {
    n = to_eye;
}
n = normalize(n);
if (dot(n, to_eye) < 0.0) {
    n = -n;
}
float3 up = float3(0.0, 1.0, 0.0);
if (abs(n.y) > 0.9) {
    up = float3(1.0, 0.0, 0.0);
}
float3 t = normalize(cross(up, n));
float3 b = cross(n, t);

// Twelve taps over the hemisphere, each the light the surface it lands on
// had in the fill before.
float radius = g.x;
float3 sum = float3(0.0);
for (int k = 0; k < 12; ++k) {
    float kf = float(k);
    float fi = (kf + 0.5) / 12.0;
    float ang = kf * 2.3999632;
    float zt = 0.1 + 0.8 * fi;
    float r = sqrt(max(1.0 - zt * zt, 0.0));
    float reach = (0.15 + 0.85 * fi) * radius;
    float3 s = p + (t * (cos(ang) * r) + b * (sin(ang) * r) + n * zt) * reach;
    float4 c = float4(u.view_proj0) * s.x + float4(u.view_proj1) * s.y
        + float4(u.view_proj2) * s.z + float4(u.view_proj3);
    if (c.w > 0.0) {
        float2 su = float2(c.x / c.w * 0.5 + 0.5, 0.5 - c.y / c.w * 0.5);
        if (su.x > 0.0 && su.x < 1.0 && su.y > 0.0 && su.y < 1.0) {
            float sz = 1.0 - unpack_depth(depth_tex.sample(point_samp, su, level(0.0)));
            if (sz > 0.0) {
                float3 q = unproject(i0, i1, i2, i3, float2(su.x * 2.0 - 1.0, 1.0 - su.y * 2.0), sz);
                float3 toward = q - p;
                float l = length(toward);
                if (l >= 0.0001 && l <= radius) {
                    float facing = dot(n, toward / l);
                    if (facing > 0.0) {
                        float4 pc = m0 * q.x + m1 * q.y + m2 * q.z + m3;
                        if (pc.w > 0.0) {
                            float2 pv = float2(pc.x / pc.w * 0.5 + 0.5, 0.5 - pc.y / pc.w * 0.5);
                            if (pv.x > 0.0 && pv.x < g.y && pv.y > 0.0 && pv.y < g.z) {
                                float3 light = light_tex.sample(light_samp, pv, level(0.0)).xyz;
                                float fall = 1.0 - (l / radius) * (l / radius);
                                sum = sum + light * (facing * fall);
                            }
                        }
                    }
                }
            }
        }
    }
}
float3 e = clamp(sum * (2.0 / 12.0), float3(0.0), float3(1.0));
return float4(e.x, e.y, e.z, 1.0);";

const SCENE_BLOOM_DOWN_FRAGMENT_BODY: &str = "\
float2 ndc = in.ndc;
float2 uv = float2(ndc.x * 0.5 + 0.5, 0.5 - ndc.y * 0.5);
float4 tx = float4(post.texel);
float4 pp = float4(post.params);
float4 pb = float4(post.bound);
float2 t = tx.xy;
float2 b = tx.zw;
// The thirteen taps in five overlapping blocks of four: the inner one
// counts half, the corner ones an eighth each; from the picture each also
// by 1 / (1 + luminance), so a lone blazing texel does not flicker.
float4 o = source_tex.sample(linear_samp, min(max(uv + t * float2(0.0, 0.0), float2(0.0)), b), level(0.0));
float4 i0 = source_tex.sample(linear_samp, min(max(uv + t * float2(-1.0, -1.0), float2(0.0)), b), level(0.0));
float4 i1 = source_tex.sample(linear_samp, min(max(uv + t * float2(1.0, -1.0), float2(0.0)), b), level(0.0));
float4 i2 = source_tex.sample(linear_samp, min(max(uv + t * float2(-1.0, 1.0), float2(0.0)), b), level(0.0));
float4 i3 = source_tex.sample(linear_samp, min(max(uv + t * float2(1.0, 1.0), float2(0.0)), b), level(0.0));
float4 tl = source_tex.sample(linear_samp, min(max(uv + t * float2(-2.0, -2.0), float2(0.0)), b), level(0.0));
float4 tc = source_tex.sample(linear_samp, min(max(uv + t * float2(0.0, -2.0), float2(0.0)), b), level(0.0));
float4 tr = source_tex.sample(linear_samp, min(max(uv + t * float2(2.0, -2.0), float2(0.0)), b), level(0.0));
float4 ml = source_tex.sample(linear_samp, min(max(uv + t * float2(-2.0, 0.0), float2(0.0)), b), level(0.0));
float4 mr = source_tex.sample(linear_samp, min(max(uv + t * float2(2.0, 0.0), float2(0.0)), b), level(0.0));
float4 bl = source_tex.sample(linear_samp, min(max(uv + t * float2(-2.0, 2.0), float2(0.0)), b), level(0.0));
float4 bc = source_tex.sample(linear_samp, min(max(uv + t * float2(0.0, 2.0), float2(0.0)), b), level(0.0));
float4 br = source_tex.sample(linear_samp, min(max(uv + t * float2(2.0, 2.0), float2(0.0)), b), level(0.0));
float4 q0 = (i0 + i1 + i2 + i3) * 0.25;
float4 q1 = (tl + tc + ml + o) * 0.25;
float4 q2 = (tc + tr + o + mr) * 0.25;
float4 q3 = (ml + o + bl + bc) * 0.25;
float4 q4 = (o + mr + bc + br) * 0.25;
float w0 = 0.5;
float w1 = 0.125;
float w2 = 0.125;
float w3 = 0.125;
float w4 = 0.125;
if (pp.w > 0.5) {
    w0 = w0 / (1.0 + q0.x * 0.2126 + q0.y * 0.7152 + q0.z * 0.0722);
    w1 = w1 / (1.0 + q1.x * 0.2126 + q1.y * 0.7152 + q1.z * 0.0722);
    w2 = w2 / (1.0 + q2.x * 0.2126 + q2.y * 0.7152 + q2.z * 0.0722);
    w3 = w3 / (1.0 + q3.x * 0.2126 + q3.y * 0.7152 + q3.z * 0.0722);
    w4 = w4 / (1.0 + q4.x * 0.2126 + q4.y * 0.7152 + q4.z * 0.0722);
}
float4 c = (q0 * w0 + q1 * w1 + q2 * w2 + q3 * w3 + q4 * w4) / (w0 + w1 + w2 + w3 + w4);
float keep = 1.0;
if (pp.w > 0.5) {
    float bright = c.x * 0.2126 + c.y * 0.7152 + c.z * 0.0722;
    float soft = clamp(bright - pp.x + pp.y, 0.0, 2.0 * pp.y);
    soft = soft * soft / (4.0 * pp.y + 0.00001);
    keep = min(max(soft, bright - pp.x), 4.0) / max(bright, 0.00001);
}
return float4(c.x * keep, c.y * keep, c.z * keep, 1.0);";

const SCENE_TAA_FRAGMENT_BODY: &str = "\
float4 texel = float4(taa.texel);
float4 params = float4(taa.params);
float2 ndc = in.ndc;
float2 uv = float2(ndc.x * 0.5 + 0.5, 0.5 - ndc.y * 0.5);
float2 t = texel.xy;
float2 b = texel.zw;

// This frame's picture and its 3x3 neighbourhood's bounds.
float4 c = source_tex.sample(linear_samp, min(max(uv, float2(0.0)), b), level(0.0));
// An accumulation: its share of the mean, the history unmoved.
if (params.w > 0.5) {
    if (params.x >= 1.0) {
        return c;
    }
    float4 s = second_tex.sample(linear_samp, min(max(uv, float2(0.0)), b), level(0.0));
    return c * params.x + s * (1.0 - params.x);
}
float4 lo = c;
float4 hi = c;
float4 n = c;
// The nearest depth about it, and where, so an edge moves with what is in
// front.
float z = 1.0 - unpack_depth(depth_tex.sample(point_samp, uv, level(0.0)));
float2 nearest = float2(0.0);
float dz = z;
float2 at = uv;
at = uv + t * float2(-1.0, -1.0);
n = source_tex.sample(linear_samp, min(max(at, float2(0.0)), b), level(0.0));
lo = min(lo, n);
hi = max(hi, n);
dz = 1.0 - unpack_depth(depth_tex.sample(point_samp, at, level(0.0)));
if (dz > z) {
    z = dz;
    nearest = float2(-1.0, -1.0);
}
at = uv + t * float2(0.0, -1.0);
n = source_tex.sample(linear_samp, min(max(at, float2(0.0)), b), level(0.0));
lo = min(lo, n);
hi = max(hi, n);
dz = 1.0 - unpack_depth(depth_tex.sample(point_samp, at, level(0.0)));
if (dz > z) {
    z = dz;
    nearest = float2(0.0, -1.0);
}
at = uv + t * float2(1.0, -1.0);
n = source_tex.sample(linear_samp, min(max(at, float2(0.0)), b), level(0.0));
lo = min(lo, n);
hi = max(hi, n);
dz = 1.0 - unpack_depth(depth_tex.sample(point_samp, at, level(0.0)));
if (dz > z) {
    z = dz;
    nearest = float2(1.0, -1.0);
}
at = uv + t * float2(-1.0, 0.0);
n = source_tex.sample(linear_samp, min(max(at, float2(0.0)), b), level(0.0));
lo = min(lo, n);
hi = max(hi, n);
dz = 1.0 - unpack_depth(depth_tex.sample(point_samp, at, level(0.0)));
if (dz > z) {
    z = dz;
    nearest = float2(-1.0, 0.0);
}
at = uv + t * float2(1.0, 0.0);
n = source_tex.sample(linear_samp, min(max(at, float2(0.0)), b), level(0.0));
lo = min(lo, n);
hi = max(hi, n);
dz = 1.0 - unpack_depth(depth_tex.sample(point_samp, at, level(0.0)));
if (dz > z) {
    z = dz;
    nearest = float2(1.0, 0.0);
}
at = uv + t * float2(-1.0, 1.0);
n = source_tex.sample(linear_samp, min(max(at, float2(0.0)), b), level(0.0));
lo = min(lo, n);
hi = max(hi, n);
dz = 1.0 - unpack_depth(depth_tex.sample(point_samp, at, level(0.0)));
if (dz > z) {
    z = dz;
    nearest = float2(-1.0, 1.0);
}
at = uv + t * float2(0.0, 1.0);
n = source_tex.sample(linear_samp, min(max(at, float2(0.0)), b), level(0.0));
lo = min(lo, n);
hi = max(hi, n);
dz = 1.0 - unpack_depth(depth_tex.sample(point_samp, at, level(0.0)));
if (dz > z) {
    z = dz;
    nearest = float2(0.0, 1.0);
}
at = uv + t * float2(1.0, 1.0);
n = source_tex.sample(linear_samp, min(max(at, float2(0.0)), b), level(0.0));
lo = min(lo, n);
hi = max(hi, n);
dz = 1.0 - unpack_depth(depth_tex.sample(point_samp, at, level(0.0)));
if (dz > z) {
    z = dz;
    nearest = float2(1.0, 1.0);
}

// Where the surface was a frame ago: as far back as the motion target
// says it moved, where it holds that; else where its depth was in the view
// before, the sky, where nothing was drawn, far.
float keep = params.x;
float2 was = uv;
float4 mt = motion_tex.sample(motion_samp, uv + t * nearest, level(0.0));
float2 moved = float2(mt.x, mt.y);
float has = mt.w;
if (params.z < 0.5) {
    float4 mb = floor(mt * 255.0 + 0.5);
    float2 mq = float2(mb.x * 256.0 + mb.y, mb.z * 256.0 + mb.w);
    moved = ((mq - 1.0) / 65534.0 - 0.5) * 2.0;
    has = mq.x > 0.5 ? 1.0 : 0.0;
}
if (has > 0.5) {
    was = uv - moved;
} else {
    z = max(z, 0.000001);
    float3 p = unproject(float4(taa.inv_view_proj0), float4(taa.inv_view_proj1),
        float4(taa.inv_view_proj2), float4(taa.inv_view_proj3), ndc, z);
    float4 q = float4(taa.prev_view_proj0) * p.x + float4(taa.prev_view_proj1) * p.y
        + float4(taa.prev_view_proj2) * p.z + float4(taa.prev_view_proj3);
    if (q.w > 0.000001) {
        float2 qn = q.xy / q.w;
        was = float2(qn.x * 0.5 + 0.5, 0.5 - qn.y * 0.5);
    } else {
        keep = 1.0;
    }
}
if (was.x < 0.0 || was.y < 0.0 || was.x > b.x + t.x || was.y > b.y + t.y) {
    keep = 1.0;
}
// A new history holds nothing to read.
float4 h = c;
if (keep < 1.0) {
    h = clamp(second_tex.sample(linear_samp, min(max(was, float2(0.0)), b), level(0.0)), lo, hi);
}

// Past white each weighed by its brightness, so a lone bright texel does
// not flicker.
float wc = keep;
float wh = 1.0 - keep;
if (params.y > 0.5) {
    wc = wc / (1.0 + (c.x * 0.2126 + c.y * 0.7152 + c.z * 0.0722));
    wh = wh / (1.0 + (h.x * 0.2126 + h.y * 0.7152 + h.z * 0.0722));
}
return (c * wc + h * wh) / max(wc + wh, 0.000001);";

const SCENE_DOF_HELPERS: &str = concat!(
    scene_depth_helpers!(),
    "

// Smoothstep over [0, 1].
static inline float ramp(float t) {
    float c = clamp(t, 0.0, 1.0);
    return c * c * (3.0 - 2.0 * c);
}

// How far from `eye` the surface at clip-space `ndc` and depth `z` is;
// far past any focus where nothing was drawn.
static inline float distance_at(float4 i0, float4 i1, float4 i2, float4 i3, float3 eye, float2 ndc, float z) {
    if (z <= 0.0) {
        return 1000000000.0;
    }
    return length(unproject(i0, i1, i2, i3, ndc, z) - eye);
}

// How blurred a surface at distance `d` is, 0 to 1 of the most.
static inline float blur_at(float4 params, float d) {
    float range = max(params.y, 0.001);
    return clamp((abs(d - params.x) - range) / range, 0.0, 1.0);
}"
);

const SCENE_DOF_DOWN_FRAGMENT_BODY: &str = "\
float4 texel = float4(dof.texel);
float4 params = float4(dof.params);
float4 bd = float4(dof.bound);
float4 i0 = float4(dof.inv_view_proj0);
float4 i1 = float4(dof.inv_view_proj1);
float4 i2 = float4(dof.inv_view_proj2);
float4 i3 = float4(dof.inv_view_proj3);
float3 eye = float4(u.camera).xyz;
float2 ndc = in.ndc;
float2 uv = float2(ndc.x * 0.5 + 0.5, 0.5 - ndc.y * 0.5);
float2 t = texel.xy;
float4 c = source_tex.sample(linear_samp, min(max(uv, float2(0.0)), texel.zw), level(0.0));

// The nearest of the four depths under the texel.
float d = 1000000000.0;
float2 at = uv + t * float2(-0.5, -0.5);
float z = 1.0 - unpack_depth(depth_tex.sample(point_samp, at, level(0.0)));
d = min(d, distance_at(i0, i1, i2, i3, eye, float2(at.x * 2.0 - 1.0, 1.0 - at.y * 2.0), z));
at = uv + t * float2(0.5, -0.5);
z = 1.0 - unpack_depth(depth_tex.sample(point_samp, at, level(0.0)));
d = min(d, distance_at(i0, i1, i2, i3, eye, float2(at.x * 2.0 - 1.0, 1.0 - at.y * 2.0), z));
at = uv + t * float2(-0.5, 0.5);
z = 1.0 - unpack_depth(depth_tex.sample(point_samp, at, level(0.0)));
d = min(d, distance_at(i0, i1, i2, i3, eye, float2(at.x * 2.0 - 1.0, 1.0 - at.y * 2.0), z));
at = uv + t * float2(0.5, 0.5);
z = 1.0 - unpack_depth(depth_tex.sample(point_samp, at, level(0.0)));
d = min(d, distance_at(i0, i1, i2, i3, eye, float2(at.x * 2.0 - 1.0, 1.0 - at.y * 2.0), z));

// Its signed blur in the downsample's texels, negative in front.
float blur = params.z * blur_at(params, d);
float signed_blur = blur;
if (d < params.x) {
    signed_blur = -blur;
}
float a = signed_blur;
if (params.w < 0.5) {
    a = signed_blur / max(params.z, 0.000001) * 0.5 + 0.5;
}
return float4(c.x, c.y, c.z, a);";

const SCENE_DOF_GATHER_FRAGMENT_BODY: &str = "\
float4 texel = float4(dof.texel);
float4 params = float4(dof.params);
float2 ndc = in.ndc;
float2 uv = float2(ndc.x * 0.5 + 0.5, 0.5 - ndc.y * 0.5);
float2 t = texel.xy;
float2 b = texel.zw;
float most = params.z;
float4 c0 = source_tex.sample(linear_samp, min(max(uv, float2(0.0)), b), level(0.0));
float z0 = c0.w;
if (params.w < 0.5) {
    z0 = (c0.w - 0.5) * 2.0 * most;
}
float s0 = abs(z0);
float3 acc = c0.xyz;
float n = 1.0;
float front = 0.0;

// A golden-angle spiral over the disc, each tap at a texel's centre and
// kept as far as its own blur reaches the texel; one behind it reaching at
// most twice its blur.
for (int k = 0; k < 32; ++k) {
    float kf = float(k);
    float r = most * sqrt((kf + 0.5) / 32.0);
    float a = kf * 2.3999632;
    float2 at = uv + float2(cos(a) * r * t.x, sin(a) * r * t.y);
    at = min(max((floor(at / t) + 0.5) * t, float2(0.0)), b);
    float4 c = source_tex.sample(linear_samp, at, level(0.0));
    float z = c.w;
    if (params.w < 0.5) {
        z = (c.w - 0.5) * 2.0 * most;
    }
    float s = abs(z);
    if (z > z0) {
        s = min(s, s0 * 2.0);
    }
    float m = ramp(s - r + 0.5);
    if (z < z0 - 0.5) {
        front = front + m;
    }
    acc = acc + acc / n * (1.0 - m) + c.xyz * m;
    n = n + 1.0;
}
return float4(acc / n, min(front * 2.0 / 32.0, 1.0));";

const SCENE_DOF_FRAGMENT_BODY: &str = "\
float4 texel = float4(dof.texel);
float4 params = float4(dof.params);
float4 bd = float4(dof.bound);
float4 i0 = float4(dof.inv_view_proj0);
float4 i1 = float4(dof.inv_view_proj1);
float4 i2 = float4(dof.inv_view_proj2);
float4 i3 = float4(dof.inv_view_proj3);
float3 eye = float4(u.camera).xyz;
float2 ndc = in.ndc;
float2 uv = float2(ndc.x * 0.5 + 0.5, 0.5 - ndc.y * 0.5);
float4 c = source_tex.sample(linear_samp, min(max(uv, float2(0.0)), texel.zw), level(0.0));
float z = 1.0 - unpack_depth(depth_tex.sample(point_samp, uv, level(0.0)));
float d = distance_at(i0, i1, i2, i3, eye, ndc, z);
float blur = params.z * blur_at(params, d);
float half_most = params.z * 0.5;
float own = blur * 0.5;
if (d < params.x) {
    own = -blur * 0.5;
}

// Where the downsample's blur about the pixel is its own, the blur as it
// lies; else its four texels about the pixel, each weighed by how near the
// downsample's blur there is the pixel's.
float2 ht = bd.zw;
float4 blurred = second_tex.sample(linear_samp, min(max(uv, float2(0.0)), bd.xy), level(0.0));
float ga = near_tex.sample(near_samp, min(max(uv, float2(0.0)), bd.xy), level(0.0)).w;
float guide = ga;
if (params.w < 0.5) {
    guide = (ga - 0.5) * 2.0 * half_most;
}
if (abs(guide - own) >= 0.02) {
    float2 p = uv / ht - 0.5;
    float2 base = floor(p);
    float2 f = p - base;
    float4 sum = float4(0.0);
    float weight = 0.0;
    for (int j = 0; j < 2; ++j) {
        for (int i = 0; i < 2; ++i) {
            float2 o = float2(float(i), float(j));
            float2 at = min(max((base + o + 0.5) * ht, float2(0.0)), bd.xy);
            float na = near_tex.sample(near_samp, at, level(0.0)).w;
            float near = na;
            if (params.w < 0.5) {
                near = (na - 0.5) * 2.0 * half_most;
            }
            float wx = 1.0 - f.x;
            if (i == 1) {
                wx = f.x;
            }
            float wy = 1.0 - f.y;
            if (j == 1) {
                wy = f.y;
            }
            float gap = near - own;
            float w = wx * wy * (exp(-4.0 * gap * gap) + 0.0001);
            sum = sum + second_tex.sample(linear_samp, at, level(0.0)) * w;
            weight = weight + w;
        }
    }
    blurred = sum / max(weight, 0.000001);
}

// The blur where the surface is out of focus, or a blurred one in front
// covers it.
float w = max(ramp(blur - 0.5), blurred.w);
return float4(c.xyz + (blurred.xyz - c.xyz) * w, c.w);";

const SCENE_OUTLINE_FRAGMENT_BODY: &str = "\
float4 texel = float4(outline.texel);
float4 params = float4(outline.params);
float4 color = float4(outline.color);
float2 ndc = in.ndc;
float2 uv = float2(ndc.x * 0.5 + 0.5, 0.5 - ndc.y * 0.5);
float2 b = texel.zw;
float4 c = source_tex.sample(linear_samp, min(max(uv, float2(0.0)), b), level(0.0));

// The highlight's line, outside what the mask holds and within its reach:
// full where the nearest it reaches is in front of the view's depth there,
// the hidden share where behind.
float4 hl = float4(outline.highlight);
float4 hr = float4(outline.highlight_rect);
bool boxed = uv.x >= hr.x && uv.y >= hr.y && uv.x <= hr.z && uv.y <= hr.w;
if (hl.x > 0.0 && boxed && 1.0 - unpack_depth(mask_tex.sample(mask_samp, uv, level(0.0))) <= 0.0) {
    float near = 0.0;
    float2 nat = uv;
    for (int k = 0; k < 8; ++k) {
        float ang = float(k) * 0.78539816;
        float2 dir = float2(cos(ang), sin(ang)) * texel.xy;
        float2 p1 = min(max(uv + dir * hl.x, float2(0.0)), b);
        float m1 = 1.0 - unpack_depth(mask_tex.sample(mask_samp, p1, level(0.0)));
        if (m1 > near) {
            near = m1;
            nat = p1;
        }
        float2 p2 = min(max(uv + dir * (hl.x * 0.5), float2(0.0)), b);
        float m2 = 1.0 - unpack_depth(mask_tex.sample(mask_samp, p2, level(0.0)));
        if (m2 > near) {
            near = m2;
            nat = p2;
        }
    }
    if (near > 0.0) {
        float vz = 1.0 - unpack_depth(depth_tex.sample(point_samp, nat, level(0.0)));
        float shown = near >= vz * 0.999 ? 1.0 : hl.y;
        float4 hc = float4(outline.highlight_color);
        float ha = hc.w * shown;
        c = float4(c.xyz * (1.0 - ha) + hc.xyz * shown, c.w * (1.0 - ha) + ha);
    }
}
float z = 1.0 - unpack_depth(depth_tex.sample(point_samp, uv, level(0.0)));
if (z <= 0.0 || params.x <= 0.0) {
    return c;
}
float2 step = texel.xy * params.x;
float l = 1.0 - unpack_depth(depth_tex.sample(point_samp, min(max(uv - float2(step.x, 0.0), float2(0.0)), b), level(0.0)));
float r = 1.0 - unpack_depth(depth_tex.sample(point_samp, min(max(uv + float2(step.x, 0.0), float2(0.0)), b), level(0.0)));
float up = 1.0 - unpack_depth(depth_tex.sample(point_samp, min(max(uv - float2(0.0, step.y), float2(0.0)), b), level(0.0)));
float dn = 1.0 - unpack_depth(depth_tex.sample(point_samp, min(max(uv + float2(0.0, step.y), float2(0.0)), b), level(0.0)));

// A silhouette where a neighbour steps back; a crease where the depth
// bends, no nearer surface beside it.
float back = (z - min(min(l, r), min(up, dn))) / z;
float threshold = max(params.y, 0.000001);
float edge = ramp((back - threshold) / threshold);
float ahead = (max(max(l, r), max(up, dn)) - z) / z;
if (params.z > 0.0 && ahead <= threshold) {
    float bend = max(abs(l + r - 2.0 * z), abs(up + dn - 2.0 * z)) / z;
    edge = max(edge, ramp((bend - params.z) / params.z));
}
float a = color.w * edge;
return float4(c.xyz * (1.0 - a) + color.xyz * edge, c.w * (1.0 - a) + a);";

const SCENE_MOTION_BLUR_HELPERS: &str = concat!(
    scene_depth_helpers!(),
    "

// The half streak, in the picture's texels, of the surface at `uv` of clip
// depth `z` whose motion texel is `mt`: half how far it moved since the
// fill before, times the shutter, by the motion target where that holds
// it, else by the depth reprojected through the view before; at most the
// longest.
static inline float2 streak(float4 mt, float2 uv, float z, float4 i0, float4 i1, float4 i2, float4 i3, float4 p0, float4 p1, float4 p2, float4 p3, float4 texel, float4 params) {
    float2 d = float2(mt.x, mt.y);
    float has = mt.w;
    if (params.z < 0.5) {
        float4 mb = floor(mt * 255.0 + 0.5);
        float2 mq = float2(mb.x * 256.0 + mb.y, mb.z * 256.0 + mb.w);
        d = ((mq - 1.0) / 65534.0 - 0.5) * 2.0;
        has = mq.x > 0.5 ? 1.0 : 0.0;
    }
    if (has < 0.5) {
        float2 ndc = float2(uv.x * 2.0 - 1.0, 1.0 - uv.y * 2.0);
        float3 p = unproject(i0, i1, i2, i3, ndc, max(z, 0.000001));
        float4 q = p0 * p.x + p1 * p.y + p2 * p.z + p3;
        if (q.w <= 0.000001) {
            return float2(0.0);
        }
        float2 qn = q.xy / q.w;
        d = uv - float2(qn.x * 0.5 + 0.5, 0.5 - qn.y * 0.5);
    }
    float2 v = d * (params.x * 0.5) / texel.xy;
    float l = sqrt(v.x * v.x + v.y * v.y);
    if (l > params.y) {
        v = v * (params.y / l);
    }
    return v;
}

// The displacement a motion texel holds, none as zero.
static inline float2 moved_of(float4 mt, float half_floats) {
    if (half_floats > 0.5) {
        if (mt.w > 0.5) {
            return float2(mt.x, mt.y);
        }
        return float2(0.0);
    }
    float4 mb = floor(mt * 255.0 + 0.5);
    float2 mq = float2(mb.x * 256.0 + mb.y, mb.z * 256.0 + mb.w);
    if (mq.x < 0.5) {
        return float2(0.0);
    }
    return ((mq - 1.0) / 65534.0 - 0.5) * 2.0;
}

// Displacement `d` as a motion texel.
static inline float4 motion_texel(float2 d, float half_floats) {
    if (half_floats > 0.5) {
        return float4(d, 0.0, 1.0);
    }
    float2 e = clamp(d * 0.5 + 0.5, 0.0, 1.0);
    float2 q = floor(e * 65534.0 + 0.5) + 1.0;
    float2 hi = floor(q * (1.0 / 256.0));
    float2 lo = q - hi * 256.0;
    return float4(hi.x, lo.x, hi.y, lo.y) / 255.0;
}

// A value in [0, 1) scattered over the pixels at `p`.
static inline float grain(float2 p) {
    float3 q = float3(fract(p.x * 0.1031), fract(p.y * 0.1031), fract(p.x * 0.1031));
    float d = q.x * (q.y + 33.33) + q.y * (q.z + 33.33) + q.z * (q.x + 33.33);
    q = q + float3(d);
    return fract((q.x + q.y) * q.z);
}

// Half streak `v` and clip depth `z` as a streak texel: as they are in half
// floats, else `v` over the longest `reach` in eight bits each way and
// `sqrt(z)` in sixteen.
static inline float4 streak_texel(float2 v, float z, float half_floats, float reach) {
    if (half_floats > 0.5) {
        return float4(v, z, 1.0);
    }
    float2 code = floor(clamp(v / reach, -1.0, 1.0) * 127.0 + 127.0 + 0.5) / 255.0;
    float q = floor(sqrt(clamp(z, 0.0, 1.0)) * 65535.0 + 0.5);
    float hi = floor(q / 256.0);
    return float4(code, hi / 255.0, (q - hi * 256.0) / 255.0);
}

// The half streak and clip depth a streak texel holds.
static inline float3 read_streak(float4 t, float half_floats, float reach) {
    if (half_floats > 0.5) {
        return t.xyz;
    }
    float4 b = floor(t * 255.0 + 0.5);
    float s = (b.z * 256.0 + b.w) / 65535.0;
    return float3((b.xy / 127.0 - 1.0) * reach, s * s);
}"
);

const SCENE_MOTION_STREAK_FRAGMENT_BODY: &str = "\
float4 texel = float4(blur.texel);
float4 params = float4(blur.params);
float4 i0 = float4(blur.inv_view_proj0);
float4 i1 = float4(blur.inv_view_proj1);
float4 i2 = float4(blur.inv_view_proj2);
float4 i3 = float4(blur.inv_view_proj3);
float4 p0 = float4(blur.prev_view_proj0);
float4 p1 = float4(blur.prev_view_proj1);
float4 p2 = float4(blur.prev_view_proj2);
float4 p3 = float4(blur.prev_view_proj3);
float2 ndc = in.ndc;
float2 uv = float2(ndc.x * 0.5 + 0.5, 0.5 - ndc.y * 0.5);
float4 mt = motion_tex.sample(motion_samp, uv, level(0.0));
float z = 1.0 - unpack_depth(depth_tex.sample(point_samp, uv, level(0.0)));
float2 v = streak(mt, uv, z, i0, i1, i2, i3, p0, p1, p2, p3, texel, params);
return streak_texel(v, z, params.z, params.y);";

const SCENE_MOTION_TILE_FRAGMENT_BODY: &str = "\
float4 texel = float4(blur.texel);
float4 params = float4(blur.params);
float4 tile = float4(blur.tile);
float2 ndc = in.ndc;
float2 tuv = float2(ndc.x * 0.5 + 0.5, 0.5 - ndc.y * 0.5);
float n = params.w;
float2 origin = floor(tuv / tile.xy) * n;
float step = n / 8.0;
float2 best = float2(0.0);
float longest = 0.0;
// The longest half streak of 8x8 pixel centres spread over the tile.
for (int j = 0; j < 8; ++j) {
    for (int i = 0; i < 8; ++i) {
        float2 px = origin + floor((float2(float(i), float(j)) + 0.5) * step) + 0.5;
        float2 uv = min(px * texel.xy, texel.zw);
        float2 v = read_streak(depth_tex.sample(point_samp, uv, level(0.0)), params.z, params.y).xy;
        float l = v.x * v.x + v.y * v.y;
        if (l > longest) {
            longest = l;
            best = v;
        }
    }
}
return motion_texel(best * texel.xy, params.z);";

const SCENE_MOTION_NEAR_FRAGMENT_BODY: &str = "\
float4 texel = float4(blur.texel);
float4 params = float4(blur.params);
float4 tile = float4(blur.tile);
float2 ndc = in.ndc;
float2 uv = float2(ndc.x * 0.5 + 0.5, 0.5 - ndc.y * 0.5);
float2 best = float2(0.0);
float longest = -1.0;
// The longest of the tile's half streak and the eight about it.
for (int y = -1; y < 2; ++y) {
    for (int x = -1; x < 2; ++x) {
        float2 at = min(max(uv + float2(float(x), float(y)) * tile.xy, float2(0.0)), tile.zw);
        float2 v = moved_of(source_tex.sample(linear_samp, at, level(0.0)), params.z);
        float2 vp = v / texel.xy;
        float l = vp.x * vp.x + vp.y * vp.y;
        if (l > longest) {
            longest = l;
            best = v;
        }
    }
}
return motion_texel(best, params.z);";

const SCENE_MOTION_BLUR_FRAGMENT_BODY: &str = "\
float4 texel = float4(blur.texel);
float4 params = float4(blur.params);
float4 tile = float4(blur.tile);
float2 ndc = in.ndc;
float2 uv = float2(ndc.x * 0.5 + 0.5, 0.5 - ndc.y * 0.5);
float2 t = texel.xy;
float2 b = texel.zw;
float4 c = source_tex.sample(linear_samp, min(max(uv, float2(0.0)), b), level(0.0));
float n = params.w;
float2 tu = min((floor(uv / t / n) + 0.5) * tile.xy, tile.zw);
float2 vn = moved_of(second_tex.sample(linear_samp, tu, level(0.0)), params.z);
float2 vnp = vn / t;
float ln = sqrt(vnp.x * vnp.x + vnp.y * vnp.y);
if (ln < 0.5) {
    return c;
}
float3 sc = read_streak(depth_tex.sample(point_samp, uv, level(0.0)), params.z, params.y);
float2 vc = sc.xy;
float zc = sc.z;
float lc = sqrt(vc.x * vc.x + vc.y * vc.y);
float jitter = grain(floor(uv / t)) - 0.5;
float4 acc = float4(0.0);
float total = 0.0;

// Pairs of taps either side along the neighbourhood's streak, a texel and
// a half apart, at most eight: one in front counts as far as its own streak
// reaches the pixel, one behind as far as the pixel's reaches it; of a
// pair, a still one behind a moving one counts as that one does.
float pairs = clamp(ceil(ln / 1.5), 1.0, 8.0);
int count = int(pairs);
for (int k = 0; k < count; ++k) {
    float s = (float(k) + 0.5 + jitter * 0.5) / pairs;
    float d = s * ln;
    float2 a1 = min(max(uv + vn * s, float2(0.0)), b);
    float3 s1 = read_streak(depth_tex.sample(point_samp, a1, level(0.0)), params.z, params.y);
    float2 v1 = s1.xy;
    float z1 = s1.z;
    float l1 = sqrt(v1.x * v1.x + v1.y * v1.y);
    float k1 = (z1 - zc) / max(max(z1, zc), 0.000001) / 0.05;
    float w1 = clamp(0.5 + k1, 0.0, 1.0) * clamp(1.0 + l1 - d, 0.0, 1.0)
        + clamp(0.5 - k1, 0.0, 1.0) * clamp(1.0 + lc - d, 0.0, 1.0);
    float2 a2 = min(max(uv - vn * s, float2(0.0)), b);
    float3 s2 = read_streak(depth_tex.sample(point_samp, a2, level(0.0)), params.z, params.y);
    float2 v2 = s2.xy;
    float z2 = s2.z;
    float l2 = sqrt(v2.x * v2.x + v2.y * v2.y);
    float k2 = (z2 - zc) / max(max(z2, zc), 0.000001) / 0.05;
    float w2 = clamp(0.5 + k2, 0.0, 1.0) * clamp(1.0 + l2 - d, 0.0, 1.0)
        + clamp(0.5 - k2, 0.0, 1.0) * clamp(1.0 + lc - d, 0.0, 1.0);
    bool behind = z1 < z2;
    bool faster = l2 > l1;
    if (behind && faster) {
        w1 = w2;
    } else if (!behind && !faster) {
        w2 = w1;
    }
    acc = acc + source_tex.sample(linear_samp, a1, level(0.0)) * w1
        + source_tex.sample(linear_samp, a2, level(0.0)) * w2;
    total = total + w1 + w2;
}
return acc / (pairs * 2.0) + c * (1.0 - total / (pairs * 2.0));";

const SCENE_BLOOM_UP_FRAGMENT_BODY: &str = "\
float2 ndc = in.ndc;
float2 uv = float2(ndc.x * 0.5 + 0.5, 0.5 - ndc.y * 0.5);
float4 tx = float4(post.texel);
float4 pp = float4(post.params);
float4 pb = float4(post.bound);
float2 t = tx.xy;
float2 b = tx.zw;
float4 c = source_tex.sample(linear_samp, min(max(uv, float2(0.0)), b), level(0.0)) * 0.25;
c = c + source_tex.sample(linear_samp, min(max(uv + t * float2(0.0, -1.0), float2(0.0)), b), level(0.0)) * 0.125;
c = c + source_tex.sample(linear_samp, min(max(uv + t * float2(-1.0, 0.0), float2(0.0)), b), level(0.0)) * 0.125;
c = c + source_tex.sample(linear_samp, min(max(uv + t * float2(1.0, 0.0), float2(0.0)), b), level(0.0)) * 0.125;
c = c + source_tex.sample(linear_samp, min(max(uv + t * float2(0.0, 1.0), float2(0.0)), b), level(0.0)) * 0.125;
c = c + source_tex.sample(linear_samp, min(max(uv + t * float2(-1.0, -1.0), float2(0.0)), b), level(0.0)) * 0.0625;
c = c + source_tex.sample(linear_samp, min(max(uv + t * float2(1.0, -1.0), float2(0.0)), b), level(0.0)) * 0.0625;
c = c + source_tex.sample(linear_samp, min(max(uv + t * float2(-1.0, 1.0), float2(0.0)), b), level(0.0)) * 0.0625;
c = c + source_tex.sample(linear_samp, min(max(uv + t * float2(1.0, 1.0), float2(0.0)), b), level(0.0)) * 0.0625;
float4 d = second_tex.sample(linear_samp, min(max(uv, float2(0.0)), pb.xy), level(0.0));
// Mixed into this level's downsample by the scatter.
return float4(d.xyz + (c.xyz - d.xyz) * pp.x, 1.0);";

const SCENE_METER_FRAGMENT_BODY: &str = "\
float4 tx = float4(post.texel);
float4 pp = float4(post.params);
float2 b = tx.zw;
float sum = 0.0;
float weight = 0.0;
for (int j = 0; j < 8; ++j) {
    for (int i = 0; i < 8; ++i) {
        float2 f = float2((float(i) + 0.5) / 8.0, (float(j) + 0.5) / 8.0);
        float4 c = source_tex.sample(linear_samp, min(max(f * b, float2(0.0)), b), level(0.0));
        float l = max(c.x * 0.2126 + c.y * 0.7152 + c.z * 0.0722, 0.0001);
        float2 d = f - float2(0.5);
        float w = 1.0 - min(2.0 * dot(d, d), 0.75);
        sum = sum + log2(l) * w;
        weight = weight + w;
    }
}
float ev = clamp(sum / weight, pp.z, pp.w);
float before = second_tex.sample(linear_samp, float2(0.5), level(0.0)).x;
return float4(before + (ev - before) * pp.x, 0.0, 0.0, 1.0);";

const SCENE_POST_FRAGMENT_BODY: &str = "\
float2 ndc = in.ndc;
float2 screen = float2(ndc.x * 0.5 + 0.5, 0.5 - ndc.y * 0.5);
float4 tx = float4(post.texel);
float4 pp = float4(post.params);
float4 pb = float4(post.bound);
float4 pl = float4(post.lens);
float2 t = tx.xy;
float2 b = tx.zw;
float2 centre = b * 0.5;
// Where on the picture the pixel looks, zoomed and moved.
float2 uv = centre + (screen - centre) / pl.x + pl.yz * b;
float4 m = source_tex.sample(linear_samp, min(max(uv, float2(0.0)), b), level(0.0));
float4 c = m;
if (pp.w > 0.5) {
    float lm = luma(m, pb.z);
    float lnw = luma(source_tex.sample(linear_samp, min(max(uv + t * float2(-1.0, -1.0), float2(0.0)), b), level(0.0)), pb.z);
    float lne = luma(source_tex.sample(linear_samp, min(max(uv + t * float2(1.0, -1.0), float2(0.0)), b), level(0.0)), pb.z);
    float lsw = luma(source_tex.sample(linear_samp, min(max(uv + t * float2(-1.0, 1.0), float2(0.0)), b), level(0.0)), pb.z);
    float lse = luma(source_tex.sample(linear_samp, min(max(uv + t * float2(1.0, 1.0), float2(0.0)), b), level(0.0)), pb.z);
    float lo = min(lm, min(min(lnw, lne), min(lsw, lse)));
    float hi = max(lm, max(max(lnw, lne), max(lsw, lse)));
    if (hi - lo >= max(hi * 0.125, 0.0312)) {
        float dx = 0.0 - ((lnw + lne) - (lsw + lse));
        float dy = (lnw + lsw) - (lne + lse);
        float reduce = max((lnw + lne + lsw + lse) * 0.03125, 0.0078125);
        float rcp = 1.0 / (min(abs(dx), abs(dy)) + reduce);
        float2 dir = float2(clamp(dx * rcp, -8.0, 8.0) * t.x, clamp(dy * rcp, -8.0, 8.0) * t.y);
        float4 a = source_tex.sample(linear_samp, min(max(uv + dir * -0.16666667, float2(0.0)), b), level(0.0)) * 0.5;
        a = a + source_tex.sample(linear_samp, min(max(uv + dir * 0.16666667, float2(0.0)), b), level(0.0)) * 0.5;
        float4 o = source_tex.sample(linear_samp, min(max(uv + dir * -0.5, float2(0.0)), b), level(0.0)) * 0.25;
        o = o + source_tex.sample(linear_samp, min(max(uv + dir * 0.5, float2(0.0)), b), level(0.0)) * 0.25;
        float4 wide = o + a * 0.5;
        float lw = luma(wide, pb.z);
        if (lw < lo || lw > hi) {
            c = a;
        } else {
            c = wide;
        }
    }
}
float4 pg = float4(post.grade);
float4 pw = float4(post.balance);
float4 ps = float4(post.screen);
float4 pf = float4(post.fade);
if (ps.z > 0.0) {
    float2 k = (uv - centre) * ps.z;
    float4 red = source_tex.sample(linear_samp, min(max(uv + k, float2(0.0)), b), level(0.0));
    float4 blue = source_tex.sample(linear_samp, min(max(uv - k, float2(0.0)), b), level(0.0));
    c = float4(red.x, c.y, blue.z, c.w);
}
float3 rgb = c.xyz;
if (pp.z > 0.0) {
    float4 bloom = second_tex.sample(linear_samp, min(max(uv, float2(0.0)), pb.xy), level(0.0));
    rgb = rgb + bloom.xyz * pp.z * float4(post.glow).xyz;
}
rgb = rgb * pw.xyz;
if (pb.z > 0.5) {
    float gain = pg.x;
    if (pb.w > 0.5) {
        gain = gain / exp2(exposure_tex.sample(linear_samp, float2(0.5), level(0.0)).x);
    }
    rgb = tone_curve(rgb * gain, pg.w);
}
rgb = clamp(rgb, float3(0.0), float3(1.0));
if (pg.y != 1.0) {
    rgb = float3(0.18) * pow(rgb / 0.18, float3(pg.y));
}
if (pg.z != 1.0) {
    float l = dot(rgb, float3(0.2126, 0.7152, 0.0722));
    rgb = float3(l) + (rgb - float3(l)) * pg.z;
}
// The look: the display color through the table's two slices either side
// of its blue, mixed in.
float lut_amount = float4(post.glow).w;
if (lut_amount > 0.0) {
    float n = pl.w;
    float3 e = float3(srgb_encode(rgb.x), srgb_encode(rgb.y), srgb_encode(rgb.z));
    float3 x = clamp(e, float3(0.0), float3(1.0)) * (n - 1.0);
    float b0 = min(floor(x.z), n - 2.0);
    float2 at = float2((x.x + 0.5 + b0 * n) / (n * n), (x.y + 0.5) / n);
    float4 c0 = lut_tex.sample(lut_samp, at, level(0.0));
    float4 c1 = lut_tex.sample(lut_samp, at + float2(1.0 / n, 0.0), level(0.0));
    float3 g = c0.xyz + (c1.xyz - c0.xyz) * (x.z - b0);
    float3 to = float3(srgb_decode(g.x), srgb_decode(g.y), srgb_decode(g.z));
    rgb = rgb + (to - rgb) * lut_amount;
}
if (ps.x > 0.0) {
    float d = length((screen - centre) / centre) * 0.70710678;
    rgb = rgb * (1.0 - ps.x * smoothstep(1.0 - ps.y, 1.0, d));
}
// Grain as film's: added to the display color, strongest in the midtones
// and fading towards black and white, so it does not swamp the shadows.
if (pw.w > 0.0) {
    float n = grain(float2(floor(screen.x / t.x) + ps.w, floor(screen.y / t.y)));
    float3 e = float3(srgb_encode(rgb.x), srgb_encode(rgb.y), srgb_encode(rgb.z));
    float l = clamp(dot(e, float3(0.2126, 0.7152, 0.0722)), 0.0, 1.0);
    e = clamp(e + float3((n - 0.5) * pw.w * 4.0 * l * (1.0 - l)), float3(0.0), float3(1.0));
    rgb = float3(srgb_decode(e.x), srgb_decode(e.y), srgb_decode(e.z));
}
if (pf.w > 0.0) {
    rgb = rgb + (pf.xyz - rgb) * pf.w;
}
rgb = clamp(rgb, float3(0.0), float3(1.0));
float alpha = min(max(c.w, max(rgb.x, max(rgb.y, rgb.z))), 1.0);
// Black bars across the top and the bottom.
float bar = float4(post.bars).x;
if (bar > 0.0 && (screen.y < b.y * bar || screen.y > b.y * (1.0 - bar))) {
    rgb = float3(0.0);
    alpha = 1.0;
}
return float4(rgb, alpha);";

/// The tone curve, shared by the mesh, sky and last post programs.
macro_rules! scene_tonemap {
    () => {
        "\
// Linear light into [0, 1], hues kept: the Khronos PBR Neutral curve.
static inline float3 tonemap(float3 c) {
    float x = min(c.x, min(c.y, c.z));
    float offset = x < 0.08 ? x - 6.25 * x * x : 0.04;
    float3 d = c - offset;
    float peak = max(d.x, max(d.y, d.z));
    if (peak < 0.76) {
        return d;
    }
    float e = 0.24;
    float new_peak = 1.0 - e * e / (peak + e - 0.76);
    d = d * (new_peak / peak);
    float g = 1.0 - 1.0 / (0.15 * (peak - new_peak) + 1.0);
    return d + (float3(new_peak) - d) * g;
}
"
    };
}

const SCENE_POST_HELPERS: &str = concat!(
    scene_tonemap!(),
    "
// Linear light in [0, 1] as sRGB encodes it.
static inline float srgb_encode(float v) {
    if (v <= 0.0031308) {
        return v * 12.92;
    }
    return 1.055 * pow(v, 1.0 / 2.4) - 0.055;
}

// An sRGB encoded value as linear light.
static inline float srgb_decode(float v) {
    if (v <= 0.04045) {
        return v / 12.92;
    }
    return pow((v + 0.055) / 1.055, 2.4);
}

// The Uncharted 2 filmic shoulder and toe.
static inline float hable(float x) {
    return (x * (0.15 * x + 0.05) + 0.004) / (x * (0.15 * x + 0.5) + 0.06) - 0.06666667;
}

// AgX: into its working space, a log encoding fitted by a polynomial to its
// base contrast, and back out to linear light.
static inline float agx_contrast(float v) {
    float x = (clamp(log2(max(v, 0.0000000001)), -12.47393, 4.026069) + 12.47393) / 16.499999;
    float x2 = x * x;
    float x4 = x2 * x2;
    return 15.5 * x4 * x2 - 40.14 * x4 * x + 31.96 * x4 - 6.868 * x2 * x + 0.4298 * x2 + 0.1191 * x - 0.00232;
}

static inline float3 agx(float3 c0) {
    float3 c = max(c0, float3(0.0000000001));
    float3 v = float3(
        dot(c, float3(0.84247906, 0.0784336, 0.079223745)),
        dot(c, float3(0.042328242, 0.87846864, 0.07916613)),
        dot(c, float3(0.042375655, 0.0784336, 0.87914297)));
    float3 e = float3(agx_contrast(v.x), agx_contrast(v.y), agx_contrast(v.z));
    float3 o = float3(
        dot(e, float3(1.196879, -0.09802088, -0.09902974)),
        dot(e, float3(-0.05289685, 1.1519031, -0.09896118)),
        dot(e, float3(-0.052971635, -0.09804345, 1.1510737)));
    return clamp(pow(max(o, float3(0.0)), float3(2.2)), float3(0.0), float3(1.0));
}

// Linear light into [0, 1] by the curve of code `k`.
static inline float3 tone_curve(float3 c, float k) {
    if (k < 0.5) {
        return tonemap(c);
    }
    float3 x = max(c, float3(0.0));
    if (k < 1.5) {
        return x / (float3(1.0) + x);
    }
    if (k < 2.5) {
        float3 a = x * 0.6;
        return clamp(a * (a * 2.51 + float3(0.03)) / (a * (a * 2.43 + float3(0.59)) + float3(0.14)), float3(0.0), float3(1.0));
    }
    if (k < 3.5) {
        return agx(x);
    }
    if (k < 4.5) {
        float w = hable(11.2);
        return clamp(float3(hable(x.x * 2.0), hable(x.y * 2.0), hable(x.z * 2.0)) / w, float3(0.0), float3(1.0));
    }
    return clamp(x, float3(0.0), float3(1.0));
}

// A value in [0, 1) scattered over the pixels at `p`.
static inline float grain(float2 p) {
    float3 q = float3(fract(p.x * 0.1031), fract(p.y * 0.1031), fract(p.x * 0.1031));
    float d = q.x * (q.y + 33.33) + q.y * (q.z + 33.33) + q.z * (q.x + 33.33);
    q = q + float3(d);
    return fract((q.x + q.y) * q.z);
}
// The perceived brightness FXAA compares: of the color's square root,
// about its sRGB encoding, tone mapped first from a picture past white.
static inline float luma(float4 c, float hdr) {
    float3 v = hdr > 0.5 ? tonemap(c.xyz) : c.xyz;
    return sqrt(max(v.x, 0.0)) * 0.299 + sqrt(max(v.y, 0.0)) * 0.587 + sqrt(max(v.z, 0.0)) * 0.114;
}
"
);

const SCENE_SHAFTS_HELPERS: &str = concat!(
    scene_depth_helpers!(),
    "
",
    scene_tonemap!(),
    "
// `p` in a cascade's space, by its three rows: x and y over its tile in
// [-1, 1], and the depth from the light.
static inline float3 cascade_point(float4 rx, float4 ry, float4 rz, float3 p) {
    return float3(dot(rx.xyz, p) + rx.w, dot(ry.xyz, p) + ry.w, dot(rz.xyz, p) + rz.w);
}

// Whether cascade point `q` lies inside its cascade.
static inline bool in_cascade(float3 q) {
    return max(abs(q.x), abs(q.y)) < 1.0 && q.z >= 0.0 && q.z <= 1.0;
}

// Where the light map's texel `i` is.
static inline float2 light_map_uv(int i, float inv_height) {
    return float2((float(i & 1023) + 0.5) * (1.0 / 1024.0), (float(i / 1024) + 0.5) * inv_height);
}

// The Henyey-Greenstein phase of `g` at the cosine `c` between the ray and
// the way toward the light.
static inline float hg_phase(float g, float c) {
    return (1.0 - g * g) / pow(max(1.0 + g * g - 2.0 * g * c, 0.0001), 1.5);
}

// One round of the smoke's integer hash.
static inline uint smoke_mix(uint h0) {
    uint h = h0 ^ (h0 >> 16u);
    h = h * 2146121005u;
    h = h ^ (h >> 15u);
    h = h * 2221713035u;
    h = h ^ (h >> 16u);
    return h;
}

// The smoke lattice's value at `x`, `y`, `z`, each modulo 256, in [0, 1).
static inline float smoke_lattice(int x, int y, int z) {
    uint ux = uint(x + 1048576) & 255u;
    uint uy = uint(y + 1048576) & 255u;
    uint uz = uint(z + 1048576) & 255u;
    uint h = smoke_mix(((ux * 2376512323u) ^ (uy * 3625334849u)) ^ (uz * 3407524639u));
    return float(h & 65535u) / 65536.0;
}

// Value noise at `q`, in lattice units, repeating every 256 of them.
static inline float smoke_noise(float3 q) {
    float3 i = floor(q);
    float3 f = q - i;
    float3 w = f * f * (float3(3.0) - 2.0 * f);
    int x = int(i.x);
    int y = int(i.y);
    int z = int(i.z);
    float r00 = mix(smoke_lattice(x, y, z), smoke_lattice(x + 1, y, z), w.x);
    float r10 = mix(smoke_lattice(x, y + 1, z), smoke_lattice(x + 1, y + 1, z), w.x);
    float r01 = mix(smoke_lattice(x, y, z + 1), smoke_lattice(x + 1, y, z + 1), w.x);
    float r11 = mix(smoke_lattice(x, y + 1, z + 1), smoke_lattice(x + 1, y + 1, z + 1), w.x);
    return mix(mix(r00, r10, w.y), mix(r01, r11, w.y), w.z);
}

// How thick a fog volume is at `p`, by its four rows: its density softened
// toward its box's faces, broken up by its drifting noise.
static inline float volume_thickness(float4 va, float4 vb, float4 vc, float4 vd, float3 p) {
    float3 d = abs(p - va.xyz);
    if (d.x >= vb.x || d.y >= vb.y || d.z >= vb.z) {
        return 0.0;
    }
    float3 band = max(vb.xyz * vb.w, float3(0.0001));
    float3 st = clamp((vb.xyz - d) / band, float3(0.0), float3(1.0));
    float3 soft = st * st * (float3(3.0) - 2.0 * st);
    float thick = va.w * soft.x * soft.y * soft.z;
    if (vc.w > 0.0 && thick > 0.0) {
        float3 q = p * vd.x + vd.yzw;
        float n = 0.65 * smoke_noise(q) + 0.35 * smoke_noise(q * 2.0 + float3(17.3));
        thick = thick * max(1.0 - vc.w + vc.w * 2.0 * n, 0.0);
    }
    return thick;
}"
);

const SCENE_SHAFT_MARCH_FRAGMENT_BODY: &str = "\
float4 texel = float4(shafts.texel);
float4 half_texel = float4(shafts.march);
float4 params = float4(shafts.params);
float4 reach = float4(shafts.reach);
float4 lights = float4(shafts.lights);
float2 ndc = in.ndc;
float2 uv = float2(ndc.x * 0.5 + 0.5, 0.5 - ndc.y * 0.5);
// The first full-size pixel the texel covers: where it marches to. A
// froxel: its slice of its cell's ray, marched in one step.
float2 h = floor(uv / half_texel.xy);
bool froxel = reach.z > 0.0;
float rows = max(lights.w, 1.0);
float slice_k = floor(h.y / rows);
float2 cell = float2(h.x, h.y - slice_k * rows);
float2 at = froxel ? min((cell + float2(0.5)) * reach.w * texel.xy, texel.zw)
    : (2.0 * h + float2(0.5)) * texel.xy;
float4 fog = float4(u.fog);
float4 light_dir = float4(u.light_dir);
float4 light_color = float4(u.light_color);
float4 lparams = float4(u.light_params);
int steps = int(params.z);
int volumes = min(int(lights.y), 8);
float sun_on = light_dir.w > 0.0 ? 1.0 : 0.0;
float locals = lights.x > 0.5 && lparams.x > 0.0 ? 1.0 : 0.0;
float z = froxel ? 0.0
    : 1.0 - unpack_depth(depth_tex.sample(point_samp, at, level(0.0)));
// Without volumes nothing is hidden, and past white the march keeps the
// depth it marched to instead, which the upsample weighs it by. A
// froxel's light is summed past white, then tone mapped where it is drawn.
float kept_depth = volumes == 0 && reach.y > 0.5 && !froxel ? z : 1.0;
bool linear_out = reach.y > 0.5 || froxel;
if ((fog.w <= 0.0 && volumes == 0) || params.x <= 0.0 || steps < 1
    || (sun_on < 0.5 && locals < 0.5 && volumes == 0)) {
    return float4(0.0, 0.0, 0.0, kept_depth);
}
float4 cam = float4(u.camera);
float3 eye = cam.xyz;
float3 toward = unproject(float4(shafts.inv_view_proj0), float4(shafts.inv_view_proj1),
    float4(shafts.inv_view_proj2), float4(shafts.inv_view_proj3),
    float2(at.x * 2.0 - 1.0, 1.0 - at.y * 2.0), z > 0.0 ? z : 0.5) - eye;
float span = max(length(toward), 0.000001);
float3 dir = toward / span;
float dist = z > 0.0 ? min(span, reach.x) : reach.x;
float dt = dist / float(steps);

// The march's start in its first step: the texel's interleaved gradient
// noise, turned by the march's own share.
float jitter = fract(fract(52.982918 * fract(0.06711056 * h.x + 0.00583715 * h.y)) + params.w);
// A froxel's slice: the slices' bounds spread with the square of their
// count over the reach.
float t_from = 0.0;
if (froxel) {
    float ra0 = slice_k / reach.z;
    float ra1 = (slice_k + 1.0) / reach.z;
    t_from = reach.x * ra0 * ra0;
    dt = reach.x * (ra1 * ra1 - ra0 * ra0);
    steps = 1;
}
float4 sp = float4(u.shadow_params);
float4 sa = float4(u.shadow_atlas);
float4 fm = float4(u.motion);
float4 amb = float4(u.ambient);
float g = clamp(params.y, -0.99, 0.99);
float sun_phase = hg_phase(g, dot(dir, light_dir.xyz));
// Each cascade's point along the ray, affine in the distance: where it
// starts and how it moves.
float3 qa = cascade_point(float4(u.shadow[0]), float4(u.shadow[1]), float4(u.shadow[2]), eye);
float3 qb = cascade_point(float4(u.shadow[4]), float4(u.shadow[5]), float4(u.shadow[6]), eye);
float3 qc = cascade_point(float4(u.shadow[8]), float4(u.shadow[9]), float4(u.shadow[10]), eye);
float3 qd = cascade_point(float4(u.shadow[12]), float4(u.shadow[13]), float4(u.shadow[14]), eye);
float3 da = cascade_point(float4(u.shadow[0]), float4(u.shadow[1]), float4(u.shadow[2]), eye + dir) - qa;
float3 db = cascade_point(float4(u.shadow[4]), float4(u.shadow[5]), float4(u.shadow[6]), eye + dir) - qb;
float3 dc = cascade_point(float4(u.shadow[8]), float4(u.shadow[9]), float4(u.shadow[10]), eye + dir) - qc;
float3 dd = cascade_point(float4(u.shadow[12]), float4(u.shadow[13]), float4(u.shadow[14]), eye + dir) - qd;
// The sun alone through the frame's fog: its light gathered as one
// share, colored and turned toward the eye once.
if (volumes == 0 && locals < 0.5) {
    float sun_left = 1.0;
    float sun_gathered = 0.0;
    for (int i = 0; i < steps; ++i) {
        float t = t_from + (float(i) + jitter) * dt;
        if (t >= amb.z) {
            float py = eye.y + dir.y * t;
            float thick = light_color.w > 0.0 ? fog.w * exp(min(-light_color.w * (py - fm.y), 80.0)) : fog.w;
            float kept = exp(-thick * dt);
            float lit = 1.0;
            if (sp.x > 0.0) {
                int k = 0;
                float3 q = qa + da * t;
                if (!in_cascade(q)) {
                    k = 1;
                    q = qb + db * t;
                    if (!in_cascade(q)) {
                        k = 2;
                        q = qc + dc * t;
                        if (!in_cascade(q)) {
                            k = 3;
                            q = qd + dd * t;
                        }
                    }
                }
                if (in_cascade(q)) {
                    float e = sp.y;
                    float tu = clamp((floor((q.x * 0.5 + 0.5) / e) + 0.5) * e, 0.5 * e, 1.0 - 0.5 * e);
                    float tv = clamp((floor((0.5 - q.y * 0.5) / e) + 0.5) * e, 0.5 * e, 1.0 - 0.5 * e);
                    float2 st = float2((float(k & 1) + tu) * sa.x, (float(k / 2) + tv) * sa.y);
                    float reference = q.z - float4(u.shadow[k * 4 + 3]).x;
                    float held = unpack_depth(shadow_tex.sample(shadow_samp, st, level(0.0)));
                    lit = reference <= held ? 1.0 : 1.0 - sp.x;
                }
            }
            sun_gathered = sun_gathered + sun_left * (1.0 - kept) * lit;
            sun_left = sun_left * kept;
        }
    }
    float3 sun_light = light_color.xyz * (sun_gathered * sun_phase * params.x * light_dir.w * cam.w);
    return float4(linear_out ? sun_light : tonemap(sun_light), kept_depth);
}
// The sky's irradiance from above, which the volumes take.
float3 sky = max(float4(u.sh[0]).xyz + float4(u.sh[1]).xyz - float4(u.sh[6]).xyz - float4(u.sh[8]).xyz,
    float3(0.0)) * amb.x;
float left = 1.0;
float through = 1.0;
float3 gathered = float3(0.0);
for (int i = 0; i < steps; ++i) {
    float t = t_from + (float(i) + jitter) * dt;
    float3 p = eye + dir * t;
    float air = 0.0;
    if (t >= amb.z && fog.w > 0.0) {
        air = light_color.w > 0.0 ? fog.w * exp(min(-light_color.w * (p.y - fm.y), 80.0)) : fog.w;
    }
    // The volumes here, and the color they scatter in, by thickness.
    float thick = 0.0;
    float3 tint = float3(0.0);
    for (int vi = 0; vi < volumes; ++vi) {
        float4 vc = float4(shafts.volumes[vi * 4 + 2]);
        float tv = volume_thickness(float4(shafts.volumes[vi * 4]), float4(shafts.volumes[vi * 4 + 1]),
            vc, float4(shafts.volumes[vi * 4 + 3]), p);
        if (tv > 0.0) {
            thick = thick + tv;
            tint = tint + vc.xyz * tv;
        }
    }
    float all_thick = air + thick;
    if (all_thick > 0.0) {
        float kept = exp(-all_thick * dt);
        float scattered = left * (1.0 - kept) / all_thick;
        float3 reaching = float3(0.0);
        // The sun at the step: one tap of the nearest cascade holding it.
        if (sun_on > 0.5) {
            float lit = 1.0;
            if (sp.x > 0.0) {
                int k = 0;
                float3 q = qa + da * t;
                if (!in_cascade(q)) {
                    k = 1;
                    q = qb + db * t;
                    if (!in_cascade(q)) {
                        k = 2;
                        q = qc + dc * t;
                        if (!in_cascade(q)) {
                            k = 3;
                            q = qd + dd * t;
                        }
                    }
                }
                if (in_cascade(q)) {
                    float e = sp.y;
                    float tu = clamp((floor((q.x * 0.5 + 0.5) / e) + 0.5) * e, 0.5 * e, 1.0 - 0.5 * e);
                    float tv2 = clamp((floor((0.5 - q.y * 0.5) / e) + 0.5) * e, 0.5 * e, 1.0 - 0.5 * e);
                    float2 st = float2((float(k & 1) + tu) * sa.x, (float(k / 2) + tv2) * sa.y);
                    float reference = q.z - float4(u.shadow[k * 4 + 3]).x;
                    float held = unpack_depth(shadow_tex.sample(shadow_samp, st, level(0.0)));
                    lit = reference <= held ? 1.0 : 1.0 - sp.x;
                }
            }
            reaching = light_color.xyz * (lit * sun_phase * light_dir.w);
        }
        // The point and spot lights the step's cluster lists, each by its
        // falloff, its cone and the phase toward it.
        if (locals > 0.5) {
            float4 seen = float4(u.cluster_proj0) * p.x + float4(u.cluster_proj1) * p.y
                + float4(u.cluster_proj2) * p.z + float4(u.cluster_proj3);
            float2 cat = clamp(seen.xy / max(seen.w, 0.0001) * 0.5 + float2(0.5), float2(0.0), float2(0.9999));
            float4 axis = float4(u.cluster);
            float depth = dot(axis.xyz, p) + axis.w;
            float slice = clamp(floor(log2(max(depth, 0.0001)) * lparams.y + lparams.z), 0.0, 23.0);
            int cluster = (int(slice) * 9 + int(cat.y * 9.0)) * 16 + int(cat.x * 16.0);
            float4 header = light_tex.sample(point_samp, light_map_uv(4096 + cluster / 4, lparams.w),
                level(0.0));
            int hc = cluster & 3;
            float hh = hc == 0 ? header.x : (hc == 1 ? header.y : (hc == 2 ? header.z : header.w));
            float hf = floor(hh * (1.0 / 256.0));
            int listed_first = int(hf);
            int listed_n = int(hh - hf * 256.0);
            float4 et = float4(0.0);
            for (int le = 0; le < listed_n; ++le) {
                int entry = listed_first + le;
                if (le == 0 || (entry & 7) == 0) {
                    et = light_tex.sample(point_samp, light_map_uv(6144 + entry / 8, lparams.w),
                        level(0.0));
                }
                int ec = (entry / 2) & 3;
                float pair = ec == 0 ? et.x : (ec == 1 ? et.y : (ec == 2 ? et.z : et.w));
                float even = floor(pair * (1.0 / 1024.0));
                int li = (entry & 1) == 0 ? int(even) : int(pair - even * 1024.0);
                float4 lp = light_tex.sample(point_samp, light_map_uv(li * 4, lparams.w),
                    level(0.0));
                float3 to = lp.xyz - p;
                float d2 = max(dot(to, to), 0.0001);
                if (d2 < lp.w * lp.w) {
                    float4 lc = light_tex.sample(point_samp, light_map_uv(li * 4 + 1, lparams.w),
                        level(0.0));
                    float3 ll = to * (1.0 / sqrt(d2));
                    float lq = d2 / (lp.w * lp.w);
                    float window = clamp(1.0 - lq * lq, 0.0, 1.0);
                    float llit = window * window / max(d2, 0.01) * hg_phase(g, dot(dir, ll));
                    if (lc.w > -1.5) {
                        float4 ld = light_tex.sample(point_samp, light_map_uv(li * 4 + 2, lparams.w),
                            level(0.0));
                        float cone = clamp((0.0 - dot(ll, ld.xyz) - lc.w) / max(ld.w - lc.w, 0.0001), 0.0, 1.0);
                        llit = llit * (cone * cone);
                    }
                    // A casting light through its shadow view: one texel's
                    // comparison, biased as a surface facing it is.
                    if (lp.w < 0.0 && llit > 0.0) {
                        float4 rec = light_tex.sample(point_samp, light_map_uv(li * 4 + 3, lparams.w),
                            level(0.0));
                        if (rec.x > 0.5) {
                            float3 fd = p - lp.xyz;
                            float3 fa = abs(fd);
                            int face = 0;
                            if (rec.y > 1.5) {
                                face = fa.x >= fa.y && fa.x >= fa.z ? (fd.x < 0.0 ? 1 : 0)
                                    : (fa.y >= fa.z ? (fd.y < 0.0 ? 3 : 2) : (fd.z < 0.0 ? 5 : 4));
                            }
                            int vi = 5120 + (int(rec.x) - 1 + face) * 6;
                            float4 vparams = light_tex.sample(point_samp, light_map_uv(vi + 5, lparams.w),
                                level(0.0));
                            float4 sr3 = light_tex.sample(point_samp, light_map_uv(vi + 3, lparams.w),
                                level(0.0));
                            float sw = dot(sr3.xyz, p) + sr3.w;
                            if (sw > 0.0001) {
                                float4 sr0 = light_tex.sample(point_samp, light_map_uv(vi, lparams.w),
                                    level(0.0));
                                float4 sr1 = light_tex.sample(point_samp, light_map_uv(vi + 1, lparams.w),
                                    level(0.0));
                                float4 sr2 = light_tex.sample(point_samp, light_map_uv(vi + 2, lparams.w),
                                    level(0.0));
                                float sx = (dot(sr0.xyz, p) + sr0.w) / sw;
                                float sy = (dot(sr1.xyz, p) + sr1.w) / sw;
                                float sz = (dot(sr2.xyz, p) + sr2.w) / sw;
                                if (max(abs(sx), abs(sy)) < 1.0 && sz >= 0.0 && sz <= 1.0) {
                                    float4 srect = light_tex.sample(point_samp, light_map_uv(vi + 4, lparams.w),
                                        level(0.0));
                                    float se = vparams.z;
                                    float dl = max(length(fd), 0.0001);
                                    float sref = 1.0 - sz - vparams.y / dl;
                                    float su = clamp((floor((sx * 0.5 + 0.5) / se) + 0.5) * se, 0.5 * se, 1.0 - 0.5 * se);
                                    float sv = clamp((floor((0.5 - sy * 0.5) / se) + 0.5) * se, 0.5 * se, 1.0 - 0.5 * se);
                                    float sheld = unpack_depth(shadow_tex.sample(shadow_samp,
                                        float2(srect.x + su * srect.z, srect.y + sv * srect.w),
                                        level(0.0)));
                                    if (sref > sheld) {
                                        llit = llit * (1.0 - vparams.w);
                                    }
                                }
                            }
                        }
                    }
                    reaching = reaching + lc.xyz * llit;
                }
            }
        }
        gathered = gathered + (float3(air) + tint) * scattered * reaching + tint * scattered * sky;
        left = left * kept;
        through = through * exp(-thick * dt);
    }
}
float3 light = gathered * (params.x * cam.w);
return float4(linear_out ? light : tonemap(light), volumes == 0 ? kept_depth : through);";

/// The froxels' sum: down the texel's cell's ray to the far end of its
/// slice, each slice's light dimmed by what those before it let through,
/// the frame's fog as thick as where that slice was lit.
const SCENE_FROXEL_SUM_FRAGMENT_BODY: &str = "\
float4 texel = float4(shafts.texel);
float4 atlas = float4(shafts.march);
float4 params = float4(shafts.params);
float4 reach = float4(shafts.reach);
float4 lights = float4(shafts.lights);
float2 ndc = in.ndc;
float2 uv = float2(ndc.x * 0.5 + 0.5, 0.5 - ndc.y * 0.5);
float2 h = floor(uv / atlas.xy);
float rows = max(lights.w, 1.0);
float slice_k = floor(h.y / rows);
float2 cell = float2(h.x, h.y - slice_k * rows);
float2 at = min((cell + float2(0.5)) * reach.w * texel.xy, texel.zw);
float4 cam = float4(u.camera);
float3 toward = unproject(float4(shafts.inv_view_proj0), float4(shafts.inv_view_proj1),
    float4(shafts.inv_view_proj2), float4(shafts.inv_view_proj3),
    float2(at.x * 2.0 - 1.0, 1.0 - at.y * 2.0), 0.5) - cam.xyz;
float3 dir = toward / max(length(toward), 0.000001);
float4 fog = float4(u.fog);
float4 light_color = float4(u.light_color);
float4 fm = float4(u.motion);
float4 amb = float4(u.ambient);
float3 gathered = float3(0.0);
float left = 1.0;
float through = 1.0;
// The slices from the eye to this one, nearest first.
int slices = min(int(reach.z), int(slice_k) + 1);
for (int i = 0; i < slices; ++i) {
    float k = float(i);
    float2 st = float2(cell.x, cell.y + k * rows);
    float4 l = march_tex.sample(linear_samp, (st + float2(0.5)) * atlas.xy, level(0.0));
    float ra0 = k / reach.z;
    float ra1 = (k + 1.0) / reach.z;
    float span_dt = reach.x * (ra1 * ra1 - ra0 * ra0);
    float jitter = fract(fract(52.982918 * fract(0.06711056 * st.x + 0.00583715 * st.y)) + params.w);
    float t = reach.x * ra0 * ra0 + jitter * span_dt;
    float air = 0.0;
    if (t >= amb.z && fog.w > 0.0) {
        float py = cam.y + dir.y * t;
        air = light_color.w > 0.0 ? fog.w * exp(min(-light_color.w * (py - fm.y), 80.0)) : fog.w;
    }
    gathered = gathered + l.xyz * left;
    left = left * exp(-air * span_dt) * l.w;
    through = through * l.w;
}
return float4(gathered, through);";

const SCENE_SHAFTS_FRAGMENT_BODY: &str = "\
float4 texel = float4(shafts.texel);
float4 half_texel = float4(shafts.march);
float4 reach = float4(shafts.reach);
float2 ndc = in.ndc;
float2 uv = float2(ndc.x * 0.5 + 0.5, 0.5 - ndc.y * 0.5);
float4 c = source_tex.sample(linear_samp, min(max(uv, float2(0.0)), texel.zw), level(0.0));
float z = 1.0 - unpack_depth(depth_tex.sample(point_samp, uv, level(0.0)));
// Through froxels, their sum where the view's depth ends the pixel's ray:
// the four cells about it weighed bilinearly, between the two slices' ends
// about that depth.
if (reach.z > 0.0) {
    float4 fcam = float4(u.camera);
    float4 flights = float4(shafts.lights);
    float2 fndc = float2(uv.x * 2.0 - 1.0, 1.0 - uv.y * 2.0);
    float fdist = reach.x;
    if (z > 0.0) {
        float3 fp = unproject(float4(shafts.inv_view_proj0), float4(shafts.inv_view_proj1),
            float4(shafts.inv_view_proj2), float4(shafts.inv_view_proj3), fndc, z);
        fdist = min(length(fp - fcam.xyz), reach.x);
    }
    float fslices = reach.z;
    float fu = sqrt(max(fdist / max(reach.x, 0.000001), 0.0)) * fslices;
    float fk = min(floor(fu), fslices);
    float ffr = fu - fk;
    float2 fc = uv / (texel.xy * reach.w) - float2(0.5);
    float2 fbase = floor(fc);
    float2 ff = fc - fbase;
    float4 fl = float4(0.0);
    for (int q = 0; q < 4; ++q) {
        float2 qo = float2(float(q & 1), float(q / 2));
        float2 qc = clamp(fbase + qo, float2(0.0), flights.zw - float2(1.0));
        float2 qw = mix(float2(1.0) - ff, ff, qo);
        float4 fa = float4(0.0, 0.0, 0.0, 1.0);
        if (fk >= 1.0) {
            float2 sa = float2(qc.x, qc.y + min(fk - 1.0, fslices - 1.0) * flights.w);
            fa = march_tex.sample(linear_samp, (sa + float2(0.5)) * half_texel.xy, level(0.0));
        }
        float2 sb = float2(qc.x, qc.y + min(fk, fslices - 1.0) * flights.w);
        float4 fbv = march_tex.sample(linear_samp, (sb + float2(0.5)) * half_texel.xy, level(0.0));
        fl = fl + mix(fa, fbv, ffr) * (qw.x * qw.y);
    }
    float3 flit = reach.y > 0.5 ? fl.xyz : tonemap(fl.xyz);
    float3 fkept = c.xyz * fl.w;
    float3 frgb = reach.y > 0.5 ? fkept + flit : fkept + flit * (float3(1.0) - fkept);
    float falpha = max(c.w, min(max(frgb.x, max(frgb.y, frgb.z)), 1.0));
    return float4(frgb, falpha);
}

// The march's four nearest texels, each weighed bilinearly and by how near
// the depth it marched to is the pixel's.
bool volumes = float4(shafts.lights).y > 0.5;
float2 f = uv / half_texel.xy - float2(0.5);
float2 base = floor(f);
float2 fr = f - base;
float4 sum = float4(0.0);
float weight = 0.0;
for (int k = 0; k < 4; ++k) {
    float2 o = float2(float(k & 1), float(k / 2));
    float2 h = clamp(base + o, float2(0.0), half_texel.zw - float2(1.0));
    float2 bw = mix(float2(1.0) - fr, fr, o);
    float4 l = march_tex.sample(linear_samp, (h + float2(0.5)) * half_texel.xy, level(0.0));
    // With volumes the march holds what they let through, and the depth it
    // marched to is read again; without, past white, it holds that depth.
    float w = bw.x * bw.y + 0.000001;
    if (volumes) {
        float2 mat = (2.0 * h + float2(0.5)) * texel.xy;
        float mz = 1.0 - unpack_depth(depth_tex.sample(point_samp, mat, level(0.0)));
        w = bw.x * bw.y / (0.02 + abs(mz - z) / max(z, 0.000001)) + 0.000001;
    } else if (reach.y > 0.5) {
        w = bw.x * bw.y / (0.02 + abs(l.w - z) / max(z, 0.000001)) + 0.000001;
    }
    sum = sum + l * w;
    weight = weight + w;
}
float4 lw = sum / weight;
float3 kept = c.xyz * (volumes ? lw.w : 1.0);
float3 rgb = reach.y > 0.5 ? kept + lw.xyz : kept + lw.xyz * (float3(1.0) - kept);
float alpha = max(c.w, min(max(rgb.x, max(rgb.y, rgb.z)), 1.0));
return float4(rgb, alpha);";

/// The helpers of the mesh program, which the water's share.
macro_rules! scene_helpers {
    () => {
        concat!(
    reveal_helper!(),
    "\
// The first texture coordinate set, or the second where the material's
// `bits` set `flag`.
static inline float2 uv_set(uint bits, uint flag, float2 first, float2 second) {
    return (bits & flag) != 0u ? second : first;
}

// The sun's visibility a lightmap texel holds: `soft` over the sun's disc,
// shaped by its distance field (`field` the distance to the hard shadow's
// edge over eight texels about a half, `width` the penumbra over twelve)
// where it holds one (`width` below one), its edge at least `footprint`
// (the texels a pixel spans) wide.
static inline float sun_from_field(float soft, float field, float width, float footprint) {
    if (width > 0.998039) {
        return soft;
    }
    float d = (field - 0.5) * 8.0;
    float w = width * 12.0;
    float sharp = clamp(0.5 + d / max(max(w, footprint), 0.015625), 0.0, 1.0);
    float k = clamp((11.952941 - w) * 0.25, 0.0, 1.0);
    return soft + (sharp - soft) * k;
}

// The GGX distribution of microfacet normals at `nh`, for roughness squared
// squared `a2`.
static inline float ggx(float nh, float a2) {
    float d = nh * nh * (a2 - 1.0) + 1.0;
    return a2 / (M_PI_F * d * d);
}

// The height-correlated Smith visibility of the microfacets.
static inline float smith(float nv, float nl, float a2) {
    float gv = nl * sqrt(nv * nv * (1.0 - a2) + a2);
    float gl = nv * sqrt(nl * nl * (1.0 - a2) + a2);
    return 0.5 / (gv + gl);
}

// What a surface of normal `n` seen along `v` reflects of a light toward
// `l` of unit color: its diffuse and its specular, times the cosine.
// What a clear coat over normal `nc`, `coat` of it and its lobe `a2`, seen
// along `v`, does with the light from `l`: the share it lets through to the
// base, and what it reflects itself per unit of the light, its cosine in.
static inline float2 coat_by(float3 nc, float3 v, float3 l, float coat, float a2) {
    float3 h = normalize(l + v);
    float nl = max(dot(nc, l), 0.0);
    float fc = (0.04 + 0.96 * pow(1.0 - max(dot(v, h), 0.0), 5.0)) * coat;
    float nv = max(dot(nc, v), 0.0001);
    return float2(1.0 - fc, fc * ggx(max(dot(nc, h), 0.0), a2) * smith(nv, nl, a2) * M_PI_F * nl);
}

// The sheen's lobe toward a light, its color aside: Charlie's distribution
// of the sheen's roughness `r` squared times Neubelt's visibility, times pi
// as the others are.
static inline float sheen_lobe(float nh, float nl, float nv, float r) {
    float rc = clamp(r, 0.07, 1.0);
    float inv = 1.0 / (rc * rc);
    float sin2 = max(1.0 - nh * nh, 0.0);
    float d = (2.0 + inv) * pow(sin2, inv * 0.5) / (2.0 * M_PI_F);
    float vis = 1.0 / max(4.0 * (nl + nv - nl * nv), 0.0001);
    return d * vis * M_PI_F * nl;
}

// How much of an even sky a sheen of roughness `r` reflects seen at `nv`:
// a fit of its lobe's integral over the hemisphere.
static inline float sheen_albedo(float nv, float r) {
    float rc = clamp(r, 0.07, 1.0);
    return min(0.59 * pow(rc, -0.57) * exp(-1.42 * pow(rc, -1.1) * nv), 1.0);
}

static inline float3 lit_by(float3 n, float3 v, float3 l, float3 f0, float f90, float3 albedo, float a2, float nv) {
    float nl = max(dot(n, l), 0.0);
    float3 h = normalize(l + v);
    float nh = max(dot(n, h), 0.0);
    float vh = max(dot(v, h), 0.0);
    float k = pow(1.0 - vh, 5.0);
    float3 fresnel = f0 + (float3(f90) - f0) * k;
    float spec = ggx(nh, a2) * smith(nv, nl, a2);
    return ((float3(1.0) - fresnel) * albedo + fresnel * (spec * M_PI_F)) * nl;
}

// What a surface point `p` of normal `n` seen along `v` reflects of a
// rectangle light about `c`, half sides `ea` and `eb`, lighting the side
// `ea x eb` faces and reaching `range` from its centre, per unit of its
// color: the diffuse from the rectangle's point nearest `p`, the specular
// from where the mirrored view meets it, its lobe widened by the
// rectangle's size; both falling off as a disc of its area on its axis.
static inline float3 rect_lit(float3 p, float3 n, float3 v, float3 c, float range, float3 ea, float3 eb,
        float3 f0, float f90, float3 albedo, float a2, float nv) {
    float la = max(length(ea), 0.0001);
    float lb = max(length(eb), 0.0001);
    float3 ua = ea * (1.0 / la);
    float3 ub = eb * (1.0 / lb);
    float3 face = normalize(cross(ea, eb));
    float3 off = p - c;
    float ahead = dot(off, face);
    if (ahead <= 0.0) {
        return float3(0.0);
    }
    float q = dot(off, off) / (range * range);
    float window = clamp(1.0 - q * q, 0.0, 1.0);
    window = window * window;
    float spread = 4.0 * la * lb / M_PI_F;
    float3 qd = c + (ua * clamp(dot(off, ua), -la, la) + ub * clamp(dot(off, ub), -lb, lb));
    float3 r = n * (2.0 * dot(n, v)) - v;
    float rf = dot(r, face);
    float3 qs = qd;
    if (rf < -0.0001) {
        float3 ho = p + r * (ahead / (0.0 - rf)) - c;
        qs = c + (ua * clamp(dot(ho, ua), -la, la) + ub * clamp(dot(ho, ub), -lb, lb));
    }
    float3 td = qd - p;
    float dd = max(dot(td, td), 0.0001);
    float3 ld = td * (1.0 / sqrt(dd));
    float nld = max(dot(n, ld), 0.0);
    float cosd = max(0.0 - dot(ld, face), 0.0);
    float3 hd = normalize(ld + v);
    float kd = pow(1.0 - max(dot(v, hd), 0.0), 5.0);
    float3 fd = f0 + (float3(f90) - f0) * kd;
    float diffuse = nld * cosd / (dd + spread);
    float3 ts = qs - p;
    float ds = max(dot(ts, ts), 0.0001);
    float3 ls = ts * (1.0 / sqrt(ds));
    float nls = max(dot(n, ls), 0.0);
    float coss = max(0.0 - dot(ls, face), 0.0);
    float3 hs = normalize(ls + v);
    float ks = pow(1.0 - max(dot(v, hs), 0.0), 5.0);
    float3 fs = f0 + (float3(f90) - f0) * ks;
    float nh = max(dot(n, hs), 0.0);
    float a = sqrt(a2);
    float wide = min(a + sqrt(spread) / (2.0 * sqrt(ds)), 1.0);
    float keep = (a / max(wide, 0.0001)) * (a / max(wide, 0.0001));
    float spec = ggx(nh, a2) * smith(nv, nls, a2) * M_PI_F * nls * coss * keep / (ds + spread);
    return ((float3(1.0) - fd) * albedo * diffuse + fs * spec) * window;
}

// The scale and bias of `f0` an environment's reflection is lit by: an
// analytic fit of the split-sum integral.
static inline float2 env_brdf(float roughness, float nv) {
    float4 r = float4(-1.0, -0.0275, -0.572, 0.022) * roughness + float4(1.0, 0.0425, 1.04, -0.04);
    float a = min(r.x * r.x, exp2(-9.28 * nv)) * r.x + r.y;
    return float2(-1.04 * a + r.z, 1.04 * a + r.w);
}

// Where direction `d` falls on an equirectangular map.
static inline float2 env_direction(float3 d) {
    return float2(atan2(d.x, -d.z) * (0.5 / M_PI_F) + 0.5, acos(clamp(d.y, -1.0, 1.0)) / M_PI_F);
}

// The environment atlas coordinate of `uv` on roughness level `level`'s map,
// half a texel inside it: level `k` is 256 >> k by 128 >> k texels at row
// 256 - (256 >> k) of the 256-texel-square atlas.
static inline float2 env_atlas(float2 uv, float level) {
    float s = exp2(-level);
    float w = 256.0 * s;
    float h = 128.0 * s;
    float x = clamp(uv.x * w, 0.5, w - 0.5);
    float y = 256.0 - 256.0 * s + clamp(uv.y * h, 0.5, h - 0.5);
    return float2(x, y) / 256.0;
}

// The depth a shadow atlas texel holds: 24 bits, the most significant byte
// in red.
static inline float unpack_depth(float4 t) {
    float3 b = floor(t.xyz * 255.0 + 0.5);
    return (b.x * 65536.0 + b.y * 256.0 + b.z) / 16777215.0;
}

// `p` in a cascade's space, by its three rows: x and y over its tile in
// [-1, 1], and the depth from the light.
static inline float3 cascade_point(float4 rx, float4 ry, float4 rz, float3 p) {
    return float3(dot(rx.xyz, p) + rx.w, dot(ry.xyz, p) + ry.w, dot(rz.xyz, p) + rz.w);
}

// Whether cascade point `q` lies inside its cascade.
static inline bool in_cascade(float3 q) {
    return max(abs(q.x), abs(q.y)) < 1.0 && q.z >= 0.0 && q.z <= 1.0;
}

// The light map coordinate of its texel `i`, 1024 texels to a row, for a
// map one over `inv_height` texels tall.
static inline float2 light_map_uv(int i, float inv_height) {
    return float2((float(i & 1023) + 0.5) * (1.0 / 1024.0), (float(i / 1024) + 0.5) * inv_height);
}

// A probe's three ratios of its first band to its constant, each eight
// bits of [-2, 2], packed as one whole float.
static inline float3 probe_ratio(float v) {
    float x = floor(v * (1.0 / 65536.0));
    float rest = v - x * 65536.0;
    float y = floor(rest * (1.0 / 256.0));
    float z = rest - y * 256.0;
    return float3(x, y, z) * (4.0 / 255.0) - float3(2.0);
}

// Tap `k` of the sun's shadow filter on the unit disc: the centre, four on
// the rim, four between them at 0.72 and four under them at 0.36.
static inline float2 kernel_tap(int k) {
    if (k == 0) { return float2(0.000, 0.000); }
    if (k == 1) { return float2(0.951, 0.309); }
    if (k == 2) { return float2(-0.309, 0.951); }
    if (k == 3) { return float2(-0.951, -0.309); }
    if (k == 4) { return float2(0.309, -0.951); }
    if (k == 5) { return float2(0.327, 0.642); }
    if (k == 6) { return float2(-0.642, 0.327); }
    if (k == 7) { return float2(-0.327, -0.642); }
    if (k == 8) { return float2(0.642, -0.327); }
    if (k == 9) { return float2(0.342, 0.111); }
    if (k == 10) { return float2(-0.111, 0.342); }
    if (k == 11) { return float2(-0.342, -0.111); }
    return float2(0.111, -0.342);
}

// The turn of the sun's filter at texel `g` of the world's cascade grid:
// an interleaved gradient noise of its quarter texel, in radians.
static inline float kernel_turn(float2 g) {
    float2 wrapped = g - floor(g / 64.0) * 64.0;
    float2 cell = floor(wrapped * 4.0);
    return 6.2831855 * fract(52.982918 * fract(cell.x * 0.06711056 + cell.y * 0.00583715));
}

",
    scene_tonemap!(),
    "

// The linear light `tonemap` takes to `m`, a color in [0, 1]: what an
// unlit color is drawn as in a picture tone mapped once presented; a bright
// saturated color, out of the curve's reach, dimmed to the brightest it
// gives that hue and saturation.
static inline float3 untonemap(float3 m) {
    float3 d = max(m, float3(0.0));
    float top = max(d.x, max(d.y, d.z));
    if (top >= 0.76) {
        float e = 0.24;
        float r = min(d.x, min(d.y, d.z)) / top;
        float k = r / (0.15 * max(1.0 - r, 0.0001)) + 0.48;
        float reach = 1.0 - 0.1152 / (k + sqrt(max(k * k - 0.2304, 0.0)));
        float np = min(min(top, reach), 0.9999);
        float peak = 0.76 - e + e * e / (1.0 - np);
        float g = 1.0 - 1.0 / (0.15 * (peak - np) + 1.0);
        d = max((d * (np / top) - float3(np * g)) / (1.0 - g), float3(0.0)) * (peak / np);
    }
    float y = min(d.x, min(d.y, d.z));
    float offset = 0.04;
    if (y < 0.04) {
        offset = sqrt(max(y, 0.0) / 6.25) - y;
    }
    return d + offset;
}"
        )
    };
}

const SCENE_HELPERS: &str = scene_helpers!();

const SCENE_WATER_VERTEX_BODY: &str = "\
VertexIn v = verts[vid];
InstanceIn inst = instances[iid];
float3 lp = float3(v.position);
float4 place = float4(water.place);
float4 mesh = float4(water.mesh);
// The undisplaced point, and how far apart the mesh's vertices are there.
float2 base = float2(place.x + lp.x * place.w, place.y + lp.z * place.w);
float spacing = max(length(float2(lp.x, lp.z)) * place.w * mesh.x, mesh.y);
float2 across = float2(0.0);
float up = 0.0;
for (int i = 0; i < 4; ++i) {
    float4 wave = float4(water.waves[i]);
    float4 m = float4(water.motion[i]);
    if (wave.z > 0.0) {
        // The vertex stage sees no helper: the fade written out.
        float fade = clamp(6.2831855 / (wave.z * max(spacing * 4.0, 0.000001)) - 1.0, 0.0, 1.0);
        float phase = wave.z * (wave.x * base.x + wave.y * base.y) - m.y;
        float c = m.x * fade * cos(phase);
        across = across + float2(wave.x * c, wave.y * c);
        up = up + wave.w * fade * sin(phase);
    }
}
float3 world = float3(base.x + across.x, place.z + up, base.y + across.y);
VOut out;
out.position = float4(u.view_proj0) * world.x + float4(u.view_proj1) * world.y
    + float4(u.view_proj2) * world.z + float4(u.view_proj3);
out.world = world;
out.base = base;
return out;";

const SCENE_WATER_HELPERS: &str = concat!(
    scene_helpers!(),
    "

// The world point at clip-space `ndc` and depth `z`, by the four columns of
// the inverse view-projection.
static inline float3 unproject(float4 i0, float4 i1, float4 i2, float4 i3, float2 ndc, float z) {
    float4 p = i0 * ndc.x + i1 * ndc.y + i2 * z + i3;
    return p.xyz / p.w;
}

static inline float water_step(float e0, float e1, float x) {
    float t = clamp((x - e0) / (e1 - e0), 0.0, 1.0);
    return t * t * (3.0 - 2.0 * t);
}

// How much of a wave of wavenumber `k` stands where a cycle must span
// `cell` world units to be held: all of it at twice that, none at it.
static inline float water_fade(float k, float cell) {
    return clamp(6.2831855 / (k * max(cell, 0.000001)) - 1.0, 0.0, 1.0);
}

// The foam's pattern at undisplaced point `b` at time `t`, in [0, 1].
static inline float foam_pattern(float2 b, float t) {
    float a = sin(b.x * 1.7 + sin(b.y * 1.3 + t * 0.6) * 1.5);
    float c = sin(b.y * 2.1 - sin(b.x * 1.1 - t * 0.5) * 1.5);
    float d = sin((b.x + b.y) * 3.3 + t * 0.9);
    return water_step(0.35, 0.75, 0.5 + 0.3 * a + 0.3 * c + 0.15 * d);
}"
);

/// The surface a water fragment shows: its normal, each wave faded where the
/// pixel cannot hold it, turned to face the eye; the swell's folding and the
/// slopes the faded waves leave unseen.
macro_rules! scene_water_facing {
    () => {
        concat!(scene_water_foot!(), scene_water_waves!())
    };
}

/// The water fragment's point, the eye's way and the pixel's footprint on
/// the surface: what [`scene_water_waves`] reads.
macro_rules! scene_water_foot {
    () => {
        "\
float4 camera = float4(u.camera);
float3 eye = camera.xyz;
float3 p = in.world;
float3 to_eye = eye - p;
float dist = max(length(to_eye), 0.000001);
float3 v = to_eye / dist;
float2 b_dx = dfdx(in.base);
float2 b_dy = dfdy(in.base);
float foot = max(length(b_dx), length(b_dy));
"
    };
}

/// The water fragment's normal past [`scene_water_foot`].
macro_rules! scene_water_waves {
    () => {
        "\
// The waves' normal, each faded where the pixel cannot hold it, the
// swell's folding and the slopes the faded waves leave unseen.
float nx = 0.0;
float ny = 1.0;
float nz = 0.0;
float fold = 0.0;
float lost = 0.0;
for (int i = 0; i < 8; ++i) {
    float4 wave = float4(water.waves[i]);
    float4 m = float4(water.motion[i]);
    if (wave.z > 0.0) {
        float fade = water_fade(wave.z, foot * 2.0);
        float slope = wave.z * wave.w;
        lost = lost + (1.0 - fade) * slope * slope * 0.5;
        float phase = wave.z * (wave.x * in.base.x + wave.y * in.base.y) - m.y;
        float ka = slope * fade * cos(phase);
        nx = nx - wave.x * ka;
        nz = nz - wave.y * ka;
        float q = m.z * fade * sin(phase);
        ny = ny - q;
        fold = fold + q;
    }
}
float3 n = normalize(float3(nx, ny, nz));
// Seen from under the water, its underside.
float under = float4(u.water[1]).z;
if (under > 0.5) {
    n = -n;
}
// A wave's back seen past its crest turned to face the eye.
float nv0 = dot(n, v);
if (nv0 < 0.05) {
    n = normalize(n + v * (0.05 - nv0));
}
float nv = max(dot(n, v), 0.0001);
"
    };
}

/// What the filter and the light see of a water fragment past its facing:
/// Fresnel, the share of each color the water lets through to what lies
/// under it, its foam and the fog.
macro_rules! scene_water_seen {
    () => {
        concat!(
            scene_water_facing!(),
            "\
float4 mesh = float4(water.mesh);
float4 scatter = float4(water.scatter);
float4 absorb = float4(water.absorb);
float fresnel = 0.02 + 0.98 * pow(1.0 - nv, 5.0);
if (under > 0.5) {
    // From under it, the light from above bends into Snell's window: past
    // its edge the surface mirrors all of it back.
    float sin_t = 1.333 * sqrt(max(1.0 - nv * nv, 0.0));
    fresnel = 1.0;
    if (sin_t < 1.0) {
        fresnel = 0.02 + 0.98 * pow(1.0 - sqrt(1.0 - sin_t * sin_t), 5.0);
    }
}
// The opaque surface under the water at the pixel: how far the view goes
// through the water to it, and how deep the water stands over it.
float4 occ = float4(u.occlusion);
float2 duv = float2(in.position.x * occ.y, in.position.y * occ.z);
// The four nearest of its texels' depths interpolated, as a plane's depth
// is across the screen; the nearest texel's where they hold no plane or
// nothing.
float4 dtexel = float4(water.texel);
float2 df = duv * dtexel.zw - float2(0.5);
float2 dbase = floor(df);
float2 dfr = df - dbase;
float z00 = 1.0 - unpack_depth(depth_tex.sample(point_samp, (dbase + float2(0.5, 0.5)) * dtexel.xy, level(0.0)));
float z10 = 1.0 - unpack_depth(depth_tex.sample(point_samp, (dbase + float2(1.5, 0.5)) * dtexel.xy, level(0.0)));
float z01 = 1.0 - unpack_depth(depth_tex.sample(point_samp, (dbase + float2(0.5, 1.5)) * dtexel.xy, level(0.0)));
float z11 = 1.0 - unpack_depth(depth_tex.sample(point_samp, (dbase + float2(1.5, 1.5)) * dtexel.xy, level(0.0)));
// A plane's depths at a square's corners sum alike across both diagonals.
float zlo = min(min(z00, z10), min(z01, z11));
float zhi = max(max(z00, z10), max(z01, z11));
float z = 0.0;
if (zlo <= 0.0 || abs(z00 + z11 - z10 - z01) > 0.02 * zhi) {
    z = 1.0 - unpack_depth(depth_tex.sample(point_samp, duv, level(0.0)));
} else {
    float ztop = z00 + (z10 - z00) * dfr.x;
    float zbottom = z01 + (z11 - z01) * dfr.x;
    z = ztop + (zbottom - ztop) * dfr.y;
}
float path = 1.0e30;
float below = 1.0e30;
if (z > 0.0) {
    float3 bottom = unproject(float4(water.inv_view_proj0), float4(water.inv_view_proj1),
        float4(water.inv_view_proj2), float4(water.inv_view_proj3),
        float2(duv.x * 2.0 - 1.0, 1.0 - duv.y * 2.0), z);
    path = max(length(bottom - eye) - dist, 0.0);
    below = max(p.y - bottom.y, 0.0);
}
// From under it, past it is the air.
if (under > 0.5) {
    path = 0.0;
    below = 1.0e30;
}
float3 through = float3(exp(-absorb.x * path), exp(-absorb.y * path), exp(-absorb.z * path));
float shore = 1.0 - water_step(0.0, 0.6, below);
float crest = water_step(0.25, 0.6, fold);
// The pattern read only where the water foams at all.
float whipped = scatter.w * max(shore, crest);
float foam = 0.0;
if (whipped > 0.0) {
    foam = clamp(whipped * foam_pattern(in.base, mesh.z), 0.0, 1.0);
}
float4 fog_color = float4(u.fog);
float fog_start = float4(u.ambient).z;
float fog_k = float4(u.light_color).w;
float fog_through = max(dist - fog_start, 0.0);
float fog_depth = fog_color.w * fog_through;
if (fog_k > 0.0 && fog_through > 0.0) {
    float fog_y0 = eye.y + (p.y - eye.y) * (min(fog_start, dist) / max(dist, 1e-6));
    float fog_a = fog_k * (p.y - fog_y0);
    float fog_shape = 1.0 - 0.5 * fog_a;
    if (abs(fog_a) >= 1e-4) {
        fog_shape = (1.0 - exp(-fog_a)) / fog_a;
    }
    fog_depth = fog_depth * exp(min(-fog_k * (fog_y0 - float4(u.motion).y), 80.0)) * fog_shape;
}
float fog = 1.0 - exp(-fog_depth);
"
        )
    };
}

const SCENE_WATER_TRACE_FRAGMENT_BODY: &str = concat!(
    scene_water_foot!(),
    "\
// Water the view's depth holds something nearer over, here and at each
// texel about, which the light's filtered read of this one reaches, marches
// nothing.
float4 texel = float4(water.texel);
float2 duv = in.position.xy * texel.xy;
float2 px = floor(duv * texel.zw);
float4 v0 = float4(u.view_proj0);
float4 v1 = float4(u.view_proj1);
float4 v2 = float4(u.view_proj2);
float4 v3 = float4(u.view_proj3);
float4 wc = v0 * p.x + v1 * p.y + v2 * p.z + v3;
float wz = wc.z / wc.w;
int hidden = 1;
for (int k = 0; k < 9; ++k) {
    if (hidden == 1) {
        int j = (k + 4) % 9;
        float2 o = float2(float(j % 3) - 1.0, float(j / 3) - 1.0);
        float2 at = (px + o + float2(0.5)) * texel.xy;
        if (1.0 - unpack_depth(depth_tex.sample(point_samp, at, level(0.0))) <= wz) {
            hidden = 0;
        }
    }
}
if (hidden == 1) {
    return float4(0.0);
}
",
    scene_water_waves!(),
    "\
float4 mesh = float4(water.mesh);
float4 absorb = float4(water.absorb);
float4 bound = float4(water.bound);
float3 r0 = n * (2.0 * nv) - v;
if (r0.y <= 0.0 || absorb.w < 1.0) {
    return float4(0.0);
}
float4 found = float4(0.0);
float4 i0 = float4(water.inv_view_proj0);
float4 i1 = float4(water.inv_view_proj1);
float4 i2 = float4(water.inv_view_proj2);
float4 i3 = float4(water.inv_view_proj3);
int steps = int(absorb.w);
float reach = mesh.w;
float jitter = fract(fract(52.982918 * fract(0.06711056 * px.x + 0.00583715 * px.y)) + bound.z);
int going = 1;
int met = 0;
float lo = 0.0;
float hi = 0.0;
float before = 0.0;
for (int i = 0; i < steps; ++i) {
    if (going == 1) {
        float fs = (float(i) + jitter) / float(steps);
        float t = reach * fs * fs;
        float3 q = p + r0 * t;
        float4 c = v0 * q.x + v1 * q.y + v2 * q.z + v3;
        if (c.w <= 0.000001) {
            going = 0;
        } else {
            float2 su = float2(c.x / c.w * 0.5 + 0.5, 0.5 - c.y / c.w * 0.5);
            if (!(su.x >= 0.0 && su.x <= 1.0 && su.y >= 0.0 && su.y <= 1.0)) {
                going = 0;
            } else {
                float sz = 1.0 - unpack_depth(depth_tex.sample(point_samp, su, level(0.0)));
                float2 moved = (su - duv) * texel.zw;
                if (dot(moved, moved) >= 2.25 && sz > 0.0 && c.z / c.w < sz) {
                    float3 sq = unproject(i0, i1, i2, i3, float2(su.x * 2.0 - 1.0, 1.0 - su.y * 2.0), sz);
                    float behind = length(q - eye) - length(sq - eye);
                    if (behind <= 0.25 + (t - before)) {
                        met = 1;
                        going = 0;
                        lo = before;
                        hi = t;
                    }
                }
                before = t;
            }
        }
    }
}
if (met == 1) {
    for (int k = 0; k < 4; ++k) {
        float mid = 0.5 * (lo + hi);
        float3 q = p + r0 * mid;
        float4 c = v0 * q.x + v1 * q.y + v2 * q.z + v3;
        int inside = 0;
        if (c.w > 0.000001) {
            float2 su = float2(c.x / c.w * 0.5 + 0.5, 0.5 - c.y / c.w * 0.5);
            float sz = 1.0 - unpack_depth(depth_tex.sample(point_samp, su, level(0.0)));
            if (sz > 0.0 && c.z / c.w < sz) {
                inside = 1;
            }
        }
        if (inside == 1) {
            hi = mid;
        } else {
            lo = mid;
        }
    }
    float3 hq = p + r0 * hi;
    float4 hc = v0 * hq.x + v1 * hq.y + v2 * hq.z + v3;
    if (hc.w > 0.000001) {
        float2 hu = float2(hc.x / hc.w * 0.5 + 0.5, 0.5 - hc.y / hc.w * 0.5);
        float hz = 1.0 - unpack_depth(depth_tex.sample(point_samp, hu, level(0.0)));
        if (hz > 0.0) {
            float3 met_at = unproject(i0, i1, i2, i3, float2(hu.x * 2.0 - 1.0, 1.0 - hu.y * 2.0), hz);
            float4 pc = float4(water.prev_view_proj0) * met_at.x + float4(water.prev_view_proj1) * met_at.y
                + float4(water.prev_view_proj2) * met_at.z + float4(water.prev_view_proj3);
            if (pc.w > 0.000001) {
                float2 pu = float2(pc.x / pc.w * 0.5 + 0.5, 0.5 - pc.y / pc.w * 0.5);
                if (pu.x > 0.0 && pu.x < bound.x && pu.y > 0.0 && pu.y < bound.y) {
                    float edge = min(min(hu.x, 1.0 - hu.x), min(hu.y, 1.0 - hu.y));
                    float trust = water_step(0.0, 0.1, edge) * (1.0 - water_step(0.8, 1.0, hi / max(reach, 0.000001)));
                    float3 held = picture_tex.sample(picture_samp, pu, level(0.0)).xyz;
                    found = float4(held, trust);
                }
            }
        }
    }
}
return found;"
);

/// The water's own light, `$open` and `$close` around the color each
/// return hands on.
macro_rules! scene_water_light {
    ($open:literal, $close:literal) => {
        concat!(
            "\
float4 ambient = float4(u.ambient);
float exposure = camera.w;
if (under > 0.5) {
    // From under it: the water's depths it mirrors, which the fog holds,
    // and its foam, lit through.
    float4 ul = float4(u.light_dir);
    float3 usky = max(float4(u.sh[0]).xyz + float4(u.sh[1]).xyz - float4(u.sh[6]).xyz - float4(u.sh[8]).xyz,
        float3(0.0));
    float3 ufoam = (float4(u.light_color).xyz * (ul.w * max(ul.y, 0.0)) + usky * ambient.x) * (0.5 * exposure);
    if (ambient.w < 0.5) {
        ufoam = tonemap(ufoam);
    }
    float3 ucol = fog_color.xyz * (fresnel * (1.0 - foam)) + ufoam * foam;
    ucol = ucol + (fog_color.xyz - ucol) * fog;
    if (ambient.w > 0.5) {
        ucol = min(max(ucol, float3(0.0)), float3(60000.0));
    } else {
        ucol = clamp(ucol, 0.0, 1.0);
    }
    return ",
            $open,
            "float4(ucol, 0.0)",
            $close,
            ";
}
// The mirrored ray, kept above the horizon: below it, it meets the water
// again.
float3 r0 = n * (2.0 * nv) - v;
float3 r = normalize(float3(r0.x, abs(r0.y), r0.z));
float3 mirrored = float3(0.0);
if (ambient.y > 0.0) {
    float2 ed = env_direction(r);
    float3 e0 = env_tex.sample(linear_samp, env_atlas(ed, 0.0), level(0.0)).xyz;
    float3 e1 = env_tex.sample(linear_samp, env_atlas(ed, 1.0), level(0.0)).xyz;
    mirrored = (e0 + (e1 - e0) * 0.25) * ambient.y;
}
// The reflections the half-size march found, as far as they are trusted:
// the light the fill before drew, its exposure and curve undone.
float4 bound = float4(water.bound);
if (bound.w > 0.5) {
    float4 ms = picture_tex.sample(picture_samp, duv, level(0.0));
    float3 lit = (ambient.w > 0.5 ? ms.xyz : untonemap(ms.xyz)) / max(exposure, 0.000001);
    mirrored = mirrored + (lit - mirrored) * ms.w;
}
// The sun: one tap of the nearest cascade holding the point, its glint,
// and what of it reaches the water.
float4 light_dir = float4(u.light_dir);
float3 l = light_dir.xyz;
float sun = light_dir.w;
float3 light = float4(u.light_color).xyz;
float shadow = 0.0;
if (sun > 0.0) {
    shadow = 1.0;
    float4 sp = float4(u.shadow_params);
    if (sp.x > 0.0) {
        int kc = 4;
        float3 sq = float3(0.0);
        for (int ca = 0; ca < 4; ++ca) {
            int kt = 3 - ca;
            float3 qt = cascade_point(float4(u.shadow[kt * 4]), float4(u.shadow[kt * 4 + 1]),
                float4(u.shadow[kt * 4 + 2]), p);
            if (in_cascade(qt)) {
                kc = kt;
                sq = qt;
            }
        }
        if (kc < 4) {
            float4 sa = float4(u.shadow_atlas);
            float e = sp.y;
            float tu = clamp((floor((sq.x * 0.5 + 0.5) / e) + 0.5) * e, 0.5 * e, 1.0 - 0.5 * e);
            float tv = clamp((floor((0.5 - sq.y * 0.5) / e) + 0.5) * e, 0.5 * e, 1.0 - 0.5 * e);
            float2 st = float2((float(kc & 1) + tu) * sa.x, (float(kc / 2) + tv) * sa.y);
            float reference = sq.z - float4(u.shadow[kc * 4 + 3]).x;
            float held_depth = unpack_depth(shadow_tex.sample(point_samp, st, level(0.0)));
            shadow = reference <= held_depth ? 1.0 : 1.0 - sp.x;
        }
    }
}
float nl = dot(n, l);
float glint = 0.0;
if (nl > 0.0 && sun > 0.0) {
    float a2 = min(0.0004 + 2.0 * lost, 1.0);
    float3 h = normalize(l + v);
    float nh = max(dot(n, h), 0.0);
    float vh = max(dot(v, h), 0.0);
    float fr = 0.02 + 0.98 * pow(1.0 - vh, 5.0);
    glint = ggx(nh, a2) * smith(nv, nl, a2) * M_PI_F * nl * fr * sun * shadow;
}
// The sky's irradiance on a level surface.
float3 sky = max(float4(u.sh[0]).xyz + float4(u.sh[1]).xyz - float4(u.sh[6]).xyz - float4(u.sh[8]).xyz,
    float3(0.0));
float3 reaching = light * (sun * max(l.y, 0.0) * shadow) + sky * ambient.x;
float3 scattered = (float3(1.0) - through) * scatter.xyz * reaching * (1.0 - foam);
float3 col = (mirrored * fresnel + light * glint + scattered * (1.0 - fresnel) + reaching * foam) * exposure;
if (ambient.w < 0.5) {
    col = tonemap(col);
}
col = col + (fog_color.xyz - col) * fog;
if (ambient.w > 0.5) {
    col = min(max(col, float3(0.0)), float3(60000.0));
} else {
    col = clamp(col, 0.0, 1.0);
}
return ",
            $open,
            "float4(col, 0.0)",
            $close,
            ";"
        )
    };
}

/// What the water lets through of what lies under it, into `filtered`.
macro_rules! scene_water_keep {
    () => {
        "\
float keep = (1.0 - fresnel) * (1.0 - foam) * (1.0 - fog);
float4 filtered = float4(through * keep, 1.0);
"
    };
}

const SCENE_WATER_FILTER_FRAGMENT_BODY: &str =
    concat!(scene_water_seen!(), scene_water_keep!(), "return filtered;");

const SCENE_WATER_FRAGMENT_BODY: &str = concat!(scene_water_seen!(), scene_water_light!("", ""));

const SCENE_WATER_LIT_FRAGMENT_BODY: &str = concat!(
    scene_water_seen!(),
    scene_water_keep!(),
    scene_water_light!("dual(", ", filtered)")
);

/// One round of the blades' integer hash, of `h`.
macro_rules! grass_mix {
    ($h:literal) => {
        concat!(
            $h,
            " = ",
            $h,
            " ^ (",
            $h,
            " >> 16u);\n",
            $h,
            " = ",
            $h,
            " * 2146121005u;\n",
            $h,
            " = ",
            $h,
            " ^ (",
            $h,
            " >> 15u);\n",
            $h,
            " = ",
            $h,
            " * 2221713035u;\n",
            $h,
            " = ",
            $h,
            " ^ (",
            $h,
            " >> 16u);\n"
        )
    };
}

/// The rows of a 3 × 3 grid of packed bytes, `q0` to `q2`, as values in
/// `[0, 1]` named `name0` to `name2`.
macro_rules! grass_unpack {
    ($name:literal, $q0:literal, $q1:literal, $q2:literal) => {
        concat!(
            "uint ",
            $name,
            "q0 = uint(",
            $q0,
            ");\n",
            "uint ",
            $name,
            "q1 = uint(",
            $q1,
            ");\n",
            "uint ",
            $name,
            "q2 = uint(",
            $q2,
            ");\n",
            "float3 ",
            $name,
            "0 = float3(float(",
            $name,
            "q0 & 255u), float((",
            $name,
            "q0 >> 8u) & 255u), float((",
            $name,
            "q0 >> 16u) & 255u)) / 255.0;\n",
            "float3 ",
            $name,
            "1 = float3(float(",
            $name,
            "q1 & 255u), float((",
            $name,
            "q1 >> 8u) & 255u), float((",
            $name,
            "q1 >> 16u) & 255u)) / 255.0;\n",
            "float3 ",
            $name,
            "2 = float3(float(",
            $name,
            "q2 & 255u), float((",
            $name,
            "q2 >> 8u) & 255u), float((",
            $name,
            "q2 >> 16u) & 255u)) / 255.0;\n",
        )
    };
}

/// A 3 × 3 grid's rows `name0` to `name2` at the blade, interpolated
/// across its quarters and morphed into its corners', as `name`.
macro_rules! grass_grid {
    ($name:literal) => {
        concat!(
            "float ",
            $name,
            "_fine = dot(wzf, float3(dot(wxf, ",
            $name,
            "0), dot(wxf, ",
            $name,
            "1), dot(wxf, ",
            $name,
            "2)));\n",
            "float ",
            $name,
            "_coarse = dot(wzc, float3(dot(wxc, ",
            $name,
            "0), dot(wxc, ",
            $name,
            "1), dot(wxc, ",
            $name,
            "2)));\n",
            "float ",
            $name,
            " = ",
            $name,
            "_fine + (",
            $name,
            "_coarse - ",
            $name,
            "_fine) * morph;\n",
        )
    };
}

const SCENE_GRASS_VERTEX_BODY: &str = concat!(
    "\
VertexIn v = verts[vid];
InstanceIn inst = instances[iid];
float3 lp = float3(v.position);
float4 r0 = float4(inst.row0);
float4 r1 = float4(inst.row1);
float4 r2 = float4(inst.row2);
float4 r3 = float4(inst.color);
float4 r4 = float4(inst.motion);
float4 shape = float4(grass.shape);
int level = int(r0.w);
int top = int(float4(grass.place).x);
float cell = r0.z / 16.0;
// Each level's cells offset by its share of the finest's offset, so a
// cell's coarser cell is its coordinates shifted.
int offset = int(4194304u >> uint(level));
uint gi = uint(int(floor(r0.x / cell + 0.5)) + int(lp.x) + offset);
uint gj = uint(int(floor(r0.y / cell + 0.5)) + int(lp.z) + offset);
// The coarsest level the cell lies on the grid of, whose hash it takes.
int coarser = max(top - level, 0);
uint bits = gi | gj;
int m = 0;
for (int k = 0; k < 8; ++k) {
    if (m == k && k < coarser && (bits & (1u << uint(k))) == 0u) {
        m = k + 1;
    }
}
uint ci = gi >> uint(m);
uint cj = gj >> uint(m);
uint h1 = ((ci * 2376512323u) ^ (cj * 3625334849u)) ^ (uint(level + m) * 3407524639u);
",
    grass_mix!("h1"),
    "uint h2 = h1 ^ 2654435769u;\n",
    grass_mix!("h2"),
    "uint h3 = h2 ^ 2654435769u;\n",
    grass_mix!("h3"),
    "\
float span = cell * float(1u << uint(m));
int off = int(4194304u >> uint(level + m));
float x = (float(int(ci) - off) + float(h1 & 65535u) / 65536.0) * span;
float z = (float(int(cj) - off) + float(h1 >> 16u) / 65536.0) * span;
float thin = 1.0 / float(1u << uint(2 * m));
float rank = thin * (0.25 + 0.75 * (float(h2 & 65535u) / 65536.0));
if (m == coarser) {
    rank = float(h2 & 65535u) / 65536.0 * thin;
}
float yaw = float((h2 >> 16u) & 255u) / 256.0 * 6.2831855;
float tall = float(h2 >> 24u) / 256.0;
float tint = float(h3 & 255u) / 256.0;
float lean = float((h3 >> 8u) & 255u) / 256.0;
float bloom = float((h3 >> 16u) & 65535u) / 65536.0;
float flutter = float((h1 ^ h3) >> 24u) / 256.0;
// The raster at the blade, morphed toward the next level's as the distance
// nears where that level takes over.
float3 eye = float4(u.camera).xyz;
float d = length(float2(x - eye.x, z - eye.z));
float near = shape.z;
float takes_over = near * float(1u << uint(level + 1));
float morph = 0.0;
if (level < top) {
    float mt = clamp((d - 0.7 * takes_over) / (takes_over - 0.7 * takes_over), 0.0, 1.0);
    morph = mt * mt * (3.0 - 2.0 * mt);
}
float gu = clamp((x - r0.x) / r0.z, 0.0, 1.0);
float gv = clamp((z - r0.y) / r0.z, 0.0, 1.0);
float fu = gu * 2.0;
float fv = gv * 2.0;
float3 wxf = float3(max(1.0 - fu, 0.0), 1.0 - abs(fu - 1.0), max(fu - 1.0, 0.0));
float3 wzf = float3(max(1.0 - fv, 0.0), 1.0 - abs(fv - 1.0), max(fv - 1.0, 0.0));
float3 wxc = float3(1.0 - gu, 0.0, gu);
float3 wzc = float3(1.0 - gv, 0.0, gv);
float3 ground0 = float3(r1.x, r1.y, r1.z);
float3 ground1 = float3(r1.w, r2.x, r2.y);
float3 ground2 = float3(r2.z, r2.w, r3.x);
",
    grass_grid!("ground"),
    grass_unpack!("cover", "r3.y", "r3.z", "r3.w"),
    grass_grid!("cover"),
    grass_unpack!("flowers", "r4.x", "r4.y", "r4.z"),
    grass_grid!("flowers"),
    "\
// Which blades this distance keeps, the rest shrunk away; all of it faded
// out toward the reach.
float rk = near * float(1u << uint(level)) / max(d, 0.001);
float keep = min(rk * rk, 1.0) * cover;
float reach = shape.w;
float grow = clamp((keep - rank) / max(0.25 * keep, 0.000001), 0.0, 1.0)
    * clamp((reach - d) / (0.2 * reach), 0.0, 1.0);
float flower = bloom < flowers ? 1.0 : 0.0;
float height = shape.x * (0.55 + 0.45 * tall) * (0.4 + 0.6 * cover) * grow * (1.0 + 0.25 * flower);
float width = shape.y * pow(max(d / near, 1.0), 0.75) * grow;
// The tip's offset across: its own lean, the wind, and what tramples it,
// at most nearly its height.
float sy = sin(yaw);
float cy = cos(yaw);
float bx = cy * lean * 0.35 * height;
float bz = sy * lean * 0.35 * height;
float4 wind0 = float4(u.wind[0]);
float4 wind1 = float4(u.wind[1]);
float gust = 0.6 + 0.4 * sin(wind0.w * (wind0.x * x + wind0.y * z) - wind1.x);
float sway = wind0.z * (gust + 0.15 * sin(wind1.y + flutter * 6.2831855));
bx = bx + wind0.x * sway * 0.8 * height;
bz = bz + wind0.y * sway * 0.8 * height;
for (int ti = 0; ti < 8; ++ti) {
    float4 s = float4(grass.trample[ti]);
    if (s.w > 0.0) {
        float3 off3 = float3(x, ground, z) - s.xyz;
        float push = clamp(1.0 - length(off3) / s.w, 0.0, 1.0);
        float sideways = max(length(float2(off3.x, off3.z)), 0.0001);
        bx = bx + off3.x / sideways * push * 3.0 * height;
        bz = bz + off3.z / sideways * push * 3.0 * height;
    }
}
float bent = length(float2(bx, bz));
if (bent > 0.98 * height) {
    float bk = 0.98 * height / bent;
    bx = bx * bk;
    bz = bz * bk;
}
float bent2 = length(float2(bx, bz));
float rise = sqrt(max(height * height - bent2 * bent2, 0.0025 * height * height));
// The vertex at its row along the blade, either side of it.
int kv = int(lp.y);
float t = kv >= 6 ? 1.0 : float(kv / 2) / 3.0;
float side = 0.0;
if (kv < 6) {
    side = kv - (kv / 2) * 2 == 0 ? -1.0 : 1.0;
}
float half_width = 0.5 * width * (1.0 - t);
if (flower > 0.5 && kv / 2 == 2) {
    half_width = 1.6 * width;
}
float3 across = float3(-sy, 0.0, cy);
float3 world = float3(x + bx * t * t + across.x * half_width * side, ground + rise * t,
    z + bz * t * t + across.z * half_width * side);
float3 along = float3(2.0 * bx * t, rise, 2.0 * bz * t);
float3 face = cross(across, along);
float fl = length(face);
float3 normal = float3(face.x + across.x * side * 0.4 * fl, face.y, face.z + across.z * side * 0.4 * fl);
VOut out;
out.position = float4(u.view_proj0) * world.x + float4(u.view_proj1) * world.y
    + float4(u.view_proj2) * world.z + float4(u.view_proj3);
out.world = world;
out.normal = normal;
out.blade = float4(t, flower, tint, 0.0);
return out;"
);

const SCENE_GRASS_FRAGMENT_BODY: &str = "\
float4 camera = float4(u.camera);
float3 eye = camera.xyz;
float3 p = in.world;
float3 to_eye = eye - p;
float dist = max(length(to_eye), 0.000001);
float3 v = to_eye / dist;
float3 n = normalize(in.normal);
if (dot(n, v) < 0.0) {
    n = -n;
}
// Lit as the sward is, more from above than its blade's face.
n = normalize(float3(n.x, n.y + 0.7, n.z));
float4 blade = in.blade;
float4 root = float4(grass.root);
float3 grown = root.xyz + (float4(grass.tip).xyz - root.xyz) * blade.x;
float3 albedo = grown + (float4(grass.dry).xyz - grown) * (blade.z * root.w);
if (blade.y > 0.5 && blade.x > 0.6) {
    albedo = float4(grass.flower).xyz;
}
float among = 0.35 + 0.65 * blade.x;
// The sun: one tap of the nearest cascade holding the point, on the
// blade's face wrapped, and through it from behind.
float4 light_dir = float4(u.light_dir);
float3 l = light_dir.xyz;
float sun = light_dir.w;
float4 light_color = float4(u.light_color);
float shadow = 0.0;
if (sun > 0.0) {
    shadow = 1.0;
    float4 sp = float4(u.shadow_params);
    if (sp.x > 0.0) {
        int kc = 4;
        float3 sq = float3(0.0);
        for (int ca = 0; ca < 4; ++ca) {
            int kt = 3 - ca;
            float3 qt = cascade_point(float4(u.shadow[kt * 4]), float4(u.shadow[kt * 4 + 1]),
                float4(u.shadow[kt * 4 + 2]), p);
            if (in_cascade(qt)) {
                kc = kt;
                sq = qt;
            }
        }
        if (kc < 4) {
            float4 sa = float4(u.shadow_atlas);
            float e = sp.y;
            float tu = clamp((floor((sq.x * 0.5 + 0.5) / e) + 0.5) * e, 0.5 * e, 1.0 - 0.5 * e);
            float tv = clamp((floor((0.5 - sq.y * 0.5) / e) + 0.5) * e, 0.5 * e, 1.0 - 0.5 * e);
            float2 st = float2((float(kc & 1) + tu) * sa.x, (float(kc / 2) + tv) * sa.y);
            float reference = sq.z - float4(u.shadow[kc * 4 + 3]).x;
            float held_depth = unpack_depth(shadow_tex.sample(point_samp, st, level(0.0)));
            shadow = reference <= held_depth ? 1.0 : 1.0 - sp.x;
        }
    }
}
float nl = dot(n, l);
float lit = max((nl + 0.3) / 1.3, 0.0) + max(-nl, 0.0) * float4(grass.tip).w;
// The point, spot and rectangle lights the cluster it is in lists, on the
// blade wrapped and through it as the sun is, unshadowed.
float3 local = float3(0.0);
float4 lparams = float4(u.light_params);
int listed_first = 0;
int listed_n = 0;
if (lparams.x > 0.0) {
    float4 seen_at = float4(u.cluster_proj0) * p.x + float4(u.cluster_proj1) * p.y
        + float4(u.cluster_proj2) * p.z + float4(u.cluster_proj3);
    float2 at = clamp(seen_at.xy / max(seen_at.w, 0.0001) * 0.5 + float2(0.5), float2(0.0), float2(0.9999));
    float4 axis = float4(u.cluster);
    float depth = dot(axis.xyz, p) + axis.w;
    float slice = clamp(floor(log2(max(depth, 0.0001)) * lparams.y + lparams.z), 0.0, 23.0);
    int cluster = (int(slice) * 9 + int(at.y * 9.0)) * 16 + int(at.x * 16.0);
    float4 header = light_tex.sample(point_samp, light_map_uv(4096 + cluster / 4, lparams.w),
        level(0.0));
    int hc = cluster & 3;
    float hd = hc == 0 ? header.x : (hc == 1 ? header.y : (hc == 2 ? header.z : header.w));
    float hf = floor(hd * (1.0 / 256.0));
    listed_first = int(hf);
    listed_n = int(hd - hf * 256.0);
}
float4 et = float4(0.0);
for (int k = 0; k < listed_n; ++k) {
    int entry = listed_first + k;
    if (k == 0 || (entry & 7) == 0) {
        et = light_tex.sample(point_samp, light_map_uv(6144 + entry / 8, lparams.w),
            level(0.0));
    }
    int ec = (entry / 2) & 3;
    float pair = ec == 0 ? et.x : (ec == 1 ? et.y : (ec == 2 ? et.z : et.w));
    float even = floor(pair * (1.0 / 1024.0));
    int li = (entry & 1) == 0 ? int(even) : int(pair - even * 1024.0);
    float4 lp = light_tex.sample(point_samp, light_map_uv(li * 4, lparams.w),
        level(0.0));
    float3 to = lp.xyz - p;
    float d2 = max(dot(to, to), 0.0001);
    if (d2 < lp.w * lp.w) {
        float4 lc = light_tex.sample(point_samp, light_map_uv(li * 4 + 1, lparams.w),
            level(0.0));
        if (lc.w < -2.5) {
            float4 ra = light_tex.sample(point_samp, light_map_uv(li * 4 + 2, lparams.w),
                level(0.0));
            float4 rb = light_tex.sample(point_samp, light_map_uv(li * 4 + 3, lparams.w),
                level(0.0));
            local = local + rect_lit(p, n, v, lp.xyz, lp.w, ra.xyz, rb.xyz, float3(0.0), 0.0, float3(1.0), 1.0,
                max(dot(n, v), 0.0)) * lc.xyz;
        } else {
            float3 ll = to * (1.0 / sqrt(d2));
            float q = d2 / (lp.w * lp.w);
            float window = clamp(1.0 - q * q, 0.0, 1.0);
            float falloff = window * window / max(d2, 0.01);
            float cone = 1.0;
            if (lc.w > -1.5) {
                float4 ld = light_tex.sample(point_samp, light_map_uv(li * 4 + 2, lparams.w),
                    level(0.0));
                float ct = clamp((0.0 - dot(ll, ld.xyz) - lc.w) / max(ld.w - lc.w, 0.0001), 0.0, 1.0);
                cone = ct * ct;
            }
            float ln = dot(n, ll);
            float wl = max((ln + 0.3) / 1.3, 0.0) + max(-ln, 0.0) * float4(grass.tip).w;
            local = local + lc.xyz * (falloff * cone * wl);
        }
    }
}
float4 ambient = float4(u.ambient);
// The sky's irradiance from above.
float3 sky = max(float4(u.sh[0]).xyz + float4(u.sh[1]).xyz - float4(u.sh[6]).xyz - float4(u.sh[8]).xyz,
    float3(0.0));
float exposure = camera.w;
float3 col = albedo * (light_color.xyz * (sun * shadow * lit) + sky * ambient.x * among + local) * exposure;
if (ambient.w < 0.5) {
    col = tonemap(col);
}
float4 fog_color = float4(u.fog);
float fog_start = ambient.z;
float fog_k = light_color.w;
float fog_through = max(dist - fog_start, 0.0);
float fog_depth = fog_color.w * fog_through;
if (fog_k > 0.0 && fog_through > 0.0) {
    float fog_y0 = eye.y + (p.y - eye.y) * (min(fog_start, dist) / max(dist, 1e-6));
    float fog_a = fog_k * (p.y - fog_y0);
    float fog_shape = 1.0 - 0.5 * fog_a;
    if (abs(fog_a) >= 1e-4) {
        fog_shape = (1.0 - exp(-fog_a)) / fog_a;
    }
    fog_depth = fog_depth * exp(min(-fog_k * (fog_y0 - float4(u.motion).y), 80.0)) * fog_shape;
}
float fog = 1.0 - exp(-fog_depth);
col = col + (fog_color.xyz - col) * fog;
if (ambient.w > 0.5) {
    col = min(max(col, float3(0.0)), float3(60000.0));
} else {
    col = clamp(col, 0.0, 1.0);
}
return float4(col, 1.0);";

/// The grass and water depth programs' fragment: the `1 - z` of its point
/// under the frame's view, in 24 bits as `pack_depth` holds it.
const SCENE_WORLD_DEPTH_FRAGMENT_BODY: &str = "\
float4 clip = float4(u.view_proj0) * in.world.x + float4(u.view_proj1) * in.world.y
    + float4(u.view_proj2) * in.world.z + float4(u.view_proj3);
float d = floor(clamp(1.0 - clip.z / clip.w, 0.0, 1.0) * 16777215.0);
float hi = floor(d * (1.0 / 65536.0));
float rest = d - hi * 65536.0;
float mid = floor(rest * (1.0 / 256.0));
float lo = rest - mid * 256.0;
return float4(hi, mid, lo, 255.0) / 255.0;";

/// One round of the particles' integer hash, on `$h`.
macro_rules! particle_mix {
    ($h:literal) => {
        concat!(
            $h,
            " = ",
            $h,
            " ^ (",
            $h,
            " >> 16u);\n",
            $h,
            " = ",
            $h,
            " * 2146121005u;\n",
            $h,
            " = ",
            $h,
            " ^ (",
            $h,
            " >> 15u);\n",
            $h,
            " = ",
            $h,
            " * 2221713035u;\n",
            $h,
            " = ",
            $h,
            " ^ (",
            $h,
            " >> 16u);\n",
        )
    };
}

/// The particle's random number `$k` into `$name`, from its hash `h`.
macro_rules! particle_random {
    ($name:literal, $k:literal) => {
        concat!(
            "uint ",
            $name,
            "_h = h + ",
            $k,
            "u * 2654435769u;\n",
            $name,
            "_h = ",
            $name,
            "_h ^ (",
            $name,
            "_h >> 16u);\n",
            $name,
            "_h = ",
            $name,
            "_h * 2146121005u;\n",
            $name,
            "_h = ",
            $name,
            "_h ^ (",
            $name,
            "_h >> 15u);\n",
            $name,
            "_h = ",
            $name,
            "_h * 2221713035u;\n",
            $name,
            "_h = ",
            $name,
            "_h ^ (",
            $name,
            "_h >> 16u);\n",
            "float ",
            $name,
            " = float(",
            $name,
            "_h >> 8u) / 16777216.0;\n",
        )
    };
}

const SCENE_PARTICLE_VERTEX_BODY: &str = concat!(
    "\
VertexIn v = verts[vid];
InstanceIn inst = instances[iid];
float3 lp = float3(v.position);
float4 r0 = float4(inst.row0);
float4 r1 = float4(inst.row1);
float4 r2 = float4(inst.row2);
float4 em = float4(particles.emit);
float4 pl = float4(particles.life);
float time = r2.x;
uint i = uint(r2.y) + uint(lp.z);
uint count = uint(em.y);
VOut out;
out.position = float4(2.0, 2.0, 0.5, 1.0);
out.world = float3(0.0);
out.corner = float2(0.0);
out.right = float3(1.0, 0.0, 0.0);
out.life = float4(0.0);
out.tint = float4(inst.color);
if (i >= count) {
    return out;
}
float age = time;
uint cycle = 0u;
if (em.z <= 0.5) {
    float since = time - float(i) / em.x;
    float period = float(count) / em.x;
    float m = floor(since / period);
    age = since - m * period;
    if (since < 0.0 || time - age > float4(inst.motion).w) {
        return out;
    }
    cycle = uint(m);
}
uint h = ((i * 2654435761u) ^ (cycle * 2246822519u)) ^ (uint(r2.z) * 3266489917u);
",
    particle_mix!("h"),
    particle_random!("rnd0", "0"),
    particle_random!("rnd1", "1"),
    particle_random!("rnd2", "2"),
    particle_random!("rnd3", "3"),
    particle_random!("rnd4", "4"),
    particle_random!("rnd5", "5"),
    particle_random!("rnd6", "6"),
    particle_random!("rnd7", "7"),
    "\
float life = pl.x * (1.0 - pl.y * rnd0);
if (age < 0.0 || age >= life) {
    return out;
}
float t = age / life;
// Its launch, in the cone about the axis.
float3 axis = r0.xyz;
float3 a = float3(0.0, 1.0, 0.0);
if (length(axis) > 0.000001) {
    a = normalize(axis);
}
float3 side = float3(1.0, 0.0, 0.0);
if (abs(a.y) < 0.99) {
    side = float3(0.0, 1.0, 0.0);
}
float3 b = normalize(cross(a, side));
float3 c = cross(a, b);
float4 launch = float4(particles.launch);
float cos_t = 1.0 - (1.0 - cos(launch.z)) * rnd1;
float sin_t = sqrt(max(1.0 - cos_t * cos_t, 0.0));
float phi = 6.2831855 * rnd2;
float3 dir = a * cos_t + (b * cos(phi) + c * sin(phi)) * sin_t;
float3 v0 = dir * (launch.x * (1.0 - launch.y * rnd3));
// Where it is: gravity, and a drag toward the wind's speed.
float4 forces = float4(particles.forces);
float3 g = float3(0.0, -forces.x, 0.0);
float4 wind = float4(u.wind[0]);
float3 w = float3(wind.x, 0.0, wind.y) * (wind.z * forces.z * 6.0);
float3 origin = float3(r0.w, r1.w, r2.w);
float3 from = origin - r1.xyz * age;
float drag = forces.y;
float3 pos = from + v0 * age + g * (0.5 * age * age);
float3 vel = v0 + g * age;
if (drag > 0.0001) {
    float e = exp(-drag * age);
    float3 term = g * (1.0 / drag) + w;
    pos = from + term * age + (v0 - term) * ((1.0 - e) / drag);
    vel = term + (v0 - term) * e;
}
float4 sz = float4(particles.size);
float size = (sz.x + (sz.y - sz.x) * t) * (1.0 - sz.z * rnd4);
// It faces the eye.
float3 eye = float4(u.camera).xyz;
float3 to = eye - pos;
float3 to_eye = float3(0.0, 0.0, 1.0);
if (length(to) > 0.000001) {
    to_eye = normalize(to);
}
float3 across = cross(float3(0.0, 1.0, 0.0), to_eye);
float3 right0 = float3(1.0, 0.0, 0.0);
if (length(across) > 0.0001) {
    right0 = normalize(across);
}
float3 up0 = cross(to_eye, right0);
// At least so many pixels across, fainter.
float4 c0 = float4(u.view_proj0) * pos.x + float4(u.view_proj1) * pos.y
    + float4(u.view_proj2) * pos.z + float4(u.view_proj3);
if (c0.w <= 0.000001) {
    return out;
}
float3 top = pos + up0 * size;
float4 c1 = float4(u.view_proj0) * top.x + float4(u.view_proj1) * top.y
    + float4(u.view_proj2) * top.z + float4(u.view_proj3);
float shown = 1.0;
if (c1.w > 0.000001) {
    float pixels = abs(c1.y / c1.w - c0.y / c0.w) * 0.5 / float4(u.occlusion).z;
    if (pixels < 1.5 && pixels > 0.0) {
        float k = 1.5 / pixels;
        size = size * k;
        shown = 1.0 / (k * k);
    }
}
// Stretched along its motion across the view, or turning.
float3 across_view = vel - to_eye * dot(vel, to_eye);
float moving = length(across_view);
float3 right = right0;
float3 up = up0;
float tall = size;
if (sz.w > 0.0 && moving > 0.0001) {
    up = across_view / moving;
    right = cross(up, to_eye);
    tall = size + sz.w * moving;
} else {
    float turn = rnd6 < 0.5 ? -1.0 : 1.0;
    float angle = 6.2831855 * rnd5 + launch.w * age * turn;
    float sa = sin(angle);
    float ka = cos(angle);
    right = right0 * ka + up0 * sa;
    up = up0 * ka - right0 * sa;
}
float3 world = pos + right * (lp.x * size) + up * (lp.y * tall);
// Its flipbook frame: over its life, or looped at a rate from a random one.
float4 fb = float4(particles.flipbook);
float frame_at = t * max(fb.z - 1.0, 0.0);
if (fb.w > 0.0) {
    float fx = age * fb.w + floor(rnd7 * fb.z);
    float fy = max(fb.z, 1.0);
    frame_at = fx - floor(fx / fy) * fy;
}
// Faded in and out.
float rise = 1.0;
if (pl.z > 0.0) {
    rise = min(t / pl.z, 1.0);
}
float fall = 1.0;
if (pl.w > 0.0) {
    fall = min((1.0 - t) / pl.w, 1.0);
}
out.position = float4(u.view_proj0) * world.x + float4(u.view_proj1) * world.y
    + float4(u.view_proj2) * world.z + float4(u.view_proj3);
out.world = world;
out.corner = float2((lp.x + 1.0) * 0.5, (1.0 - lp.y) * 0.5);
out.right = right;
out.life = float4(t, frame_at, shown * min(rise, fall), 0.0);
return out;"
);

const SCENE_PARTICLE_FRAGMENT_BODY: &str = "\
float4 life = in.life;
float2 q = float2(in.corner.x * 2.0 - 1.0, 1.0 - in.corner.y * 2.0);
float r2 = q.x * q.x + q.y * q.y;
float4 fb = float4(particles.flipbook);
float s0 = clamp(1.0 - r2, 0.0, 1.0);
float4 texel = float4(1.0, 1.0, 1.0, s0 * s0);
if (fb.x > 0.0) {
    float f0 = floor(life.y);
    float blend = life.y - f0;
    float f1 = min(f0 + 1.0, max(fb.z - 1.0, 0.0));
    if (fb.w > 0.0) {
        float fn = f0 + 1.0;
        float fm = max(fb.z, 1.0);
        f1 = fn - floor(fn / fm) * fm;
    }
    float col0 = f0 - floor(f0 / fb.x) * fb.x;
    float col1 = f1 - floor(f1 / fb.x) * fb.x;
    float2 uv0 = float2((col0 + in.corner.x) / fb.x, (floor(f0 / fb.x) + in.corner.y) / fb.y);
    float2 uv1 = float2((col1 + in.corner.x) / fb.x, (floor(f1 / fb.x) + in.corner.y) / fb.y);
    float4 ta = flip_tex.sample(flip_samp, uv0, level(0.0));
    float4 tb = flip_tex.sample(flip_samp, uv1, level(0.0));
    texel = ta + (tb - ta) * blend;
}
float4 tint = in.tint;
float tint_a = tint.w;
if (tint_a <= 0.0) {
    discard_fragment();
    return float4(0.0);
}
float4 birth = float4(particles.birth);
float4 color = birth + (float4(particles.death) - birth) * life.x;
float alpha = color.w * texel.w * life.z * tint_a;
float4 camera = float4(u.camera);
float3 eye = camera.xyz;
float3 to = eye - in.world;
float dist = max(length(to), 0.000001);
float3 to_eye = to / dist;
float4 look = float4(particles.look);
if (look.z > 0.0) {
    float2 texel_size = float4(u.occlusion).yz;
    float2 here = in.position.xy * texel_size;
    float held = 1.0 - unpack_depth(depth_tex.sample(linear_samp,
        (floor(here / texel_size) + float2(0.5)) * texel_size, level(0.0)));
    float4 ce = float4(u.view_proj0) * eye.x + float4(u.view_proj1) * eye.y
        + float4(u.view_proj2) * eye.z + float4(u.view_proj3);
    float3 ahead = eye - to_eye;
    float4 vd = float4(u.view_proj0) * ahead.x + float4(u.view_proj1) * ahead.y
        + float4(u.view_proj2) * ahead.z + float4(u.view_proj3) - ce;
    float den = vd.z - held * vd.w;
    if (held > 0.0000001 && abs(den) > 1e-12) {
        float behind = (held * ce.w - ce.z) / den;
        alpha = alpha * clamp((behind - dist) / look.z, 0.0, 1.0);
    }
}
if (alpha <= 0.0) {
    discard_fragment();
    return float4(0.0);
}
float3 rgb = color.xyz * texel.xyz * (tint.xyz / tint_a) * look.x;
if (look.y > 0.0) {
    float3 right = normalize(in.right);
    float3 up = cross(to_eye, right);
    float z = sqrt(max(1.0 - r2, 0.0));
    float3 n = normalize(right * q.x + up * q.y + to_eye * z);
    float4 light_dir = float4(u.light_dir);
    float3 l = light_dir.xyz;
    float sun = light_dir.w;
    float shadow = 0.0;
    if (sun > 0.0) {
        shadow = 1.0;
        float4 sp = float4(u.shadow_params);
        if (sp.x > 0.0) {
            int kc = 4;
            float3 sq = float3(0.0);
            for (int ca = 0; ca < 4; ++ca) {
                int kt = 3 - ca;
                float3 qt = cascade_point(float4(u.shadow[kt * 4]), float4(u.shadow[kt * 4 + 1]),
                    float4(u.shadow[kt * 4 + 2]), in.world);
                if (in_cascade(qt)) {
                    kc = kt;
                    sq = qt;
                }
            }
            if (kc < 4) {
                float4 sa = float4(u.shadow_atlas);
                float e = sp.y;
                float tu = clamp((floor((sq.x * 0.5 + 0.5) / e) + 0.5) * e, 0.5 * e, 1.0 - 0.5 * e);
                float tv = clamp((floor((0.5 - sq.y * 0.5) / e) + 0.5) * e, 0.5 * e, 1.0 - 0.5 * e);
                float2 st = float2((float(kc & 1) + tu) * sa.x, (float(kc / 2) + tv) * sa.y);
                float reference = sq.z - float4(u.shadow[kc * 4 + 3]).x;
                float held_depth = unpack_depth(shadow_tex.sample(point_samp, st, level(0.0)));
                shadow = reference <= held_depth ? 1.0 : 1.0 - sp.x;
            }
        }
    }
    float wrap = max((dot(n, l) + 0.5) / 1.5, 0.0);
    float3 sky = float4(u.sh[0]).xyz + float4(u.sh[1]).xyz * n.y + float4(u.sh[2]).xyz * n.z
        + float4(u.sh[3]).xyz * n.x + float4(u.sh[4]).xyz * (n.x * n.y)
        + float4(u.sh[5]).xyz * (n.y * n.z) + float4(u.sh[6]).xyz * (3.0 * n.z * n.z - 1.0)
        + float4(u.sh[7]).xyz * (n.x * n.z) + float4(u.sh[8]).xyz * (n.x * n.x - n.y * n.y);
    sky = max(sky, float3(0.0));
    float4 ambient = float4(u.ambient);
    float3 light = float4(u.light_color).xyz * (sun * shadow * wrap) + sky * ambient.x;
    rgb = rgb * (float3(1.0 - look.y) + light * look.y);
}
float4 ambient = float4(u.ambient);
float3 exposed = rgb * camera.w;
float3 col = exposed;
if (ambient.w < 0.5) {
    // A picture that cannot hold past white spends a glow's excess on its
    // coverage, so a small bright spark keeps its light.
    col = tonemap(col);
    float peak = max(max(exposed.x, exposed.y), exposed.z);
    float held_peak = max(max(col.x, col.y), col.z);
    if (peak > held_peak && held_peak > 1e-4) {
        alpha = min(alpha * peak / held_peak, 1.0);
    }
}
float4 light_color = float4(u.light_color);
float4 fog_color = float4(u.fog);
float fog_start = ambient.z;
float fog_k = light_color.w;
float fog_through = max(dist - fog_start, 0.0);
float fog_depth = fog_color.w * fog_through;
if (fog_k > 0.0 && fog_through > 0.0) {
    float fog_y0 = eye.y + (in.world.y - eye.y) * (min(fog_start, dist) / max(dist, 1e-6));
    float fog_a = fog_k * (in.world.y - fog_y0);
    float fog_shape = 1.0 - 0.5 * fog_a;
    if (abs(fog_a) >= 1e-4) {
        fog_shape = (1.0 - exp(-fog_a)) / fog_a;
    }
    fog_depth = fog_depth * exp(min(-fog_k * (fog_y0 - float4(u.motion).y), 80.0)) * fog_shape;
}
float fog = 1.0 - exp(-fog_depth);
if (fog_color.w <= 0.0 || fog_through <= 0.0) {
    fog = 0.0;
}
col = col + (fog_color.xyz - col) * fog;
if (ambient.w > 0.5) {
    col = min(max(col, float3(0.0)), float3(60000.0));
} else {
    col = clamp(col, 0.0, 1.0);
}
return float4(col * alpha, alpha * (1.0 - look.w));";

const SCENE_LINE_VERTEX_BODY: &str = "\
VertexIn v = verts[vid];
InstanceIn inst = instances[iid];
float2 corner = float3(v.position).xy;
float4 r0 = float4(inst.row0);
float4 r1 = float4(inst.row1);
float4 r2 = float4(inst.row2);
float2 texel = float4(u.occlusion).yz;
float2 size = float2(1.0) / texel;
VOut out;
out.position = float4(2.0, 2.0, 0.5, 1.0);
out.local = float2(0.0);
out.shape = float2(0.0, 1000000.0);
out.tint = float4(inst.color);
float kind = r2.w;
float2 anchor = r2.xy;
float2 pa = anchor + r0.xy;
float2 pb = anchor + r1.xy;
float za = 0.0;
float zb = 0.0;
if (kind > 1.5) {
    // A quad: its corner, wholly covered.
    float2 q = r1.zw;
    if (corner.y < 0.0) {
        q = corner.x < 0.0 ? r0.xy : r0.zw;
    } else if (corner.x > 0.0) {
        q = r1.xy;
    }
    float2 at = anchor + q;
    out.position = float4(at.x * texel.x * 2.0 - 1.0, 1.0 - at.y * texel.y * 2.0, 0.0, 1.0);
    return out;
}
if (kind < 0.5) {
    float3 eye = float4(u.camera).xyz;
    float3 a = r0.xyz + (eye - r0.xyz) * 0.001;
    float3 b = r1.xyz + (eye - r1.xyz) * 0.001;
    float4 ca = float4(u.view_proj0) * a.x + float4(u.view_proj1) * a.y
        + float4(u.view_proj2) * a.z + float4(u.view_proj3);
    float4 cb = float4(u.view_proj0) * b.x + float4(u.view_proj1) * b.y
        + float4(u.view_proj2) * b.z + float4(u.view_proj3);
    if (ca.w < 0.0001 && cb.w < 0.0001) {
        return out;
    }
    // An end behind the eye cut to where the segment passes it.
    if (ca.w < 0.0001) {
        ca = ca + (cb - ca) * ((0.0001 - ca.w) / (cb.w - ca.w));
    } else if (cb.w < 0.0001) {
        cb = cb + (ca - cb) * ((0.0001 - cb.w) / (ca.w - cb.w));
    }
    pa = float2((ca.x / ca.w * 0.5 + 0.5) * size.x, (0.5 - ca.y / ca.w * 0.5) * size.y);
    pb = float2((cb.x / cb.w * 0.5 + 0.5) * size.x, (0.5 - cb.y / cb.w * 0.5) * size.y);
    za = ca.z / ca.w;
    zb = cb.z / cb.w;
}
float2 d = pb - pa;
float len = length(d);
float2 dir = float2(1.0, 0.0);
if (len > 0.0001) {
    dir = d / len;
}
float2 across = float2(-dir.y, dir.x);
float r = r0.w * 0.5;
float reach = r + 1.0;
float half_len = len * 0.5;
float s = corner.x * (half_len + reach);
float t = corner.y * reach;
float2 p = (pa + pb) * 0.5 + dir * s + across * t;
float z = corner.x < 0.0 ? za : zb;
out.position = float4(p.x * texel.x * 2.0 - 1.0, 1.0 - p.y * texel.y * 2.0, z, 1.0);
out.local = float2(s, t);
out.shape = float2(half_len, r);
return out;";

const SCENE_LINE_FRAGMENT_BODY: &str = "\
float2 q = in.local;
float2 shape = in.shape;
float along = max(abs(q.x) - shape.x, 0.0);
float d = length(float2(along, q.y));
float thin = min(shape.y * 2.0, 1.0);
float r = max(shape.y, 0.5);
float cover = clamp(r + 0.5 - d, 0.0, 1.0) * thin;
float4 tint = in.tint;
float a = tint.w * cover;
if (a <= 0.0) {
    discard_fragment();
    return float4(0.0);
}
float3 c = tint.xyz / tint.w;
if (float4(u.ambient).w > 0.5) {
    c = untonemap(c);
}
return float4(c * a, a);";

/// The splat program's vertex body up to its varyings past the position
/// and the point in its deviations: as
/// `viso_gpu_abi::scene::splat_vertex_above` places it, drawn where its
/// alpha is at least `$least`.
macro_rules! scene_splat_vertex_head {
    ($least:literal) => {
        concat!("\
VertexIn v = verts[vid];
InstanceIn inst = instances[iid];
float2 corner = float3(v.position).xy;
float4 i0 = float4(inst.row0);
float4 i1 = float4(inst.row1);
float4 i2 = float4(inst.row2);
float4 tint = float4(splats.tint);
VOut out;
out.position = float4(2.0, 2.0, 0.5, 1.0);
out.local = float2(0.0);
out.tint = float4(0.0);
float opacity = i0.w * tint.w;
if (opacity < ", $least, ") {
    return out;
}
float4 r0 = float4(splats.row0);
float4 r1 = float4(splats.row1);
float4 r2 = float4(splats.row2);
float3 p = i0.xyz;
float3 world = float3(dot(r0.xyz, p) + r0.w, dot(r1.xyz, p) + r1.w, dot(r2.xyz, p) + r2.w);
float4 vp0 = float4(u.view_proj0);
float4 vp1 = float4(u.view_proj1);
float4 vp2 = float4(u.view_proj2);
float4 c = vp0 * world.x + vp1 * world.y + vp2 * world.z + float4(u.view_proj3);
if (c.w < 0.0001) {
    return out;
}
float2 ndc = c.xy / c.w;
// The projection's derivative at the centre, in pixels (up the target),
// carried back through the cloud's affine.
float2 size = float2(1.0) / float4(u.occlusion).yz;
float kx = size.x * 0.5 / c.w;
float ky = size.y * 0.5 / c.w;
float3 jx = float3(vp0.x - ndc.x * vp0.w, vp1.x - ndc.x * vp1.w, vp2.x - ndc.x * vp2.w) * kx;
float3 jy = float3(vp0.y - ndc.y * vp0.w, vp1.y - ndc.y * vp1.w, vp2.y - ndc.y * vp2.w) * ky;
float3 gx = r0.xyz * jx.x + r1.xyz * jx.y + r2.xyz * jx.z;
float3 gy = r0.xyz * jy.x + r1.xyz * jy.y + r2.xyz * jy.z;
// The covariance's rows.
float3 c0 = i1.xyz;
float3 c1 = float3(i1.y, i1.w, i2.x);
float3 c2 = float3(i1.z, i2.x, i2.y);
float3 sx = float3(dot(c0, gx), dot(c1, gx), dot(c2, gx));
float fa = dot(gx, sx) + 0.3;
float fb = dot(gy, sx);
float3 sy = float3(dot(c0, gy), dot(c1, gy), dot(c2, gy));
float fd = dot(gy, sy) + 0.3;
// Its ellipse's axes: the footprint's eigenvectors.
float mid = 0.5 * (fa + fd);
float rad = sqrt(0.25 * (fa - fd) * (fa - fd) + fb * fb);
float l1 = mid + rad;
float l2 = max(mid - rad, 0.01);
float2 dir = fa >= fd ? float2(1.0, 0.0) : float2(0.0, 1.0);
if (abs(fb) > 0.000000001) {
    dir = normalize(float2(fb, l1 - fa));
}
float reach = min(3.0, sqrt(2.0 * log2(opacity / ", $least, ") * 0.6931472));
float s1 = sqrt(l1);
float s2 = sqrt(l2);
float e1 = min(s1 * reach, 1024.0);
float e2 = min(s2 * reach, 1024.0);
if (abs(ndc.x) - e1 * 2.0 / size.x > 1.0 || abs(ndc.y) - e1 * 2.0 / size.y > 1.0) {
    return out;
}
float cx = corner.x;
float cy = corner.y;
float2 off = float2(dir.x * cx * e1 - dir.y * cy * e2, dir.y * cx * e1 + dir.x * cy * e2);
out.position = float4(ndc.x + off.x * 2.0 / size.x, ndc.y + off.y * 2.0 / size.y, c.z / c.w, 1.0);
out.local = float2(cx * e1 / s1, cy * e2 / s2);
")
    };
}

const SCENE_SPLAT_VERTEX_BODY: &str = concat!(
    scene_splat_vertex_head!("0.003921569"),
    "\
float4 color = float4(inst.color);
out.tint = float4(color.x * tint.x, color.y * tint.y, color.z * tint.z, opacity);
return out;"
);

/// The splat depth program's vertex body: the splat program's, its tint
/// its centre's clip depth, its `viso_gpu_abi::scene::splat_seed` and its
/// opacity.
const SCENE_SPLAT_DEPTH_VERTEX_BODY: &str = concat!(
    scene_splat_vertex_head!("0.03125"),
    "\
float seed_h = dot(p, float3(12.9898, 78.233, 37.719));
out.tint = float4(c.z / c.w, floor((seed_h - floor(seed_h)) * 16.0), 0.0, opacity);
return out;"
);

/// The splat depth program's fragment, as
/// `viso_gpu_abi::scene::shade_splat_depth` computes it: kept where the
/// splat's alpha passes the 4 x 4 ordered threshold at its pixel, offset
/// by its seed; 24 bits of its centre's depth.
const SCENE_SPLAT_DEPTH_FRAGMENT_BODY: &str = "\
float2 q = in.local;
float4 tint = in.tint;
float a = min(tint.w * exp(-0.5 * dot(q, q)), 1.0);
uint dx = uint(in.position.x) & 3u;
uint dy = uint(in.position.y) & 3u;
uint dk = dx ^ dy;
uint order = ((dk & 1u) << 3u) | ((dy & 1u) << 2u) | (((dk >> 1u) & 1u) << 1u) | ((dy >> 1u) & 1u);
uint seed = uint(floor(tint.y + 0.5));
float threshold = float((order + seed) & 15u);
if (a <= (threshold + 0.5) / 16.0) {
    discard_fragment();
    return float4(0.0);
}
float d = floor(clamp(1.0 - tint.x, 0.0, 1.0) * 16777215.0);
float hi = floor(d * (1.0 / 65536.0));
float rest = d - hi * 65536.0;
float mid = floor(rest * (1.0 / 256.0));
float lo = rest - mid * 256.0;
return float4(hi, mid, lo, 255.0) / 255.0;";

const SCENE_SPLAT_FRAGMENT_BODY: &str = "\
float2 q = in.local;
float4 tint = in.tint;
float a = min(tint.w * exp(-0.5 * dot(q, q)), 1.0);
if (a < 0.003921569) {
    discard_fragment();
    return float4(0.0);
}
float3 c = tint.xyz;
if (float4(u.ambient).w > 0.5) {
    c = untonemap(c);
}
return float4(c * a, a);";

const SCENE_DECAL_VERTEX_BODY: &str = "\
VertexIn v = verts[vid];
InstanceIn inst = instances[iid];
float3 p = float3(v.position);
float4 r0 = float4(inst.row0);
float4 r1 = float4(inst.row1);
float4 r2 = float4(inst.row2);
float3 world = float3(dot(r0.xyz, p) + r0.w, dot(r1.xyz, p) + r1.w, dot(r2.xyz, p) + r2.w);
// The world-to-box affine: the cofactors' transpose over the determinant.
float3 a = r0.xyz;
float3 b = r1.xyz;
float3 c = r2.xyz;
float3 tr = float3(r0.w, r1.w, r2.w);
float3 c0 = cross(b, c);
float3 c1 = cross(c, a);
float3 c2 = cross(a, b);
float det = dot(a, c0);
VOut out;
out.inv0 = float4(0.0, 0.0, 0.0, 2.0);
out.inv1 = float4(0.0, 0.0, 0.0, 2.0);
out.inv2 = float4(0.0, 0.0, 0.0, 2.0);
if (abs(det) >= 1e-12) {
    float k = 1.0 / det;
    float3 i0 = float3(c0.x, c1.x, c2.x) * k;
    float3 i1 = float3(c0.y, c1.y, c2.y) * k;
    float3 i2 = float3(c0.z, c1.z, c2.z) * k;
    out.inv0 = float4(i0, -dot(i0, tr));
    out.inv1 = float4(i1, -dot(i1, tr));
    out.inv2 = float4(i2, -dot(i2, tr));
}
out.position = float4(u.view_proj0) * world.x + float4(u.view_proj1) * world.y
    + float4(u.view_proj2) * world.z + float4(u.view_proj3);
out.world = world;
out.tint = float4(inst.color);
return out;";

const SCENE_DECAL_FRAGMENT_BODY: &str = "\
float4 camera = float4(u.camera);
float3 eye = camera.xyz;
float2 texel = float4(u.occlusion).yz;
float2 here = in.position.xy * texel;
float held = 1.0 - unpack_depth(reflect_tex.sample(linear_samp, (floor(here / texel) + float2(0.5)) * texel,
    level(0.0)));
float3 dir = normalize(in.world - eye);
float4 ce = float4(u.view_proj0) * eye.x + float4(u.view_proj1) * eye.y
    + float4(u.view_proj2) * eye.z + float4(u.view_proj3);
float3 ahead = eye + dir;
float4 vd = float4(u.view_proj0) * ahead.x + float4(u.view_proj1) * ahead.y
    + float4(u.view_proj2) * ahead.z + float4(u.view_proj3) - ce;
float den = vd.z - held * vd.w;
float found = 0.0;
float t = 0.0;
if (held > 0.0000001 && abs(den) > 1e-12) {
    found = 1.0;
    t = (held * ce.w - ce.z) / den;
}
float3 p = eye + dir * t;
float4 inv0 = in.inv0;
float4 inv1 = in.inv1;
float4 inv2 = in.inv2;
float3 local = float3(dot(inv0.xyz, p) + inv0.w, dot(inv1.xyz, p) + inv1.w, dot(inv2.xyz, p) + inv2.w);
float2 uv = float2(local.x * 0.5 + 0.5, 0.5 - local.z * 0.5);
// The surface and the picture at the pixels beside, before any is dropped.
float3 p_dx = dfdx(p);
float3 p_dy = dfdy(p);
float2 uv_dx = dfdx(uv);
float2 uv_dy = dfdy(uv);
if (found < 0.5 || abs(local.x) > 1.0 || abs(local.y) > 1.0 || abs(local.z) > 1.0) {
    discard_fragment();
    return float4(0.0);
}
uint bits = uint(float4(material.mode).w);
float4 tint = in.tint;
float tint_a = tint.w;
if (tint_a <= 0.0) {
    discard_fragment();
    return float4(0.0);
}
float4 picture = float4(1.0);
if ((bits & 512u) == 0u) {
    picture = base_tex.sample(material_samp, uv, gradient2d(uv_dx, uv_dy));
}
float4 base = picture * float4(material.base_color) * float4(tint.xyz / tint_a, tint_a);
// The surface's normal, toward the eye; how far it turns from the box's up.
float3 to_eye = -normalize(p - eye);
float3 n_s = cross(p_dx, p_dy);
if (length(n_s) < 1e-12) {
    n_s = to_eye;
}
n_s = normalize(n_s);
if (dot(n_s, to_eye) < 0.0) {
    n_s = -n_s;
}
float3 up = normalize(inv1.xyz);
float4 layers = float4(material.layers);
float facing = clamp((dot(n_s, up) - layers.x) / max(layers.y - layers.x, 0.0001), 0.0, 1.0);
float edge = clamp((1.0 - abs(local.y)) / 0.2, 0.0, 1.0);
float alpha = base.w * facing * edge;
if (alpha <= 0.0) {
    discard_fragment();
    return float4(0.0);
}
float4 params = float4(material.params);
float3 n = n_s;
if ((bits & 1u) != 0u) {
    float4 m = float4(1.0);
    if ((bits & 2048u) == 0u) {
        m = normal_tex.sample(material_samp, uv, gradient2d(uv_dx, uv_dy));
    }
    float3 tn = float3((m.x * 2.0 - 1.0) * params.z, (m.y * 2.0 - 1.0) * params.z, m.z * 2.0 - 1.0);
    float3 across = inv0.xyz;
    float3 tt = across - n_s * dot(n_s, across);
    if (length(tt) > 0.000001) {
        tt = normalize(tt);
        float3 bt = cross(n_s, tt);
        n = normalize(tt * tn.x + bt * tn.y + n_s * tn.z);
    }
}
float3 albedo = base.xyz;
float roughness = clamp(params.y, 0.045, 1.0);
float alpha_r = roughness * roughness;
float a2 = alpha_r * alpha_r;
float4 light_dir = float4(u.light_dir);
float3 l = light_dir.xyz;
float sun = light_dir.w;
float nl = max(dot(n, l), 0.0);
float nv = max(dot(n, to_eye), 0.0001);
float4 light_color = float4(u.light_color);
float3 col = float3(0.0);
if (sun > 0.0 && nl > 0.0) {
    float shadow = 1.0;
    float4 sp = float4(u.shadow_params);
    if (sp.x > 0.0) {
        int kc = 4;
        float3 sq = float3(0.0);
        for (int ca = 0; ca < 4; ++ca) {
            int kt = 3 - ca;
            float3 qt = cascade_point(float4(u.shadow[kt * 4]), float4(u.shadow[kt * 4 + 1]),
                float4(u.shadow[kt * 4 + 2]), p);
            if (in_cascade(qt)) {
                kc = kt;
                sq = qt;
            }
        }
        if (kc < 4) {
            float4 sa = float4(u.shadow_atlas);
            float e = sp.y;
            float tu = clamp((floor((sq.x * 0.5 + 0.5) / e) + 0.5) * e, 0.5 * e, 1.0 - 0.5 * e);
            float tv = clamp((floor((0.5 - sq.y * 0.5) / e) + 0.5) * e, 0.5 * e, 1.0 - 0.5 * e);
            float2 st = float2((float(kc & 1) + tu) * sa.x, (float(kc / 2) + tv) * sa.y);
            float reference = sq.z - float4(u.shadow[kc * 4 + 3]).x;
            float held_depth = unpack_depth(shadow_tex.sample(point_samp, st, level(0.0)));
            shadow = reference <= held_depth ? 1.0 : 1.0 - sp.x;
        }
    }
    float3 h = normalize(l + to_eye);
    float nh = max(dot(n, h), 0.0);
    float vh = max(dot(to_eye, h), 0.0);
    float fresnel = 0.04 + 0.96 * pow(1.0 - vh, 5.0);
    float spec = ggx(nh, a2) * smith(nv, nl, a2) * 3.14159265;
    float e = sun * nl * shadow;
    col = (float3(fresnel * spec) + albedo * (1.0 - fresnel)) * light_color.xyz * e;
}
float3 sky = float4(u.sh[0]).xyz + float4(u.sh[1]).xyz * n.y + float4(u.sh[2]).xyz * n.z
    + float4(u.sh[3]).xyz * n.x + float4(u.sh[4]).xyz * (n.x * n.y)
    + float4(u.sh[5]).xyz * (n.y * n.z) + float4(u.sh[6]).xyz * (3.0 * n.z * n.z - 1.0)
    + float4(u.sh[7]).xyz * (n.x * n.z) + float4(u.sh[8]).xyz * (n.x * n.x - n.y * n.y);
sky = max(sky, float3(0.0));
float4 ambient = float4(u.ambient);
col = col + albedo * sky * ambient.x;
col = col * camera.w;
if (ambient.w < 0.5) {
    col = tonemap(col);
}
float dist = length(p - eye);
float4 fog_color = float4(u.fog);
float fog_start = ambient.z;
float fog_k = light_color.w;
float fog_through = max(dist - fog_start, 0.0);
float fog_depth = fog_color.w * fog_through;
if (fog_k > 0.0 && fog_through > 0.0) {
    float fog_y0 = eye.y + (p.y - eye.y) * (min(fog_start, dist) / max(dist, 1e-6));
    float fog_a = fog_k * (p.y - fog_y0);
    float fog_shape = 1.0 - 0.5 * fog_a;
    if (abs(fog_a) >= 1e-4) {
        fog_shape = (1.0 - exp(-fog_a)) / fog_a;
    }
    fog_depth = fog_depth * exp(min(-fog_k * (fog_y0 - float4(u.motion).y), 80.0)) * fog_shape;
}
float fog = 1.0 - exp(-fog_depth);
if (fog_color.w <= 0.0 || fog_through <= 0.0) {
    fog = 0.0;
}
col = col + (fog_color.xyz - col) * fog;
if (ambient.w > 0.5) {
    col = min(max(col, float3(0.0)), float3(60000.0));
} else {
    col = clamp(col, 0.0, 1.0);
}
return float4(col * alpha, alpha);";

/// The mesh program's fragment over vertices without extras: the first
/// texture coordinate set in the second's place, a white vertex color.
macro_rules! scene_fragment_plain {
    () => {
        "\
float2 uv1 = in.uv;
float4 vertex_color = float4(1.0);
float2 uv_first = in.uv;
"
    };
}

/// The mesh program's fragment over vertices with extras; an impostor's
/// (`MATERIAL_IMPOSTOR`) first texture coordinates its view of the three
/// the 4 x 4 threshold picks by their weights, as
/// `viso_gpu_abi::scene::impostor_pick`, its vertex color white.
macro_rules! scene_fragment_extra {
    () => {
        "\
float2 uv1 = in.uv1;
float4 vertex_color = in.vertex_color;
float2 uv_first = in.uv;
if ((uint(float4(material.mode).w) & 4194304u) != 0u) {
    uint ipx = uint(in.position.x) & 3u;
    uint ipy = uint(in.position.y) & 3u;
    uint ipa = ipx ^ ipy;
    uint ipv = ((ipa & 1u) << 3u) | ((ipy & 1u) << 2u) | (((ipa >> 1u) & 1u) << 1u)
        | ((ipy >> 1u) & 1u);
    float ith = (float(ipv) + 0.5) / 16.0;
    float4 iw = in.vertex_color;
    if (ith >= iw.z) {
        uv_first = ith < iw.z + iw.w ? in.uv1 : iw.xy;
    }
    uv1 = uv_first;
    vertex_color = float4(1.0);
}
"
    };
}

/// The derivatives every sample selects its detail by, taken before any
/// fragment of the quad leaves, and the material's mode.
macro_rules! scene_fragment_head {
    () => {
        concat!(scene_fragment_head!(@), "float2 uv0 = uv_first;\n")
    };
    (parallax) => {
        concat!(
            scene_fragment_head!(@),
            "\
// Parallax: the first texture coordinates moved to where the view ray
// meets the height in the normal map's alpha, marched down in layers, more
// of them the more it grazes, met between the last above it and the first
// below by their heights' line.
float2 uv0 = in.uv;
if ((bits & 2097152u) != 0u && (bits & 2048u) == 0u && (bits & 16u) == 0u) {
    float3 pv = normalize(float4(u.camera).xyz - in.world);
    float pside = 1.0;
    if ((bits & 2u) != 0u && dot(n_geom, pv) < 0.0) {
        pside = -1.0;
    }
    float3 pn = n_geom * pside;
    float3 pt = in.tangent.xyz * pside;
    pt = pt - pn * dot(pn, pt);
    float pz = dot(pv, pn);
    if (length(pt) > 0.000001 && pz > 0.0) {
        pt = normalize(pt);
        float3 pb = cross(pn, pt) * (in.tangent.w * pside);
        float pk = float4(material.parallax).x / max(pz, 0.05);
        float2 shift = float2(-dot(pv, pt) * pk, dot(pv, pb) * pk);
        float steps = floor(32.0 + (8.0 - 32.0) * clamp(pz, 0.0, 1.0));
        float layer = 1.0 / steps;
        float pd = 0.0;
        float below = 1.0 - normal_tex.sample(material_samp, in.uv, gradient2d(uv_dx, uv_dy)).w;
        float prev_d = pd;
        float prev_below = below;
        for (int pi = 0; pi < 32; ++pi) {
            if (float(pi) < steps && pd < below) {
                prev_d = pd;
                prev_below = below;
                pd = pd + layer;
                below = 1.0 - normal_tex.sample(material_samp, in.uv + shift * pd, gradient2d(uv_dx, uv_dy)).w;
            }
        }
        float before = prev_below - prev_d;
        float after = below - pd;
        float pw = 0.0;
        if (before - after > 0.000001) {
            pw = before / (before - after);
        }
        uv0 = in.uv + shift * (prev_d + (pd - prev_d) * pw);
    }
}
"
        )
    };
    (@) => {
        "\
// The derivatives every sample selects its detail by, taken before any
// fragment of the quad leaves.
float2 uv_dx = dfdx(in.uv);
float2 uv_dy = dfdy(in.uv);
float2 uv1_dx = dfdx(uv1);
float2 uv1_dy = dfdy(uv1);
float3 n_geom = normalize(in.normal);
float3 n_dx = dfdx(n_geom);
float3 n_dy = dfdy(n_geom);
float3 world_ddx = dfdx(in.world);
float3 world_ddy = dfdy(in.world);
float under_foot = max(length(world_ddx), length(world_ddy));

float4 mode = float4(material.mode);
uint bits = uint(mode.w);
"
    };
}

/// A skinned fragment of a one-sided material on the back of its triangle
/// discarded: its outward normal points away from the side of the
/// triangle's plane the camera is on. Its joints may mirror some triangles
/// and not others, so no pipeline culls them by their winding.
macro_rules! scene_fragment_face_test {
    () => {
        "\
float3 world_dx = dfdx(in.world);
float3 world_dy = dfdy(in.world);
if ((bits & 2u) == 0u) {
    float3 face = cross(world_dx, world_dy);
    if (dot(face, float4(u.camera).xyz - in.world) < 0.0) {
        face = -face;
    }
    if (dot(in.normal, face) < 0.0) {
        discard_fragment();
        return float4(0.0);
    }
}
"
    };
}

/// `text`, a fragment's discard, kept or left out of a `whole` program.
macro_rules! scene_cut {
    (keep, $text:expr) => {
        $text
    };
    (whole, $text:expr) => {
        ""
    };
}

/// The rest of the mesh program's fragment; `whole`, without the discards
/// a draw of whole instances in an opaque material never takes.
macro_rules! scene_fragment_rest {
    () => {
        scene_fragment_rest!(@ keep, "    float under = 1.0;\n", "", "", "")
    };
    (whole) => {
        scene_fragment_rest!(@ whole, "    float under = 1.0;\n", "", "", "")
    };
    (sheen) => {
        scene_fragment_rest!(@sheen keep)
    };
    (whole sheen) => {
        scene_fragment_rest!(@sheen whole)
    };
    (@sheen $cut:ident) => {
        scene_fragment_rest!(@ $cut,
            "\
    // A sheen over the rest dims it by as much as it reflects of an even
    // sky; its block is read again where it is used.
    bool sheened = (bits & 1048576u) != 0u;
    float under = 1.0;
    if (sheened) {
        float4 sheen = float4(material.sheen);
        under = 1.0 - max(max(sheen.x, sheen.y), sheen.z) * sheen_albedo(nv, sheen.w);
    }
",
            "\
        if (sheened) {
            float4 sheen = float4(material.sheen);
            float lobe = sheen_lobe(nh, nl, nv, sheen.w) * light_dir.w * shadow;
            color = color + sheen.xyz * lobe * float4(u.light_color).xyz * sun_through;
        }
",
            "\
                    if (sheened) {
                        float4 sheen = float4(material.sheen);
                        float snl = max(dot(n, ll), 0.0);
                        float snh = max(dot(n, normalize(ll + v)), 0.0);
                        lb = lb + sheen.xyz * sheen_lobe(snh, snl, nv, sheen.w);
                    }
",
            "\
    if (sheened) {
        float4 sheen = float4(material.sheen);
        under_coat = under_coat + sheen.xyz * (sheen_albedo(nv, sheen.w) * occlusion) * diffuse;
    }
"
        )
    };
    (@ $cut:ident, $a:expr, $b:expr, $c:expr, $d:expr) => {
        concat!(
            scene_cut!($cut, "\
// A fading instance's fragments, and a revealing material's between the
// eye and the frame's target, dropped by a 4 x 4 ordered threshold.
// A crossfade between a mesh's levels keeps a band of the thresholds,
// `fade_lo <= v < fade_hi`.
float fade_k = in.fade;
uint fade_lo = 0u;
uint fade_hi = 16u;
if (fade_k < 0.0) {
    uint fade_n = uint(floor(-fade_k - 0.5));
    fade_lo = fade_n / 17u;
    fade_hi = fade_n - fade_lo * 17u;
    fade_k = 1.0;
}
// One side of a crossfade between two draws: the material's band too.
float draw_band = float4(material.fade).x;
if (draw_band < 0.0) {
    uint draw_n = uint(floor(-draw_band - 0.5));
    uint draw_lo = draw_n / 17u;
    uint draw_hi = draw_n - draw_lo * 17u;
    fade_lo = draw_lo > fade_lo ? draw_lo : fade_lo;
    fade_hi = draw_hi < fade_hi ? draw_hi : fade_hi;
}
if ((uint(mode.w) & 16384u) != 0u && float4(u.reveal).w != 0.0) {
    fade_k = min(fade_k, reveal_keep(in.world, float4(u.camera).xyz, float4(u.reveal)));
}
if (fade_k < 1.0 || fade_lo > 0u || fade_hi < 16u) {
    uint fade_x = uint(in.position.x) & 3u;
    uint fade_y = uint(in.position.y) & 3u;
    uint fade_a = fade_x ^ fade_y;
    uint fade_v = ((fade_a & 1u) << 3u) | ((fade_y & 1u) << 2u) | (((fade_a >> 1u) & 1u) << 1u)
        | ((fade_y >> 1u) & 1u);
    if (fade_k <= (float(fade_v) + 0.5) / 16.0 || fade_v < fade_lo || fade_v >= fade_hi) {
        discard_fragment();
        return float4(0.0);
    }
}
"),
            "\
// A vertex color's alpha the baked ambient occlusion, the vertex opaque.
float vertex_occlusion = 1.0;
if ((bits & 128u) != 0u) {
    vertex_occlusion = vertex_color.w;
    vertex_color = float4(vertex_color.xyz, 1.0);
}
// A map the material does not bind (`MATERIAL_UNMAPPED << k`) is white,
// taken without the read.
float4 base = float4(material.base_color) * vertex_color;
if ((bits & 512u) == 0u) {
    base = base_tex.sample(material_samp, uv_set(bits, 4u, uv0, uv1),
        gradient2d(uv_set(bits, 4u, uv_dx, uv1_dx), uv_set(bits, 4u, uv_dy, uv1_dy))) * base;
}
float tint_a = in.color.a;
",
            scene_cut!($cut, "\
if (tint_a <= 0.0) {
    discard_fragment();
    return float4(0.0);
}
"),
            "\
base = float4(base.xyz * (in.color.xyz / tint_a), base.w * tint_a);
float a = tint_a;
// Where the occlusion is baked, an instance's alpha is its own share of
// it, the instance covering whole.
if ((bits & 128u) != 0u) {
    vertex_occlusion = vertex_occlusion * tint_a;
    base.w = base.w / tint_a;
    a = 1.0;
}
",
            scene_cut!($cut, "\
if (mode.y > 1.5) {
    a = base.w;
} else if (mode.y > 0.5) {
    if (base.w < mode.z) {
        discard_fragment();
        return float4(0.0);
    }
}
"),
            "
float4 camera = float4(u.camera);
float3 to_eye = camera.xyz - in.world;
float distance = length(to_eye);
float3 c = base.xyz;
if (mode.x > 1.5) {
    // A sprite: a disc across the quad, fading smoothly to its rim.
    float2 d = uv0 * 2.0 - 1.0;
    float t = clamp(1.0 - length(d), 0.0, 1.0);
    a = a * (t * t * (3.0 - 2.0 * t));
",
            scene_cut!($cut, "    if (a <= 0.0) {
        discard_fragment();
        return float4(0.0);
    }
"),
            "\
} else if (mode.x < 0.5) {
    float3 v = to_eye / max(distance, 0.000001);
    float side = 1.0;
    if ((bits & 2u) != 0u && dot(n_geom, v) < 0.0) {
        side = -1.0;
    }
    float3 n = n_geom * side;
    float4 params = float4(material.params);
    // Where the surface is that shadows are looked up at: an impostor's
    // its picture's depth off its quad (the normal map's alpha, across its
    // sphere scaled as its tangent is), so the quad does not shadow itself.
    float3 surface_at = in.world;
    if ((bits & 1u) != 0u) {
        float4 m = normal_tex.sample(material_samp, uv_set(bits, 16u, uv0, uv1),
            gradient2d(uv_set(bits, 16u, uv_dx, uv1_dx), uv_set(bits, 16u, uv_dy, uv1_dy)));
        if ((bits & 4194304u) != 0u) {
            surface_at = in.world + n_geom * ((m.w * 2.0 - 1.0) * float4(material.interior[0]).w
                * length(in.tangent.xyz));
        }
        float3 tn = float3((m.x * 2.0 - 1.0) * params.z, (m.y * 2.0 - 1.0) * params.z, m.z * 2.0 - 1.0);
        float3 t = in.tangent.xyz * side;
        t = t - n * dot(n, t);
        float tl = length(t);
        if (tl > 0.000001) {
            t = t / tl;
            float3 b = cross(n, t) * (in.tangent.w * side);
            n = normalize(t * tn.x + b * tn.y + n * tn.z);
        }
    }
    // The clear coat lies over the base, smooth over its flakes: each cell
    // of the first texture coordinates a flake tilted its own way, as far
    // as the pixel holds a cell, the lobe widened for those it cannot.
    bool coated = (bits & 32768u) != 0u;
    float4 coat = float4(material.coat);
    float3 n_coat = n;
    float flake_wide = 0.0;
    if (coated && coat.z > 0.0) {
        float fwide = max(length(uv_dx), length(uv_dy)) * coat.w;
        float held = clamp(1.5 - fwide, 0.0, 1.0);
        uint fx = uint(int(floor(uv0.x * coat.w)) + 1048576);
        uint fy = uint(int(floor(uv0.y * coat.w)) + 1048576);
        uint fh = (fx * 2376512323u) ^ (fy * 3625334849u);
        fh = fh ^ (fh >> 16u);
        fh = fh * 2146121005u;
        fh = fh ^ (fh >> 15u);
        fh = fh * 2221713035u;
        fh = fh ^ (fh >> 16u);
        float3 ft = normalize(abs(n.y) < 0.99 ? cross(float3(0.0, 1.0, 0.0), n) : cross(float3(1.0, 0.0, 0.0), n));
        float3 fb = cross(n, ft);
        float r0 = float(fh & 1023u) / 1024.0 - 0.5;
        float r1 = float((fh >> 10u) & 1023u) / 1024.0 - 0.5;
        float3 nf = normalize(n + (ft * r0 + fb * r1) * (1.2 * coat.z));
        n = normalize(n + (nf - n) * held);
        flake_wide = coat.z * 0.12 * (1.0 - held);
    }
    // A terrain's four layers, tiled across the ground by where it lies
    // (with cliffs across the sides too, each projection weighed by the
    // fourth power of the normal's share along its axis), weighed by its
    // splat map: each point shows those whose weighted height stands
    // highest, mixed over a band below the top. Their relief turns the
    // normal by the blended height's slope along the projection weighed
    // most, a difference over the pixel's footprint.
    float layer_rough = 1.0;
    if ((bits & 65536u) != 0u) {
        float4 tr = float4(material.terrain);
        float4 w = emissive_tex.sample(material_samp, uv0, gradient2d(uv_dx, uv_dy));
        float ws = w.x + w.y + w.z + w.w;
        if (ws > 0.0001) {
            w = w / ws;
        } else {
            w = float4(1.0, 0.0, 0.0, 0.0);
        }
        float4 l0 = float4(0.0);
        float4 l1 = float4(0.0);
        float4 l2 = float4(0.0);
        float4 l3 = float4(0.0);
        float4 hd = float4(0.0);
        uint dom = 1u;
        if (tr.w > 0.0) {
            float3 pq = n_geom * n_geom;
            pq = pq * pq;
            pq = pq / max(pq.x + pq.y + pq.z, 0.0001);
            pq.x = pq.x < 0.01 ? 0.0 : pq.x;
            pq.y = pq.y < 0.01 ? 0.0 : pq.y;
            pq.z = pq.z < 0.01 ? 0.0 : pq.z;
            float3 pw = pq / max(pq.x + pq.y + pq.z, 0.0001);
            if (pw.x > pw.y && pw.x >= pw.z) {
                dom = 0u;
            } else if (pw.z > pw.y) {
                dom = 2u;
            }
            if (pw.y > 0.0) {
                float2 gy = float2(in.world.x, in.world.z) * tr.x;
                float2 gy_dx = float2(world_ddx.x, world_ddx.z) * tr.x;
                float2 gy_dy = float2(world_ddy.x, world_ddy.z) * tr.x;
                float4 sy0 = base_tex.sample(material_samp, gy, gradient2d(gy_dx, gy_dy));
                float4 sy1 = mr_tex.sample(material_samp, gy, gradient2d(gy_dx, gy_dy));
                float4 sy2 = normal_tex.sample(material_samp, gy, gradient2d(gy_dx, gy_dy));
                float4 sy3 = occlusion_tex.sample(material_samp, gy, gradient2d(gy_dx, gy_dy));
                l0 = l0 + sy0 * pw.y;
                l1 = l1 + sy1 * pw.y;
                l2 = l2 + sy2 * pw.y;
                l3 = l3 + sy3 * pw.y;
                if (dom == 1u) {
                    hd = float4(sy0.w, sy1.w, sy2.w, sy3.w);
                }
            }
            if (pw.x > 0.0) {
                float2 gx = float2(in.world.z, 0.0 - in.world.y) * tr.x;
                float2 gx_dx = float2(world_ddx.z, 0.0 - world_ddx.y) * tr.x;
                float2 gx_dy = float2(world_ddy.z, 0.0 - world_ddy.y) * tr.x;
                float4 sx0 = base_tex.sample(material_samp, gx, gradient2d(gx_dx, gx_dy));
                float4 sx1 = mr_tex.sample(material_samp, gx, gradient2d(gx_dx, gx_dy));
                float4 sx2 = normal_tex.sample(material_samp, gx, gradient2d(gx_dx, gx_dy));
                float4 sx3 = occlusion_tex.sample(material_samp, gx, gradient2d(gx_dx, gx_dy));
                l0 = l0 + sx0 * pw.x;
                l1 = l1 + sx1 * pw.x;
                l2 = l2 + sx2 * pw.x;
                l3 = l3 + sx3 * pw.x;
                if (dom == 0u) {
                    hd = float4(sx0.w, sx1.w, sx2.w, sx3.w);
                }
            }
            if (pw.z > 0.0) {
                float2 gz = float2(in.world.x, 0.0 - in.world.y) * tr.x;
                float2 gz_dx = float2(world_ddx.x, 0.0 - world_ddx.y) * tr.x;
                float2 gz_dy = float2(world_ddy.x, 0.0 - world_ddy.y) * tr.x;
                float4 sz0 = base_tex.sample(material_samp, gz, gradient2d(gz_dx, gz_dy));
                float4 sz1 = mr_tex.sample(material_samp, gz, gradient2d(gz_dx, gz_dy));
                float4 sz2 = normal_tex.sample(material_samp, gz, gradient2d(gz_dx, gz_dy));
                float4 sz3 = occlusion_tex.sample(material_samp, gz, gradient2d(gz_dx, gz_dy));
                l0 = l0 + sz0 * pw.z;
                l1 = l1 + sz1 * pw.z;
                l2 = l2 + sz2 * pw.z;
                l3 = l3 + sz3 * pw.z;
                if (dom == 2u) {
                    hd = float4(sz0.w, sz1.w, sz2.w, sz3.w);
                }
            }
        } else {
            float2 g = float2(in.world.x, in.world.z) * tr.x;
            float2 g_dx = float2(world_ddx.x, world_ddx.z) * tr.x;
            float2 g_dy = float2(world_ddy.x, world_ddy.z) * tr.x;
            l0 = base_tex.sample(material_samp, g, gradient2d(g_dx, g_dy));
            l1 = mr_tex.sample(material_samp, g, gradient2d(g_dx, g_dy));
            l2 = normal_tex.sample(material_samp, g, gradient2d(g_dx, g_dy));
            l3 = occlusion_tex.sample(material_samp, g, gradient2d(g_dx, g_dy));
            hd = float4(l0.w, l1.w, l2.w, l3.w);
        }
        float4 h = w * (float4(1.0) + float4(l0.w, l1.w, l2.w, l3.w));
        float top = max(max(h.x, h.y), max(h.z, h.w)) - max(tr.y, 0.001);
        float4 b = max(h - float4(top), float4(0.0));
        b = b / (b.x + b.y + b.z + b.w);
        c = c * (l0.xyz * b.x + l1.xyz * b.y + l2.xyz * b.z + l3.xyz * b.w);
        layer_rough = dot(float4(material.layers), b);
        if (tr.z > 0.0) {
            float2 rg = float2(in.world.x, in.world.z);
            float2 rg_dx = float2(world_ddx.x, world_ddx.z);
            float2 rg_dy = float2(world_ddy.x, world_ddy.z);
            if (dom == 0u) {
                rg = float2(in.world.z, 0.0 - in.world.y);
                rg_dx = float2(world_ddx.z, 0.0 - world_ddx.y);
                rg_dy = float2(world_ddy.z, 0.0 - world_ddy.y);
            } else if (dom == 2u) {
                rg = float2(in.world.x, 0.0 - in.world.y);
                rg_dx = float2(world_ddx.x, 0.0 - world_ddx.y);
                rg_dy = float2(world_ddy.x, 0.0 - world_ddy.y);
            }
            rg = rg * tr.x;
            rg_dx = rg_dx * tr.x;
            rg_dy = rg_dy * tr.x;
            float re = max(max(length(rg_dx), length(rg_dy)), 1.0 / 1024.0);
            float2 ru = rg + float2(re, 0.0);
            float2 rv = rg + float2(0.0, re);
            float du = 0.0;
            float dv = 0.0;
            if (b.x > 0.001) {
                du = du + b.x * (base_tex.sample(material_samp, ru, gradient2d(rg_dx, rg_dy)).w - hd.x);
                dv = dv + b.x * (base_tex.sample(material_samp, rv, gradient2d(rg_dx, rg_dy)).w - hd.x);
            }
            if (b.y > 0.001) {
                du = du + b.y * (mr_tex.sample(material_samp, ru, gradient2d(rg_dx, rg_dy)).w - hd.y);
                dv = dv + b.y * (mr_tex.sample(material_samp, rv, gradient2d(rg_dx, rg_dy)).w - hd.y);
            }
            if (b.z > 0.001) {
                du = du + b.z * (normal_tex.sample(material_samp, ru, gradient2d(rg_dx, rg_dy)).w - hd.z);
                dv = dv + b.z * (normal_tex.sample(material_samp, rv, gradient2d(rg_dx, rg_dy)).w - hd.z);
            }
            if (b.w > 0.001) {
                du = du + b.w * (occlusion_tex.sample(material_samp, ru, gradient2d(rg_dx, rg_dy)).w - hd.w);
                dv = dv + b.w * (occlusion_tex.sample(material_samp, rv, gradient2d(rg_dx, rg_dy)).w - hd.w);
            }
            float rk = tr.z * tr.x / re;
            float3 rgrad = float3(du * rk, 0.0, dv * rk);
            if (dom == 0u) {
                rgrad = float3(0.0, 0.0 - dv * rk, du * rk);
            } else if (dom == 2u) {
                rgrad = float3(du * rk, 0.0 - dv * rk, 0.0);
            }
            rgrad = rgrad - n * dot(n, rgrad);
            n = normalize(n - rgrad);
        }
    }
    // Behind a facade's windows, rooms: the ray from the eye, in cells of
    // the first texture coordinates, met with its room's box and read from
    // a picture of the room seen straight on, lit as far as the room is.
    bool rooms_on = (bits & 131072u) != 0u;
    float wall = 1.0;
    float3 room = float3(0.0);
    if (rooms_on) {
        float4 ia = float4(material.interior[0]);
        float4 ib = float4(material.interior[1]);
        wall = clamp(base.w / tint_a, 0.0, 1.0);
        float3 p2 = cross(world_ddy, n_geom);
        float3 p1 = cross(n_geom, world_ddx);
        float det = dot(world_ddx, p2);
        if (abs(det) > 0.0 && wall < 1.0) {
            float3 gu = (p2 * uv_dx.x + p1 * uv_dy.x) / det;
            float3 gv = (p2 * uv_dx.y + p1 * uv_dy.y) / det;
            float far = clamp(ia.z, 0.01, 0.99);
            float depth = 1.0 / (1.0 - far) - 1.0;
            float3 dir = float3(-dot(gu, v) * ia.x, -dot(gv, v) * ia.y,
                dot(n_geom, v) * ia.x * length(gu) * depth);
            if (abs(dir.x) < 0.000001) {
                dir.x = 0.000001;
            }
            if (abs(dir.y) < 0.000001) {
                dir.y = 0.000001;
            }
            dir.z = max(dir.z, 0.000001);
            float2 cells = uv0 * float2(ia.x, ia.y);
            float2 cell = floor(cells);
            float3 start = float3((cells - cell) * 2.0 - 1.0, -1.0);
            float3 id = 1.0 / dir;
            float3 k = abs(id) - start * id;
            float k_min = min(min(k.x, k.y), k.z);
            float3 pos = start + dir * k_min;
            float t = clamp(pos.z * 0.5 + 0.5, 0.0, 1.0);
            t = (1.0 - 1.0 / (t / depth + 1.0)) * (depth + 1.0);
            float2 iuv = pos.xy * ((1.0 + (far - 1.0) * t) * 0.5) + float2(0.5);
            uint rx = uint(int(cell.x) + 1048576);
            uint ry = uint(int(cell.y) + 1048576);
            uint rh = (rx * 2376512323u) ^ (ry * 3625334849u);
            rh = rh ^ (rh >> 16u);
            rh = rh * 2146121005u;
            rh = rh ^ (rh >> 15u);
            rh = rh * 2221713035u;
            rh = rh ^ (rh >> 16u);
            float pictures = max(ia.w, 1.0);
            float pick = min(floor(float(rh & 255u) / 256.0 * pictures), pictures - 1.0);
            float lit = ib.y;
            if (float((rh >> 8u) & 1023u) / 1024.0 < ib.x) {
                lit = 1.0;
            }
            float2 at = float2((pick + clamp(iuv.x, 0.002, 0.998)) / pictures, clamp(iuv.y, 0.002, 0.998));
            float2 per = float2(ia.x / pictures, ia.y);
            float nv_room = max(dot(n_geom, v), 0.0);
            float through = 1.0 - (0.04 + 0.96 * pow(1.0 - nv_room, 5.0));
            float4 seen_room = emissive_tex.sample(material_samp, at, gradient2d(uv_dx * per, uv_dy * per));
            // The furniture, where the ray crosses its depth before the
            // room's walls; the curtain, just behind the glass.
            if (ib.z > 0.0) {
                float tf = (min(ib.z, 1.0) * 2.0) / dir.z;
                if (tf < k_min) {
                    float2 q = start.xy + dir.xy * tf;
                    float fpick = min(floor(float((rh >> 18u) & 255u) / 256.0 * pictures), pictures - 1.0);
                    float2 fat = float2((fpick + clamp(q.x * 0.5 + 0.5, 0.002, 0.998)) / pictures,
                        clamp(q.y * 0.5 + 0.5, 0.002, 0.998));
                    float4 fs = mr_tex.sample(material_samp, fat, gradient2d(uv_dx * per, uv_dy * per));
                    seen_room = float4(seen_room.xyz + (fs.xyz - seen_room.xyz) * fs.w, seen_room.w);
                }
            }
            if (float((rh >> 26u) & 63u) / 64.0 < ib.w) {
                float2 across = float2(ia.x, ia.y);
                float4 cs = normal_tex.sample(material_samp, start.xy * 0.5 + float2(0.5),
                    gradient2d(uv_dx * across, uv_dy * across));
                seen_room = float4(seen_room.xyz + (cs.xyz - seen_room.xyz) * cs.w, seen_room.w);
            }
            room = seen_room.xyz * (lit * through * (1.0 - wall));
        }
    }
    float4 mr = float4(1.0);
    if ((bits & 1024u) == 0u) {
        mr = mr_tex.sample(material_samp, uv_set(bits, 8u, uv0, uv1),
            gradient2d(uv_set(bits, 8u, uv_dx, uv1_dx), uv_set(bits, 8u, uv_dy, uv1_dy)));
    }
    float metallic = clamp(params.x * mr.z, 0.0, 1.0);
    float roughness = clamp(params.y * mr.y * layer_rough, 0.045, 1.0);
    // A window is dark glass: no diffuse, smooth, reflecting.
    if (rooms_on) {
        c = c * wall;
        metallic = metallic * wall;
        roughness = roughness + (0.05 - roughness) * (1.0 - wall);
    }
    // The occlusion map's, and the view's ambient occlusion where this
    // pixel is.
    float4 occ_params = float4(u.occlusion);
    // Read only while the view's occlusion or bounce light is on: both
    // weigh it by zero otherwise.
    float4 screen = float4(1.0, 0.0, 0.0, 0.0);
    if (occ_params.x > 0.0 || occ_params.w > 0.0) {
        screen = ao_tex.sample(linear_samp, float2(in.position.x * occ_params.y, in.position.y * occ_params.z),
            level(0.0));
    }
    float screen_ao = screen.x;
    float4 occ_map = float4(1.0);
    if ((bits & 4096u) == 0u) {
        occ_map = occlusion_tex.sample(material_samp, uv_set(bits, 32u, uv0, uv1),
            gradient2d(uv_set(bits, 32u, uv_dx, uv1_dx), uv_set(bits, 32u, uv_dy, uv1_dy)));
    }
    float occlusion = (1.0 + params.w * (occ_map.x - 1.0))
        * (1.0 - occ_params.x * (1.0 - screen_ao)) * vertex_occlusion;
    float3 emissive = float4(material.emissive).xyz;
    // A lightmap's baked lamps stand in the emission's map.
    bool lamps_on = (bits & 8388608u) != 0u;
    float4 glow = float4(1.0);
    if ((bits & 8192u) == 0u) {
        glow = emissive_tex.sample(material_samp, uv_set(bits, 64u, uv0, uv1),
            gradient2d(uv_set(bits, 64u, uv_dx, uv1_dx), uv_set(bits, 64u, uv_dy, uv1_dy)));
        if (!lamps_on) {
            emissive = glow.xyz * emissive;
        }
    }
    if (rooms_on) {
        emissive = room * emissive;
    }

    // A turned-down specular dims a dielectric's reflection, at every
    // angle; a metal's stays.
    float specular = 1.0 - float4(material.emissive).w;
    float3 f0 = float3(0.04 * specular) + (c - float3(0.04 * specular)) * metallic;
    float f90 = specular + (1.0 - specular) * metallic;
    float3 albedo = c * (1.0 - metallic);
    if (lamps_on) {
        // RGBM over BAKED_LAMP_RANGE.
        emissive = emissive + albedo * glow.xyz * (glow.w * 16.0);
    }
    float alpha = roughness * roughness;
    // Roughness widened by how fast the normal turns across the pixel, so a
    // highlight never shrinks below what the pixel can hold.
    float variance = 0.15 * (dot(n_dx, n_dx) + dot(n_dy, n_dy));
    float a2 = clamp(alpha * alpha + min(2.0 * variance, 0.2) + flake_wide, 0.0, 1.0);
    float coat_rough = clamp(coat.y, 0.045, 1.0);
    float coat_a2 = clamp(coat_rough * coat_rough * coat_rough * coat_rough + min(2.0 * variance, 0.2), 0.0, 1.0);
    float nv = max(dot(n, v), 0.0001);
",
            $a,
            "
    // The light: diffuse and specular, scaled so a white diffuse surface
    // facing a light of intensity 1 reflects its color.
    float4 light_dir = float4(u.light_dir);
    float3 l = light_dir.xyz;
    float nl = max(dot(n, l), 0.0);
    // Under the water: the share of each color it leaves of the sun along
    // its slant and of the sky straight down, the sun's focused into
    // caustics by the curvature of the surface its ray came through.
    float3 sun_through = float3(1.0);
    float3 sky_through = float3(1.0);
    float4 water_a = float4(u.water[0]);
    float4 water_b = float4(u.water[1]);
    if (water_b.y > 0.5 && in.world.y < water_a.w) {
        float deep = water_a.w - in.world.y;
        float slant = deep / max(l.y, 0.05);
        sky_through = float3(exp(-water_a.x * deep), exp(-water_a.y * deep), exp(-water_a.z * deep));
        sun_through = float3(exp(-water_a.x * slant), exp(-water_a.y * slant), exp(-water_a.z * slant));
        if (water_b.x > 0.0) {
            float2 crossed = float2(in.world.x + l.x * slant, in.world.z + l.z * slant);
            float curve = 0.0;
            for (int wi = 0; wi < 8; ++wi) {
                float4 wave = float4(u.water_waves[wi]);
                float wk = sqrt(wave.x * wave.x + wave.y * wave.y);
                if (wk > 0.0) {
                    float wfade = clamp(6.2831855 / (wk * max(under_foot * 2.0, 0.000001)) - 1.0, 0.0, 1.0);
                    curve = curve - wk * wk * wave.w * wfade * sin(wave.x * crossed.x + wave.y * crossed.y - wave.z);
                }
            }
            float focus = 1.0 + min(deep, 4.0) * 0.25 * water_b.x * curve;
            sun_through = sun_through * (1.0 / max(abs(focus), 0.2));
        }
    }
    float3 color = float3(0.0);
    if (nl > 0.0) {
        // The share of the light the shadow lets through: the nearest
        // cascade that holds the point, nudged along its normal more as
        // the light grazes it and biased by the filter's footprint on the
        // slope; a turned disc of bilinear comparisons a world-sized
        // penumbra across, stopped at its ring where the ring agrees;
        // handed over to the next cascade across a cascade's outer tenth.
        float shadow = 1.0;
        float4 sp = float4(u.shadow_params);
        float4 sa = float4(u.shadow_atlas);
        float3 ns = n_geom * side;
        if (sp.x > 0.0) {
            float snl = clamp(dot(ns, l), 0.0, 1.0);
            float sin_t = sqrt(max(1.0 - snl * snl, 0.0));
            float tan_t = min(sin_t / max(snl, 0.05), 8.0);
            int first = 4;
            for (int ca = 0; ca < 4; ++ca) {
                int kc = 3 - ca;
                float3 qa = cascade_point(float4(u.shadow[kc * 4]), float4(u.shadow[kc * 4 + 1]),
                    float4(u.shadow[kc * 4 + 2]), surface_at);
                if (in_cascade(qa)) {
                    first = kc;
                }
            }
            if (first < 4) {
                float visible = 0.0;
                float left = 1.0;
                float e = sp.y;
                for (int cb = 0; cb < 4; ++cb) {
                    float4 extra = float4(u.shadow[cb * 4 + 3]);
                    float3 q = cascade_point(float4(u.shadow[cb * 4]), float4(u.shadow[cb * 4 + 1]),
                        float4(u.shadow[cb * 4 + 2]), surface_at + ns * (extra.y * (0.5 + 1.5 * sin_t)));
                    if (cb >= first && left > 0.0 && !in_cascade(q)) {
                        visible = visible + left;
                        left = 0.0;
                    }
                    if (cb >= first && left > 0.0) {
                        float radius = clamp(sp.z / extra.y, 1.0, 4.0);
                        float reference = q.z - extra.x * (1.0 + 0.5 * radius * tan_t);
                        float2 origin = float2(float(cb & 1) * sa.x, float(cb / 2) * sa.y);
                        float ku = q.x * 0.5 + 0.5;
                        float kv = 0.5 - q.y * 0.5;
                        float turn = kernel_turn(float2(ku / e + extra.z, extra.w - kv / e));
                        float2 cs = float2(cos(turn) * (radius * e), sin(turn) * (radius * e));
                        float2 sn = float2(-cs.y, cs.x);
                        // The ring's nearest texels first: where they
                        // agree, so would the filter.
                        int agree = 0;
                        for (int k = 0; k < 5; ++k) {
                            float2 d = kernel_tap(k);
                            float ring_u = clamp((floor((ku + d.x * cs.x + d.y * sn.x) / e) + 0.5) * e, 0.5 * e, 1.0 - 0.5 * e);
                            float ring_v = clamp((floor((kv + d.x * cs.y + d.y * sn.y) / e) + 0.5) * e, 0.5 * e, 1.0 - 0.5 * e);
                            float4 nt = shadow_tex.sample(point_samp, float2(ring_u * sa.x + origin.x, ring_v * sa.y + origin.y),
                                level(0.0));
                            if (reference <= unpack_depth(nt)) {
                                agree = agree + 1;
                            }
                        }
                        float lit = agree == 5 ? 1.0 : 0.0;
                        int taps = agree == 5 || agree == 0 ? 0 : 13;
                        float sum = 0.0;
                        for (int k = 0; k < taps; ++k) {
                            float2 d = kernel_tap(k);
                            float tu = (ku + d.x * cs.x + d.y * sn.x) / e - 0.5;
                            float tv = (kv + d.x * cs.y + d.y * sn.y) / e - 0.5;
                            float iu = floor(tu);
                            float iv = floor(tv);
                            float fu = tu - iu;
                            float fv = tv - iv;
                            float u0 = clamp((iu + 0.5) * e, 0.5 * e, 1.0 - 0.5 * e) * sa.x + origin.x;
                            float u1 = clamp((iu + 1.5) * e, 0.5 * e, 1.0 - 0.5 * e) * sa.x + origin.x;
                            float v0 = clamp((iv + 0.5) * e, 0.5 * e, 1.0 - 0.5 * e) * sa.y + origin.y;
                            float v1 = clamp((iv + 1.5) * e, 0.5 * e, 1.0 - 0.5 * e) * sa.y + origin.y;
                            float l00 = reference <= unpack_depth(shadow_tex.sample(point_samp, float2(u0, v0),
                                level(0.0))) ? 1.0 : 0.0;
                            float l10 = reference <= unpack_depth(shadow_tex.sample(point_samp, float2(u1, v0),
                                level(0.0))) ? 1.0 : 0.0;
                            float l01 = reference <= unpack_depth(shadow_tex.sample(point_samp, float2(u0, v1),
                                level(0.0))) ? 1.0 : 0.0;
                            float l11 = reference <= unpack_depth(shadow_tex.sample(point_samp, float2(u1, v1),
                                level(0.0))) ? 1.0 : 0.0;
                            float top = l00 + (l10 - l00) * fu;
                            float bottom = l01 + (l11 - l01) * fu;
                            sum = sum + top + (bottom - top) * fv;
                        }
                        if (taps > 0) {
                            lit = sum / 13.0;
                        }
                        float handed = clamp((max(abs(q.x), abs(q.y)) - 0.9) * 10.0, 0.0, 1.0);
                        visible = visible + left * (1.0 - handed) * lit;
                        left = left * handed;
                        if (cb == 3) {
                            visible = visible + left;
                        }
                    }
                }
                shadow = 1.0 - sp.x * (1.0 - visible);
            }
        }
        // A lightmap's baked sun, past the cascades' reach as well.
        if ((bits & 256u) != 0u) {
            float2 lsize = float4(material.parallax).zw;
            float2 ldx = uv_set(bits, 32u, uv_dx, uv1_dx) * lsize;
            float2 ldy = uv_set(bits, 32u, uv_dy, uv1_dy) * lsize;
            float lfoot = max(length(ldx), length(ldy));
            shadow = min(shadow, sun_from_field(occ_map.y, occ_map.z, occ_map.w, lfoot));
        }
        float3 h = normalize(l + v);
        float nh = max(dot(n, h), 0.0);
        float vh = max(dot(v, h), 0.0);
        float k = pow(1.0 - vh, 5.0);
        float3 fresnel = f0 + (float3(f90) - f0) * k;
        float spec = ggx(nh, a2) * smith(nv, nl, a2);
        float3 brdf = (float3(1.0) - fresnel) * albedo + fresnel * (spec * M_PI_F);
        color = brdf * under * (float4(u.light_color).xyz * (light_dir.w * nl * shadow)) * sun_through;
",
            $b,
            "\
        if (coated) {
            float2 cb = coat_by(n_coat, v, l, coat.x, coat_a2);
            color = color * cb.x + float4(u.light_color).xyz * (light_dir.w * shadow * cb.y) * sun_through;
        }
    }

    // The point and spot lights the cluster this pixel is in lists: each
    // falling off with the square of the distance to nothing at its range,
    // a spot's across its cone's edge. The cluster is the screen's column
    // and row the point falls in and the slice of the log of its depth.
    float4 lparams = float4(u.light_params);
    int listed_first = 0;
    int listed_n = 0;
    if (lparams.x > 0.0) {
        float4 seen = float4(u.cluster_proj0) * in.world.x + float4(u.cluster_proj1) * in.world.y
            + float4(u.cluster_proj2) * in.world.z + float4(u.cluster_proj3);
        float2 at = clamp(seen.xy / max(seen.w, 0.0001) * 0.5 + float2(0.5), float2(0.0), float2(0.9999));
        float4 axis = float4(u.cluster);
        float depth = dot(axis.xyz, in.world) + axis.w;
        float slice = clamp(floor(log2(max(depth, 0.0001)) * lparams.y + lparams.z), 0.0, 23.0);
        int cluster = (int(slice) * 9 + int(at.y * 9.0)) * 16 + int(at.x * 16.0);
        float4 header = light_tex.sample(point_samp, light_map_uv(4096 + cluster / 4, lparams.w),
            level(0.0));
        int hc = cluster & 3;
        float h = hc == 0 ? header.x : (hc == 1 ? header.y : (hc == 2 ? header.z : header.w));
        float hf = floor(h * (1.0 / 256.0));
        listed_first = int(hf);
        listed_n = int(h - hf * 256.0);
    }
    float4 et = float4(0.0);
    for (int k = 0; k < listed_n; ++k) {
        int entry = listed_first + k;
        if (k == 0 || (entry & 7) == 0) {
            et = light_tex.sample(point_samp, light_map_uv(6144 + entry / 8, lparams.w),
                level(0.0));
        }
        int ec = (entry / 2) & 3;
        float pair = ec == 0 ? et.x : (ec == 1 ? et.y : (ec == 2 ? et.z : et.w));
        float even = floor(pair * (1.0 / 1024.0));
        int li = (entry & 1) == 0 ? int(even) : int(pair - even * 1024.0);
        float4 lp = light_tex.sample(point_samp, light_map_uv(li * 4, lparams.w),
            level(0.0));
        float3 to = lp.xyz - in.world;
        float d2 = max(dot(to, to), 0.0001);
        if (d2 < lp.w * lp.w && dot(n, to) > 0.0) {
            float4 lc = light_tex.sample(point_samp, light_map_uv(li * 4 + 1, lparams.w),
                level(0.0));
            if (lc.w < -2.5) {
                // A rectangle: its two half sides.
                float4 ra = light_tex.sample(point_samp, light_map_uv(li * 4 + 2, lparams.w),
                    level(0.0));
                float4 rb = light_tex.sample(point_samp, light_map_uv(li * 4 + 3, lparams.w),
                    level(0.0));
                color = color + rect_lit(in.world, n, v, lp.xyz, lp.w, ra.xyz, rb.xyz, f0, f90, albedo, a2, nv)
                    * under * lc.xyz;
            } else {
                float4 ld = float4(0.0);
                if (lc.w > -1.5) {
                    ld = light_tex.sample(point_samp, light_map_uv(li * 4 + 2, lparams.w),
                        level(0.0));
                }
                float3 ll = to * (1.0 / sqrt(d2));
                float q = d2 / (lp.w * lp.w);
                float window = clamp(1.0 - q * q, 0.0, 1.0);
                float falloff = window * window / max(d2, 0.01);
                float cone = 1.0;
                if (lc.w > -1.5) {
                    float t = clamp((0.0 - dot(ll, ld.xyz) - lc.w) / max(ld.w - lc.w, 0.0001), 0.0, 1.0);
                    cone = t * t;
                }
                if (falloff * cone > 0.0 && dot(n, ll) > 0.0) {
                    // A casting light's share through its view: a spot's one, a
                    // point light's cube face the point lies toward. The point
                    // nudged along its normal by half a texel at its distance,
                    // up to two as the light grazes it, the bias grown with the
                    // slope; a 4x4 tent of comparisons in the view's tile.
                    float shade = 1.0;
                    if (lp.w < 0.0) {
                        float4 rec = light_tex.sample(point_samp, light_map_uv(li * 4 + 3, lparams.w),
                            level(0.0));
                        if (rec.x > 0.5) {
                            float3 fd = surface_at - lp.xyz;
                            float3 fa = abs(fd);
                            int face = 0;
                            if (rec.y > 1.5) {
                                face = fa.x >= fa.y && fa.x >= fa.z ? (fd.x < 0.0 ? 1 : 0)
                                    : (fa.y >= fa.z ? (fd.y < 0.0 ? 3 : 2) : (fd.z < 0.0 ? 5 : 4));
                            }
                            int vi = 5120 + (int(rec.x) - 1 + face) * 6;
                            float4 vparams = light_tex.sample(point_samp, light_map_uv(vi + 5, lparams.w),
                                level(0.0));
                            float3 sn = n_geom * side;
                            float dl = max(length(fd), 0.0001);
                            float snl = clamp(dot(sn, ll), 0.0, 1.0);
                            float ssin = sqrt(max(1.0 - snl * snl, 0.0));
                            float stan = min(ssin / max(snl, 0.05), 8.0);
                            float3 sat = surface_at + sn * (vparams.x * dl * (0.5 + 1.5 * ssin));
                            float4 sr3 = light_tex.sample(point_samp, light_map_uv(vi + 3, lparams.w),
                                level(0.0));
                            float sw = dot(sr3.xyz, sat) + sr3.w;
                            if (sw > 0.0001) {
                                float4 sr0 = light_tex.sample(point_samp, light_map_uv(vi, lparams.w),
                                    level(0.0));
                                float4 sr1 = light_tex.sample(point_samp, light_map_uv(vi + 1, lparams.w),
                                    level(0.0));
                                float4 sr2 = light_tex.sample(point_samp, light_map_uv(vi + 2, lparams.w),
                                    level(0.0));
                                float sx = (dot(sr0.xyz, sat) + sr0.w) / sw;
                                float sy = (dot(sr1.xyz, sat) + sr1.w) / sw;
                                float sz = (dot(sr2.xyz, sat) + sr2.w) / sw;
                                if (max(abs(sx), abs(sy)) < 1.0 && sz >= 0.0 && sz <= 1.0) {
                                    float4 srect = light_tex.sample(point_samp, light_map_uv(vi + 4, lparams.w),
                                        level(0.0));
                                    float e = vparams.z;
                                    float reference = 1.0 - sz - vparams.y * (1.0 + 2.0 * stan) / dl;
                                    float tu = (sx * 0.5 + 0.5) / e - 0.5;
                                    float tv = (0.5 - sy * 0.5) / e - 0.5;
                                    float fu = tu - floor(tu);
                                    float fv = tv - floor(tv);
                                    float bu = (floor(tu) + 0.5) * e;
                                    float bv = (floor(tv) + 0.5) * e;
                                    float sum = 0.0;
                                    for (int j = 0; j < 4; ++j) {
                                        float sv = clamp(bv + (float(j) - 1.0) * e, 0.5 * e, 1.0 - 0.5 * e);
                                        float wv = j == 0 ? 1.0 - fv : (j == 3 ? fv : 1.0);
                                        for (int i = 0; i < 4; ++i) {
                                            float su = clamp(bu + (float(i) - 1.0) * e, 0.5 * e, 1.0 - 0.5 * e);
                                            float wu = i == 0 ? 1.0 - fu : (i == 3 ? fu : 1.0);
                                            float4 st = shadow_tex.sample(point_samp,
                                                float2(srect.x + su * srect.z, srect.y + sv * srect.w),
                                                level(0.0));
                                            if (reference <= unpack_depth(st)) {
                                                sum = sum + wu * wv;
                                            }
                                        }
                                    }
                                    shade = 1.0 - vparams.w * (1.0 - min(sum / 9.0, 1.0));
                                }
                            }
                        }
                    }
                    float3 lb = lit_by(n, v, ll, f0, f90, albedo, a2, nv) * under;
",
            $c,
            "\
                    if (coated) {
                        float2 cl = coat_by(n_coat, v, ll, coat.x, coat_a2);
                        lb = lb * cl.x + float3(cl.y);
                    }
                    color = color + lb * (lc.xyz * (falloff * cone * shade));
                }
            }
        }
    }

    // The environment: its irradiance, and its radiance prefiltered for the
    // roughness, both occluded.
    float3 irradiance = float4(u.sh[0]).xyz + float4(u.sh[1]).xyz * n.y + float4(u.sh[2]).xyz * n.z
        + float4(u.sh[3]).xyz * n.x + float4(u.sh[4]).xyz * (n.x * n.y)
        + float4(u.sh[5]).xyz * (n.y * n.z) + float4(u.sh[6]).xyz * (3.0 * n.z * n.z - 1.0)
        + float4(u.sh[7]).xyz * (n.x * n.z) + float4(u.sh[8]).xyz * (n.x * n.x - n.y * n.y);
    irradiance = max(irradiance, float3(0.0));
    float3 r = n * (2.0 * dot(n, v)) - v;
    float lod = roughness * 5.0;
    float2 dir = env_direction(r);
    float k0 = floor(lod);
    float k1 = min(k0 + 1.0, 5.0);
    float4 ambient = float4(u.ambient);
    // Read only while reflections are on: they weigh it by zero otherwise.
    float3 prefiltered = float3(0.0);
    if (ambient.y > 0.0) {
        float3 e0 = env_tex.sample(linear_samp, env_atlas(dir, k0), level(0.0)).xyz;
        float3 e1 = env_tex.sample(linear_samp, env_atlas(dir, k1), level(0.0)).xyz;
        prefiltered = e0 + (e1 - e0) * (lod - k0);
    }
    float2 ab = env_brdf(roughness, nv);
    float spec_occ = clamp(pow(nv + occlusion, exp2(-16.0 * roughness - 1.0)) - 1.0 + occlusion, 0.0, 1.0);
    // The probes' light where their cascades hold the point (nudged a fifth
    // of a cell along the normal), the environment's for the rest: each
    // cascade, finest first, takes what the finer left of the share, all of
    // it a cell in from its edge, none at the edge; its eight probes about
    // the point trilinearly, each weighed too by how far it lies in front
    // of the surface, one inside geometry by nothing.
    float3 diffuse = irradiance * ambient.x;
    float4 pr_counts = float4(u.probes[3]);
    if (pr_counts.w > 0.0) {
        int pr_per = int(pr_counts.x * pr_counts.y * pr_counts.z);
        float3 pr_light = float3(0.0);
        float pr_left = 1.0;
        for (int pc = 0; pc < 3; ++pc) {
            float4 pr_cascade = float4(u.probes[pc]);
            float pr_spacing = max(pr_cascade.w, 0.0001);
            float3 pr_q = (in.world + n * (pr_spacing * 0.2)) / pr_spacing;
            float3 pr_cell = floor(pr_q);
            float3 pr_hi = pr_cascade.xyz + pr_counts.xyz - float3(2.0);
            bool pr_inside = pr_cell.x >= pr_cascade.x && pr_cell.y >= pr_cascade.y && pr_cell.z >= pr_cascade.z
                && pr_cell.x <= pr_hi.x && pr_cell.y <= pr_hi.y && pr_cell.z <= pr_hi.z;
            if (pr_left > 0.0 && pr_cascade.w > 0.0 && pr_inside) {
                float3 pr_lo = pr_q - pr_cascade.xyz;
                float3 pr_up = pr_cascade.xyz + pr_counts.xyz - float3(1.0) - pr_q;
                float pr_depth = min(min(min(pr_lo.x, pr_lo.y), min(pr_lo.z, pr_up.x)), min(pr_up.y, pr_up.z));
                float3 pr_f = pr_q - pr_cell;
                float3 pr_sum = float3(0.0);
                float pr_weight = 0.0;
                for (int corner = 0; corner < 8; ++corner) {
                    float3 o = float3(float(corner & 1), float((corner >> 1) & 1), float(corner >> 2));
                    float3 pr_at = pr_cell + o;
                    float3 pr_slot = pr_at - pr_counts.xyz * floor(pr_at / pr_counts.xyz);
                    int pi = pc * pr_per + int((pr_slot.z * pr_counts.y + pr_slot.y) * pr_counts.x + pr_slot.x);
                    float4 t0 = light_tex.sample(point_samp, light_map_uv(14336 + pi, pr_counts.w),
                        level(0.0));
                    if (t0.x >= 0.0) {
                        float3 tri3 = mix(float3(1.0) - pr_f, pr_f, o);
                        float3 pr_to = pr_at * pr_spacing - in.world;
                        float front = (dot(pr_to, n) / max(length(pr_to), 0.000001) + 1.0) * 0.5;
                        float pw = tri3.x * tri3.y * tri3.z * (front * front + 0.2);
                        float pr_turn = max(1.0 + dot(probe_ratio(t0.w), n), 0.0);
                        pr_sum = pr_sum + t0.xyz * (pw * pr_turn);
                        pr_weight = pr_weight + pw;
                    }
                }
                if (pr_weight > 0.000001) {
                    float pr_share = pr_left * clamp(pr_depth, 0.0, 1.0);
                    pr_light = pr_light + pr_sum * (pr_share / pr_weight);
                    pr_left = pr_left - pr_share;
                }
            }
        }
        diffuse = pr_light + diffuse * pr_left;
    }
    // The screen's reflection where it found one, faded into the
    // environment's as the surface roughens: the light the fill before
    // drew, its exposure and curve undone; spread over a disc as wide as
    // the surface is rough, each tap as far as it is trusted.
    float3 spec_weight = f0 * ab.x + ab.y * f90;
    float3 reflected = prefiltered * spec_weight * (spec_occ * ambient.y);
    float4 rf = float4(u.reflect);
    float4 ms = float4(0.0);
    float3 mirrored = float3(0.0);
    if (rf.x > 0.0 && min(roughness, coated ? coat_rough : 1.0) < rf.z) {
        float2 rp = float2(in.position.x, in.position.y);
        ms = reflect_tex.sample(linear_samp, float2(rp.x * occ_params.y, rp.y * occ_params.z),
            level(0.0));
        mirrored = (ambient.w > 0.5 ? ms.xyz : untonemap(ms.xyz)) / max(float4(u.camera).w, 0.000001);
        if (roughness < rf.z) {
            float4 bs = ms;
            float spread = 0.1 * roughness / max(occ_params.z, 0.000001);
            if (spread > 0.5) {
                float turn = fract(52.982918 * fract(0.06711056 * rp.x + 0.00583715 * rp.y));
                float4 sum = float4(ms.x * ms.w, ms.y * ms.w, ms.z * ms.w, ms.w);
                for (int k = 0; k < 8; k++) {
                    float spin = (float(k) + turn) * 2.3999632;
                    float rr = spread * sqrt((float(k) + 0.5) / 8.0);
                    float2 tp = rp + float2(cos(spin), sin(spin)) * rr;
                    float4 t = reflect_tex.sample(linear_samp, float2(tp.x * occ_params.y, tp.y * occ_params.z),
                        level(0.0));
                    sum = sum + float4(t.x * t.w, t.y * t.w, t.z * t.w, t.w);
                }
                bs = float4(sum.xyz / max(sum.w, 0.000001), sum.w / 9.0);
            }
            float3 spread_light = (ambient.w > 0.5 ? bs.xyz : untonemap(bs.xyz)) / max(float4(u.camera).w, 0.000001);
            float fade = 1.0 - clamp((roughness - rf.y) / max(rf.z - rf.y, 0.0001), 0.0, 1.0);
            float trust = clamp(bs.w * rf.x * fade, 0.0, 1.0);
            if (trust > 0.0) {
                reflected = reflected + (spread_light * spec_weight - reflected) * trust;
            }
        }
    }
    float3 under_coat = (albedo * diffuse * occlusion
        + albedo * screen.yzw * occ_params.w
        + reflected) * under;
",
            $d,
            "\
    under_coat = under_coat * sky_through;
    // The coat's own reflection, of the environment along its normal's
    // mirror and of the screen, over what it lets through.
    if (coated) {
        float cnv = max(dot(n_coat, v), 0.0001);
        float coat_through = 1.0 - (0.04 + 0.96 * pow(1.0 - cnv, 5.0)) * coat.x;
        float3 cr = n_coat * (2.0 * dot(n_coat, v)) - v;
        float clod = coat_rough * 5.0;
        float2 cdir = env_direction(cr);
        float c0 = floor(clod);
        float c1 = min(c0 + 1.0, 5.0);
        float3 seen = float3(0.0);
        if (ambient.y > 0.0) {
            float3 ce0 = env_tex.sample(linear_samp, env_atlas(cdir, c0), level(0.0)).xyz;
            float3 ce1 = env_tex.sample(linear_samp, env_atlas(cdir, c1), level(0.0)).xyz;
            seen = ce0 + (ce1 - ce0) * (clod - c0);
        }
        float2 cab = env_brdf(coat_rough, cnv);
        float coat_weight = (0.04 * cab.x + cab.y) * coat.x;
        float3 coat_reflected = seen * coat_weight * (spec_occ * ambient.y);
        if (rf.x > 0.0 && coat_rough < rf.z) {
            float cfade = 1.0 - clamp((coat_rough - rf.y) / max(rf.z - rf.y, 0.0001), 0.0, 1.0);
            float ctrust = clamp(ms.w * rf.x * cfade, 0.0, 1.0);
            if (ctrust > 0.0) {
                coat_reflected = coat_reflected + (mirrored * coat_weight - coat_reflected) * ctrust;
            }
        }
        under_coat = under_coat * coat_through + coat_reflected * sky_through;
    }
    color = color + under_coat + emissive;
    // The cascade debug view: each cascade's fragments tinted.
    float4 debug_sp = float4(u.shadow_params);
    if (debug_sp.x > 0.0 && debug_sp.w > 0.5) {
        int tint_c = 4;
        for (int ct = 0; ct < 4; ++ct) {
            int kt = 3 - ct;
            float3 qt = cascade_point(float4(u.shadow[kt * 4]), float4(u.shadow[kt * 4 + 1]),
                float4(u.shadow[kt * 4 + 2]), in.world);
            if (in_cascade(qt)) {
                tint_c = kt;
            }
        }
        if (tint_c == 0) {
            color = color * float3(1.0, 0.35, 0.35);
        } else if (tint_c == 1) {
            color = color * float3(0.35, 1.0, 0.35);
        } else if (tint_c == 2) {
            color = color * float3(0.35, 0.35, 1.0);
        } else if (tint_c == 3) {
            color = color * float3(1.0, 1.0, 0.35);
        }
    }
    c = color * camera.w;
    if (ambient.w < 0.5) {
        c = tonemap(c);
    }
}
if (mode.x > 0.5 && float4(u.ambient).w > 0.5) {
    c = untonemap(c);
}
float4 fog_color = float4(u.fog);
float fog_start = float4(u.ambient).z;
float fog_k = float4(u.light_color).w;
float fog_through = max(distance - fog_start, 0.0);
float fog_depth = fog_color.w * fog_through;
if (fog_k > 0.0 && fog_through > 0.0) {
    float fog_y0 = camera.y + (in.world.y - camera.y) * (min(fog_start, distance) / max(distance, 1e-6));
    float fog_a = fog_k * (in.world.y - fog_y0);
    float fog_shape = 1.0 - 0.5 * fog_a;
    if (abs(fog_a) >= 1e-4) {
        fog_shape = (1.0 - exp(-fog_a)) / fog_a;
    }
    fog_depth = fog_depth * exp(min(-fog_k * (fog_y0 - float4(u.motion).y), 80.0)) * fog_shape;
}
float fog = 1.0 - exp(-fog_depth);
c = c + (fog_color.xyz - c) * fog;

// Premultiplied linear light: the target's sRGB format encodes it, or a
// picture past white holds it for its last pass to tone map.
if (float4(u.ambient).w > 0.5) {
    c = min(max(c, float3(0.0)), float3(60000.0));
} else {
    c = clamp(c, 0.0, 1.0);
}
return float4(c * a, a);"
        )
    };
}

/// The mesh program's fragment where its draw takes no path but the sun's
/// and the sky's: no map, mask, fade or sprite, no shadow, no listed light,
/// no occlusion, reflection or fog. Each step is the full fragment's, those
/// it would weigh by zero or one left out.
const SCENE_LIT_FRAGMENT_BODY: &str = "\
float4 mode = float4(material.mode);
uint bits = uint(mode.w);
float3 n_geom = normalize(in.normal);
float4 base = float4(material.base_color);
float tint_a = in.color.a;
base = float4(base.xyz * (in.color.xyz / tint_a), base.w * tint_a);
float a = tint_a;
float4 camera = float4(u.camera);
float3 to_eye = camera.xyz - in.world;
float distance = length(to_eye);
float3 c = base.xyz;
float3 v = to_eye / max(distance, 0.000001);
float side = 1.0;
if ((bits & 2u) != 0u && dot(n_geom, v) < 0.0) {
    side = -1.0;
}
float3 n = n_geom * side;
float4 params = float4(material.params);
float metallic = clamp(params.x, 0.0, 1.0);
float roughness = clamp(params.y, 0.045, 1.0);
float3 emissive = float4(material.emissive).xyz;

// A turned-down specular dims a dielectric's reflection, at every angle; a
// metal's stays. A dielectric that reflects none is lit by its diffuse
// alone, without the specular's sums: the material is the draw's, so the
// branch is uniform and its derivatives may be taken inside.
float specular = 1.0 - float4(material.emissive).w;
float3 albedo = c * (1.0 - metallic);
float4 light_dir = float4(u.light_dir);
float3 l = light_dir.xyz;
float nl = max(dot(n, l), 0.0);
float3 color = albedo * (float4(u.light_color).xyz * (light_dir.w * nl));
if (specular > 0.0 || metallic > 0.0) {
    float3 n_dx = dfdx(n_geom);
    float3 n_dy = dfdy(n_geom);
    float3 f0 = float3(0.04 * specular) + (c - float3(0.04 * specular)) * metallic;
    float f90 = specular + (1.0 - specular) * metallic;
    float alpha = roughness * roughness;
    float variance = 0.15 * (dot(n_dx, n_dx) + dot(n_dy, n_dy));
    float a2 = clamp(alpha * alpha + min(2.0 * variance, 0.2), 0.0, 1.0);
    float nv = max(dot(n, v), 0.0001);
    color = float3(0.0);
    if (nl > 0.0) {
        float3 h = normalize(l + v);
        float nh = max(dot(n, h), 0.0);
        float vh = max(dot(v, h), 0.0);
        float k = pow(1.0 - vh, 5.0);
        float3 fresnel = f0 + (float3(f90) - f0) * k;
        float spec = ggx(nh, a2) * smith(nv, nl, a2);
        float3 brdf = (float3(1.0) - fresnel) * albedo + fresnel * (spec * M_PI_F);
        color = brdf * (float4(u.light_color).xyz * (light_dir.w * nl));
    }
}

float3 irradiance = float4(u.sh[0]).xyz + float4(u.sh[1]).xyz * n.y + float4(u.sh[2]).xyz * n.z
    + float4(u.sh[3]).xyz * n.x + float4(u.sh[4]).xyz * (n.x * n.y)
    + float4(u.sh[5]).xyz * (n.y * n.z) + float4(u.sh[6]).xyz * (3.0 * n.z * n.z - 1.0)
    + float4(u.sh[7]).xyz * (n.x * n.z) + float4(u.sh[8]).xyz * (n.x * n.x - n.y * n.y);
irradiance = max(irradiance, float3(0.0));
float4 ambient = float4(u.ambient);
color = color + albedo * irradiance * ambient.x + emissive;
c = color * camera.w;
if (ambient.w < 0.5) {
    c = tonemap(c);
}

// Premultiplied linear light: the target's sRGB format encodes it, or a
// picture past white holds it for its last pass to tone map.
if (ambient.w > 0.5) {
    c = min(max(c, float3(0.0)), float3(60000.0));
} else {
    c = clamp(c, 0.0, 1.0);
}
return float4(c * a, a);";

const SCENE_BEHIND_FRAGMENT_BODY: &str = "\
float2 ndc = in.ndc;
float2 uv = float2(ndc.x * 0.5 + 0.5, 0.5 - ndc.y * 0.5);
return source_tex.sample(linear_samp, uv, level(0.0));";

/// The blurred levels of the picture under the glass packed into their
/// atlas: which level the atlas's texel holds, brought down from the
/// half-size level (slot 7) by a box of one, four or sixteen bilinear taps.
const SCENE_BEHIND_BLUR_FRAGMENT_BODY: &str = "\
float4 occ = float4(u.occlusion);
float2 texel = occ.yz;
float2 size = float2(1.0) / texel;
float2 atlas = ceil(size * float2(0.5, 0.75));
float2 ndc = in.ndc;
float2 uv = float2(ndc.x * 0.5 + 0.5, 0.5 - ndc.y * 0.5);
float2 a = uv * atlas;
int k = 4;
if (a.y < size.y * 0.5) {
    k = 1;
} else if (a.x < size.x * 0.25) {
    k = 2;
} else if (a.x < size.x * 0.375) {
    k = 3;
}
float2 corner = k == 1 ? float2(0.0)
    : (k == 2 ? float2(0.0, 0.5) : (k == 3 ? float2(0.25, 0.5) : float2(0.375, 0.5))) * size;
float2 extent = size * (k == 1 ? 0.5 : (k == 2 ? 0.25 : (k == 3 ? 0.125 : 0.0625)));
float2 p = (a - corner) / extent;
if (p.x > 1.0 || p.y > 1.0) {
    return float4(0.0);
}
float2 half_texel = float2(1.0) / max(floor(size * 0.5), float2(1.0));
int n = k == 4 ? 4 : (k == 3 ? 2 : 1);
float4 sum = float4(0.0);
for (int j = 0; j < n; ++j) {
    for (int i = 0; i < n; ++i) {
        float2 o = float2(float(2 * i - (n - 1)), float(2 * j - (n - 1)));
        sum = sum + source_tex.sample(linear_samp, p + o * half_texel,
            level(0.0));
    }
}
return sum / float(n * n);";

/// The glass program's fragment past the mesh program's head (and, over a
/// skinned mesh, its face test).
macro_rules! scene_glass_rest {
    () => {
    "\
float4 camera = float4(u.camera);
float4 occ_params = float4(u.occlusion);
float2 texel = occ_params.yz;
float2 here = in.position.xy * texel;
// Hidden where the view's depth holds something nearer.
float4 cw = float4(u.view_proj0) * in.world.x + float4(u.view_proj1) * in.world.y
    + float4(u.view_proj2) * in.world.z + float4(u.view_proj3);
float z = cw.z / max(cw.w, 1e-9);
float held = 1.0 - unpack_depth(reflect_tex.sample(linear_samp, (floor(here / texel) + float2(0.5)) * texel,
    level(0.0)));
if (held > z + 0.0000001) {
    discard_fragment();
    return float4(0.0);
}
float3 to_eye = camera.xyz - in.world;
float dist = max(length(to_eye), 0.000001);
float3 v = to_eye / dist;
float side = 1.0;
if ((bits & 2u) != 0u && dot(n_geom, v) < 0.0) {
    side = -1.0;
}
float3 n = n_geom * side;
float tint_a = in.color.a;
if (tint_a <= 0.0) {
    discard_fragment();
    return float4(0.0);
}
float4 base4 = float4(material.base_color) * vertex_color;
if ((bits & 512u) == 0u) {
    base4 = base_tex.sample(material_samp, uv_set(bits, 4u, in.uv, uv1),
        gradient2d(uv_set(bits, 4u, uv_dx, uv1_dx), uv_set(bits, 4u, uv_dy, uv1_dy))) * base4;
}
float3 base = base4.xyz * (in.color.xyz / tint_a);
float4 params = float4(material.params);
bool flowing = (bits & 262144u) != 0u;
// Flowing water: how far the view goes through it to what lies under it,
// from the view's depth there along the ray from the eye.
float under = 0.0;
if (flowing) {
    float4 ce = float4(u.view_proj0) * camera.x + float4(u.view_proj1) * camera.y
        + float4(u.view_proj2) * camera.z + float4(u.view_proj3);
    float3 past = camera.xyz - v;
    float4 ahead = float4(u.view_proj0) * past.x + float4(u.view_proj1) * past.y
        + float4(u.view_proj2) * past.z + float4(u.view_proj3);
    float4 vd = ahead - ce;
    float den = vd.z - held * vd.w;
    float tb = 1000.0;
    // Nothing there (the far plane, reversed): as far as water reaches.
    if (held > 0.0000001 && abs(den) > 1e-12) {
        tb = (held * ce.w - ce.z) / den;
    }
    under = clamp(tb - dist, 0.0, 1000.0);
}
// Its normal: the material's map, or flowing water's ripples, each read
// where the flow has slid it, half a cycle apart, the one about to restart
// faded out; their height the foam's grain.
float mapped = 0.0;
float3 tn = float3(0.0, 0.0, 1.0);
float grain = 0.0;
if (flowing) {
    float4 fw = float4(material.flow[0]);
    float4 fx = float4(material.flow[1]);
    float2 flow = float2(1.0, 0.0);
    if ((bits & 8192u) == 0u) {
        flow = emissive_tex.sample(material_samp, in.uv, gradient2d(uv_dx, uv_dy)).xy * 2.0 - float2(1.0);
    }
    float t0 = float4(u.wind[1]).z;
    float t1 = fract(t0 + 0.5);
    float w0 = 1.0 - abs(2.0 * t0 - 1.0);
    float2 ru = in.uv * fx.x;
    float o0 = (t0 - 0.5) * fw.w * fx.x;
    float o1 = (t1 - 0.5) * fw.w * fx.x;
    float4 m0 = normal_tex.sample(material_samp, ru - flow * o0, gradient2d(uv_dx * fx.x, uv_dy * fx.x));
    float4 m1 = normal_tex.sample(material_samp, ru - flow * o1, gradient2d(uv_dx * fx.x, uv_dy * fx.x));
    float4 m = m0 * w0 + m1 * (1.0 - w0);
    tn = float3((m.x * 2.0 - 1.0) * params.z, (m.y * 2.0 - 1.0) * params.z, m.z * 2.0 - 1.0);
    grain = m.w;
    mapped = 1.0;
} else if ((bits & 1u) != 0u) {
    float4 m = normal_tex.sample(material_samp, uv_set(bits, 16u, in.uv, uv1),
        gradient2d(uv_set(bits, 16u, uv_dx, uv1_dx), uv_set(bits, 16u, uv_dy, uv1_dy)));
    tn = float3((m.x * 2.0 - 1.0) * params.z, (m.y * 2.0 - 1.0) * params.z, m.z * 2.0 - 1.0);
    mapped = 1.0;
}
if (mapped > 0.5) {
    float3 t = in.tangent.xyz * side;
    t = t - n * dot(n, t);
    float tl = length(t);
    if (tl > 0.000001) {
        t = t / tl;
        float3 b = cross(n, t) * (in.tangent.w * side);
        n = normalize(t * tn.x + b * tn.y + n * tn.z);
    }
}
float4 mr = float4(1.0);
if ((bits & 1024u) == 0u) {
    mr = mr_tex.sample(material_samp, uv_set(bits, 8u, in.uv, uv1),
        gradient2d(uv_set(bits, 8u, uv_dx, uv1_dx), uv_set(bits, 8u, uv_dy, uv1_dy)));
}
float roughness = clamp(params.y * mr.y, 0.045, 1.0);
float4 gl = float4(material.glass);
float transmission = clamp(gl.x, 0.0, 1.0);
float ior = max(gl.y, 1.0);
float r0 = (ior - 1.0) / (ior + 1.0);
float f0 = r0 * r0;
float nv = max(dot(n, v), 0.0001);

// The way the ray bends into the glass, and where it leaves it: only what
// lies behind the glass shows through it.
float eta = 1.0 / ior;
float kr = max(1.0 - eta * eta * (1.0 - nv * nv), 0.0);
float3 bent = v * (-eta) + n * (eta * nv - sqrt(kr));
float through_cos = max(-dot(bent, n), 0.2);
float2 uv = here;
// Water bends what lies under it no farther than it is deep.
float thickness = gl.z;
if (flowing) {
    thickness = min(thickness, under);
}
if (thickness > 0.0) {
    float3 ex = in.world + bent * thickness;
    float4 q = float4(u.view_proj0) * ex.x + float4(u.view_proj1) * ex.y
        + float4(u.view_proj2) * ex.z + float4(u.view_proj3);
    if (q.w > 0.000001) {
        float2 bent_uv = float2(q.x / q.w * 0.5 + 0.5, 0.5 - q.y / q.w * 0.5);
        float there = 1.0 - unpack_depth(reflect_tex.sample(linear_samp,
            (floor(bent_uv / texel) + float2(0.5)) * texel, level(0.0)));
        if (there <= z) {
            uv = bent_uv;
        }
    }
}
// What lies there, blurred on a disc by the roughness: through the level
// whose texels the disc spans two of and the next, mixed between (the
// picture itself in slot 7, its blurred levels in the atlas in slot 3).
float radius = roughness * roughness * 32.0;
float3 seen = float3(0.0);
if (radius < 0.75) {
    seen = ao_tex.sample(linear_samp, uv, level(0.0)).xyz;
} else {
    float blevel = min(log2(max(radius * 0.5, 1.0)), 4.0);
    float lk = floor(blevel);
    float lw = blevel - lk;
    float2 bsize = float2(1.0) / texel;
    float2 batlas = ceil(bsize * float2(0.5, 0.75));
    // The two levels' places in the atlas (the first unread at the
    // picture's own level).
    float2 lo_corner = lk < 1.5 ? float2(0.0)
        : (lk < 2.5 ? float2(0.0, 0.5) : (lk < 3.5 ? float2(0.25, 0.5) : float2(0.375, 0.5))) * bsize;
    float2 lo_extent = bsize * (lk < 1.5 ? 0.5 : (lk < 2.5 ? 0.25 : (lk < 3.5 ? 0.125 : 0.0625)));
    float hk = lk + 1.0;
    float2 hi_corner = hk < 1.5 ? float2(0.0)
        : (hk < 2.5 ? float2(0.0, 0.5) : (hk < 3.5 ? float2(0.25, 0.5) : float2(0.375, 0.5))) * bsize;
    float2 hi_extent = bsize * (hk < 1.5 ? 0.5 : (hk < 2.5 ? 0.25 : (hk < 3.5 ? 0.125 : 0.0625)));
    bool both = lk < 4.0 && lw > 0.0;
    // Each level's place in the atlas's coordinates, and the bounds a tap
    // keeps within there, half a texel in from its edges.
    float2 lo_at = lo_corner / batlas;
    float2 lo_size = lo_extent / batlas;
    float2 lo_min = (lo_corner + float2(0.5)) / batlas;
    float2 lo_max = max(lo_corner + lo_extent - float2(0.5), lo_corner + float2(0.5)) / batlas;
    float2 hi_at = hi_corner / batlas;
    float2 hi_size = hi_extent / batlas;
    float2 hi_min = (hi_corner + float2(0.5)) / batlas;
    float2 hi_max = max(hi_corner + hi_extent - float2(0.5), hi_corner + float2(0.5)) / batlas;
    float3 lo_seen = float3(0.0);
    float3 hi_seen = float3(0.0);
    for (int i = 0; i < 8; ++i) {
        float r = sqrt((float(i) + 0.5) / 8.0) * radius;
        float ang = float(i) * 2.399963;
        float2 at = uv + float2(cos(ang) * r * texel.x, sin(ang) * r * texel.y);
        if (lk < 0.5) {
            lo_seen = lo_seen + ao_tex.sample(linear_samp, at, level(0.0)).xyz * 0.125;
        } else {
            lo_seen = lo_seen + occlusion_tex.sample(material_samp, clamp(lo_at + at * lo_size, lo_min, lo_max),
                level(0.0)).xyz * 0.125;
        }
        // The next level, its texels twice as wide, takes half the taps.
        if (both && i < 4) {
            float hr = sqrt((float(i) + 0.5) / 4.0) * radius;
            float hang = float(i) * 2.399963 + 1.2;
            float2 hat = uv + float2(cos(hang) * hr * texel.x, sin(hang) * hr * texel.y);
            hi_seen = hi_seen + occlusion_tex.sample(material_samp, clamp(hi_at + hat * hi_size, hi_min, hi_max),
                level(0.0)).xyz * 0.25;
        }
    }
    seen = lk < 4.0 && lw > 0.0 ? mix(lo_seen, hi_seen, lw) : lo_seen;
}
float4 ambient = float4(u.ambient);
bool hdr = ambient.w > 0.5;
if (!hdr) {
    seen = untonemap(seen);
}
float fresnel_v = f0 + (1.0 - f0) * pow(1.0 - nv, 5.0);
// A pane's tint along its slant; water's per unit of it the view passes
// through.
float path = 1.0 / through_cos;
if (flowing) {
    path = under;
}
float3 tint = float3(pow(max(base.x, 0.0001), path), pow(max(base.y, 0.0001), path), pow(max(base.z, 0.0001), path));
float foam = 0.0;
if (flowing) {
    float shallow = clamp(1.0 - under / 0.35, 0.0, 1.0);
    foam = clamp((shallow + grain - 1.0) * 2.0 * float4(material.flow[1]).y, 0.0, 1.0);
}
float3 passed = seen * tint * (transmission * (1.0 - fresnel_v) * (1.0 - foam));

// Its own light: the sun's highlight and what the rest diffuses, the
// environment's reflection and diffuse light.
float3 albedo = base * (1.0 - transmission);
float alpha = roughness * roughness;
float a2 = alpha * alpha;
float4 light_dir = float4(u.light_dir);
float3 l = light_dir.xyz;
float3 own = float3(0.0);
float nl = max(dot(n, l), 0.0);
float shadow = 0.0;
if (light_dir.w > 0.0 && (nl > 0.0 || flowing)) {
    shadow = 1.0;
    float4 sp = float4(u.shadow_params);
    if (sp.x > 0.0) {
        int kc = 4;
        float3 sq = float3(0.0);
        for (int ca = 0; ca < 4; ++ca) {
            int kt = 3 - ca;
            float3 qt = cascade_point(float4(u.shadow[kt * 4]), float4(u.shadow[kt * 4 + 1]),
                float4(u.shadow[kt * 4 + 2]), in.world);
            if (in_cascade(qt)) {
                kc = kt;
                sq = qt;
            }
        }
        if (kc < 4) {
            float4 sa = float4(u.shadow_atlas);
            float e = sp.y;
            float tu = clamp((floor((sq.x * 0.5 + 0.5) / e) + 0.5) * e, 0.5 * e, 1.0 - 0.5 * e);
            float tv = clamp((floor((0.5 - sq.y * 0.5) / e) + 0.5) * e, 0.5 * e, 1.0 - 0.5 * e);
            float2 st = float2((float(kc & 1) + tu) * sa.x, (float(kc / 2) + tv) * sa.y);
            float reference = sq.z - float4(u.shadow[kc * 4 + 3]).x;
            float held_depth = unpack_depth(shadow_tex.sample(point_samp, st, level(0.0)));
            shadow = reference <= held_depth ? 1.0 : 1.0 - sp.x;
        }
    }
}
if (light_dir.w > 0.0 && nl > 0.0) {
    float3 h = normalize(l + v);
    float nh = max(dot(n, h), 0.0);
    float vh = max(dot(v, h), 0.0);
    float fresnel = f0 + (1.0 - f0) * pow(1.0 - vh, 5.0);
    float spec = ggx(nh, a2) * smith(nv, nl, a2) * M_PI_F;
    float e = light_dir.w * nl * shadow;
    own = (float3(fresnel * spec) + albedo * (1.0 - fresnel)) * float4(u.light_color).xyz * e;
}
// The point, spot and rectangle lights the cluster it is in lists, as the
// sun is: each falling off to nothing at its range, a spot's across its
// cone's edge, a rectangle's as a mesh takes it; a casting light's shadow
// one texel of its view.
float4 lparams = float4(u.light_params);
int listed_first = 0;
int listed_n = 0;
if (lparams.x > 0.0) {
    float4 seen_at = float4(u.cluster_proj0) * in.world.x + float4(u.cluster_proj1) * in.world.y
        + float4(u.cluster_proj2) * in.world.z + float4(u.cluster_proj3);
    float2 at = clamp(seen_at.xy / max(seen_at.w, 0.0001) * 0.5 + float2(0.5), float2(0.0), float2(0.9999));
    float4 axis = float4(u.cluster);
    float depth = dot(axis.xyz, in.world) + axis.w;
    float slice = clamp(floor(log2(max(depth, 0.0001)) * lparams.y + lparams.z), 0.0, 23.0);
    int cluster = (int(slice) * 9 + int(at.y * 9.0)) * 16 + int(at.x * 16.0);
    float4 header = light_tex.sample(point_samp, light_map_uv(4096 + cluster / 4, lparams.w),
        level(0.0));
    int hc = cluster & 3;
    float hd = hc == 0 ? header.x : (hc == 1 ? header.y : (hc == 2 ? header.z : header.w));
    float hf = floor(hd * (1.0 / 256.0));
    listed_first = int(hf);
    listed_n = int(hd - hf * 256.0);
}
float4 et = float4(0.0);
for (int k = 0; k < listed_n; ++k) {
    int entry = listed_first + k;
    if (k == 0 || (entry & 7) == 0) {
        et = light_tex.sample(point_samp, light_map_uv(6144 + entry / 8, lparams.w),
            level(0.0));
    }
    int ec = (entry / 2) & 3;
    float pair = ec == 0 ? et.x : (ec == 1 ? et.y : (ec == 2 ? et.z : et.w));
    float even = floor(pair * (1.0 / 1024.0));
    int li = (entry & 1) == 0 ? int(even) : int(pair - even * 1024.0);
    float4 lp = light_tex.sample(point_samp, light_map_uv(li * 4, lparams.w),
        level(0.0));
    float3 to = lp.xyz - in.world;
    float d2 = max(dot(to, to), 0.0001);
    if (d2 < lp.w * lp.w && dot(n, to) > 0.0) {
        float4 lc = light_tex.sample(point_samp, light_map_uv(li * 4 + 1, lparams.w),
            level(0.0));
        if (lc.w < -2.5) {
            float4 ra = light_tex.sample(point_samp, light_map_uv(li * 4 + 2, lparams.w),
                level(0.0));
            float4 rb = light_tex.sample(point_samp, light_map_uv(li * 4 + 3, lparams.w),
                level(0.0));
            own = own + rect_lit(in.world, n, v, lp.xyz, lp.w, ra.xyz, rb.xyz, float3(f0), 1.0, albedo, a2, nv)
                * lc.xyz;
        } else {
            float4 ld = float4(0.0);
            if (lc.w > -1.5) {
                ld = light_tex.sample(point_samp, light_map_uv(li * 4 + 2, lparams.w),
                    level(0.0));
            }
            float3 ll = to * (1.0 / sqrt(d2));
            float q = d2 / (lp.w * lp.w);
            float window = clamp(1.0 - q * q, 0.0, 1.0);
            float falloff = window * window / max(d2, 0.01);
            float cone = 1.0;
            if (lc.w > -1.5) {
                float t = clamp((0.0 - dot(ll, ld.xyz) - lc.w) / max(ld.w - lc.w, 0.0001), 0.0, 1.0);
                cone = t * t;
            }
            float lnl = max(dot(n, ll), 0.0);
            // A casting light through its shadow view: one texel's
            // comparison, biased as a surface facing it is.
            if (lp.w < 0.0 && falloff * cone > 0.0 && lnl > 0.0) {
                float4 rec = light_tex.sample(point_samp, light_map_uv(li * 4 + 3, lparams.w),
                    level(0.0));
                if (rec.x > 0.5) {
                    float3 fd = in.world - lp.xyz;
                    float3 fa = abs(fd);
                    int face = 0;
                    if (rec.y > 1.5) {
                        face = fa.x >= fa.y && fa.x >= fa.z ? (fd.x < 0.0 ? 1 : 0)
                            : (fa.y >= fa.z ? (fd.y < 0.0 ? 3 : 2) : (fd.z < 0.0 ? 5 : 4));
                    }
                    int vi = 5120 + (int(rec.x) - 1 + face) * 6;
                    float4 vparams = light_tex.sample(point_samp, light_map_uv(vi + 5, lparams.w),
                        level(0.0));
                    float4 sr3 = light_tex.sample(point_samp, light_map_uv(vi + 3, lparams.w),
                        level(0.0));
                    float sw = dot(sr3.xyz, in.world) + sr3.w;
                    if (sw > 0.0001) {
                        float4 sr0 = light_tex.sample(point_samp, light_map_uv(vi, lparams.w),
                            level(0.0));
                        float4 sr1 = light_tex.sample(point_samp, light_map_uv(vi + 1, lparams.w),
                            level(0.0));
                        float4 sr2 = light_tex.sample(point_samp, light_map_uv(vi + 2, lparams.w),
                            level(0.0));
                        float sx = (dot(sr0.xyz, in.world) + sr0.w) / sw;
                        float sy = (dot(sr1.xyz, in.world) + sr1.w) / sw;
                        float sz = (dot(sr2.xyz, in.world) + sr2.w) / sw;
                        if (max(abs(sx), abs(sy)) < 1.0 && sz >= 0.0 && sz <= 1.0) {
                            float4 srect = light_tex.sample(point_samp, light_map_uv(vi + 4, lparams.w),
                                level(0.0));
                            float se = vparams.z;
                            float dl = max(length(fd), 0.0001);
                            float sref = 1.0 - sz - vparams.y / dl;
                            float su = clamp((floor((sx * 0.5 + 0.5) / se) + 0.5) * se, 0.5 * se, 1.0 - 0.5 * se);
                            float sv = clamp((floor((0.5 - sy * 0.5) / se) + 0.5) * se, 0.5 * se, 1.0 - 0.5 * se);
                            float sheld = unpack_depth(shadow_tex.sample(point_samp,
                                float2(srect.x + su * srect.z, srect.y + sv * srect.w),
                                level(0.0)));
                            if (sref > sheld) {
                                falloff = falloff * (1.0 - vparams.w);
                            }
                        }
                    }
                }
            }
            if (falloff * cone > 0.0 && lnl > 0.0) {
                float3 lh = normalize(ll + v);
                float lnh = max(dot(n, lh), 0.0);
                float lvh = max(dot(v, lh), 0.0);
                float lfresnel = f0 + (1.0 - f0) * pow(1.0 - lvh, 5.0);
                float lspec = ggx(lnh, a2) * smith(nv, lnl, a2) * M_PI_F;
                own = own + (float3(lfresnel * lspec) + albedo * (1.0 - lfresnel)) * lc.xyz
                    * (lnl * falloff * cone);
            }
        }
    }
}
float3 rr = n * (2.0 * dot(n, v)) - v;
float2 rab = env_brdf(roughness, nv);
float rweight = f0 * rab.x + rab.y;
float3 reflected = float3(0.0);
if (ambient.y > 0.0) {
    float lod = roughness * 5.0;
    float2 dir = env_direction(rr);
    float k0 = floor(lod);
    float k1 = min(k0 + 1.0, 5.0);
    float3 e0 = env_tex.sample(linear_samp, env_atlas(dir, k0), level(0.0)).xyz;
    float3 e1 = env_tex.sample(linear_samp, env_atlas(dir, k1), level(0.0)).xyz;
    reflected = (e0 + (e1 - e0) * (lod - k0)) * (rweight * ambient.y);
}
// The screen's reflection: a march ralong the mirrored ray through the
// view's depth, what it crosses taken from the picture behind the glass
// (its exposure and curve undone), in place of the environment's as far as
// it is trusted, faded into it as the glass roughens.
float4 rf = float4(u.reflect);
if (rf.x > 0.0 && rf.w > 0.0 && roughness < rf.z) {
    // Steps growing with the square of their count: fine near the glass,
    // where what it mirrors is sharpest.
    float rreach = rf.w;
    float rjit = fract(52.982918 * fract(0.06711056 * in.position.x + 0.00583715 * in.position.y));
    float rprev = z;
    float rtrust = 0.0;
    float3 rfound = float3(0.0);
    float rgo = 1.0;
    for (int k = 0; k < 16; ++k) {
        float ralong = (float(k) + rjit) / 16.0;
        float3 rpos = in.world + rr * (rreach * ralong * ralong);
        float4 rclip = float4(u.view_proj0) * rpos.x + float4(u.view_proj1) * rpos.y
            + float4(u.view_proj2) * rpos.z + float4(u.view_proj3);
        if (rclip.w <= 0.000001) {
            rgo = 0.0;
        }
        float2 ruv = float2(rclip.x / max(rclip.w, 0.000001) * 0.5 + 0.5,
            0.5 - rclip.y / max(rclip.w, 0.000001) * 0.5);
        if (ruv.x < 0.0 || ruv.y < 0.0 || ruv.x > 1.0 || ruv.y > 1.0) {
            rgo = 0.0;
        }
        if (rgo > 0.5) {
            float rz = rclip.z / rclip.w;
            float rheld = 1.0 - unpack_depth(reflect_tex.sample(linear_samp, (floor(ruv / texel) + float2(0.5)) * texel,
                level(0.0)));
            if (rz < rheld && rheld - rz <= 2.0 * (rprev - rz) + 0.0000001) {
                float redge = min(min(ruv.x, 1.0 - ruv.x), min(ruv.y, 1.0 - ruv.y));
                rtrust = clamp(redge * 10.0, 0.0, 1.0) * (1.0 - ralong * ralong);
                float3 rlight = ao_tex.sample(linear_samp, ruv, level(0.0)).xyz;
                rfound = (ambient.w > 0.5 ? rlight : untonemap(rlight)) / max(camera.w, 0.000001);
                rgo = 0.0;
            }
            rprev = rz;
        }
    }
    float rfade = 1.0 - clamp((roughness - rf.y) / max(rf.z - rf.y, 0.0001), 0.0, 1.0);
    float rk = clamp(rtrust * rf.x * rfade, 0.0, 1.0);
    reflected = reflected + (rfound * rweight - reflected) * rk;
}
own = own + reflected;
float3 irradiance = float4(u.sh[0]).xyz + float4(u.sh[1]).xyz * n.y + float4(u.sh[2]).xyz * n.z
    + float4(u.sh[3]).xyz * n.x + float4(u.sh[4]).xyz * (n.x * n.y)
    + float4(u.sh[5]).xyz * (n.y * n.z) + float4(u.sh[6]).xyz * (3.0 * n.z * n.z - 1.0)
    + float4(u.sh[7]).xyz * (n.x * n.z) + float4(u.sh[8]).xyz * (n.x * n.x - n.y * n.y);
irradiance = max(irradiance, float3(0.0));
own = own + albedo * irradiance * (ambient.x * (1.0 - fresnel_v));
// What deep water scatters back of the light falling into it, where it
// does not let what lies under it through; and its foam, lit.
if (flowing) {
    float4 deep = float4(material.flow[0]);
    float up = light_dir.w * max(l.y, 0.0) * shadow;
    float3 lit = irradiance * ambient.x + float4(u.light_color).xyz * up;
    own = own + (deep.xyz * (float3(1.0) - tint) * ((1.0 - fresnel_v) * (1.0 - foam)) + float3(0.8 * foam)) * lit;
}
// Its own light fogged as far as it is; what lies behind is already.
float4 fog_color = float4(u.fog);
float fog_start = ambient.z;
float fog_k = float4(u.light_color).w;
float fog_through = max(dist - fog_start, 0.0);
float fog_depth = fog_color.w * fog_through;
if (fog_k > 0.0 && fog_through > 0.0) {
    float fog_y0 = camera.y + (in.world.y - camera.y) * (min(fog_start, dist) / max(dist, 1e-6));
    float fog_a = fog_k * (in.world.y - fog_y0);
    float fog_shape = 1.0 - 0.5 * fog_a;
    if (abs(fog_a) >= 1e-4) {
        fog_shape = (1.0 - exp(-fog_a)) / fog_a;
    }
    fog_depth = fog_depth * exp(min(-fog_k * (fog_y0 - float4(u.motion).y), 80.0)) * fog_shape;
}
float fog = 1.0 - exp(-fog_depth);
float veil = 1.0 - transmission * (1.0 - fresnel_v);
float3 c = passed + own * (camera.w * (1.0 - fog)) + fog_color.xyz * (fog * veil);
if (!hdr) {
    c = tonemap(c);
}
if (hdr) {
    c = min(max(c, float3(0.0)), float3(60000.0));
} else {
    c = clamp(c, 0.0, 1.0);
}
return float4(c, 1.0);"
    };
}

const SCENE_GLASS_FRAGMENT_BODY: &str = concat!(
    scene_fragment_plain!(),
    scene_fragment_head!(),
    scene_glass_rest!()
);
const SCENE_SKINNED_GLASS_FRAGMENT_BODY: &str = concat!(
    scene_fragment_plain!(),
    scene_fragment_head!(),
    scene_fragment_face_test!(),
    scene_glass_rest!()
);
const SCENE_EXTRA_GLASS_FRAGMENT_BODY: &str = concat!(
    scene_fragment_extra!(),
    scene_fragment_head!(),
    scene_glass_rest!()
);
const SCENE_EXTRA_SKINNED_GLASS_FRAGMENT_BODY: &str = concat!(
    scene_fragment_extra!(),
    scene_fragment_head!(),
    scene_fragment_face_test!(),
    scene_glass_rest!()
);

const SCENE_FRAGMENT_BODY: &str = concat!(
    scene_fragment_plain!(),
    scene_fragment_head!(),
    scene_fragment_rest!()
);
const SCENE_SKINNED_FRAGMENT_BODY: &str = concat!(
    scene_fragment_plain!(),
    scene_fragment_head!(),
    scene_fragment_face_test!(),
    scene_fragment_rest!()
);
const SCENE_EXTRA_FRAGMENT_BODY: &str = concat!(
    scene_fragment_extra!(),
    scene_fragment_head!(),
    scene_fragment_rest!()
);
const SCENE_EXTRA_SKINNED_FRAGMENT_BODY: &str = concat!(
    scene_fragment_extra!(),
    scene_fragment_head!(),
    scene_fragment_face_test!(),
    scene_fragment_rest!()
);
const SCENE_DETAIL_FRAGMENT_BODY: &str = concat!(
    scene_fragment_plain!(),
    scene_fragment_head!(parallax),
    scene_fragment_rest!(sheen)
);
const SCENE_DETAIL_SKINNED_FRAGMENT_BODY: &str = concat!(
    scene_fragment_plain!(),
    scene_fragment_head!(parallax),
    scene_fragment_face_test!(),
    scene_fragment_rest!(sheen)
);
const SCENE_DETAIL_EXTRA_FRAGMENT_BODY: &str = concat!(
    scene_fragment_extra!(),
    scene_fragment_head!(parallax),
    scene_fragment_rest!(sheen)
);
const SCENE_WHOLE_FRAGMENT_BODY: &str = concat!(
    scene_fragment_plain!(),
    scene_fragment_head!(),
    scene_fragment_rest!(whole)
);
const SCENE_WHOLE_EXTRA_FRAGMENT_BODY: &str = concat!(
    scene_fragment_extra!(),
    scene_fragment_head!(),
    scene_fragment_rest!(whole)
);
const SCENE_WHOLE_DETAIL_FRAGMENT_BODY: &str = concat!(
    scene_fragment_plain!(),
    scene_fragment_head!(parallax),
    scene_fragment_rest!(whole sheen)
);
const SCENE_WHOLE_DETAIL_EXTRA_FRAGMENT_BODY: &str = concat!(
    scene_fragment_extra!(),
    scene_fragment_head!(parallax),
    scene_fragment_rest!(whole sheen)
);
const SCENE_DETAIL_EXTRA_SKINNED_FRAGMENT_BODY: &str = concat!(
    scene_fragment_extra!(),
    scene_fragment_head!(parallax),
    scene_fragment_face_test!(),
    scene_fragment_rest!(sheen)
);

/// The depth program's fragment, from the base color map's texture
/// coordinate `uv_b` and the vertex color's alpha `vertex_alpha`.
macro_rules! scene_depth_fragment {
    () => {
        concat!(
            "\
float2 uv_dx = dfdx(uv_b);
float2 uv_dy = dfdy(uv_b);
// A fading instance's fragments, and a revealing material's between the
// eye and the frame's target, dropped by a 4 x 4 ordered threshold.
// A crossfade between a mesh's levels keeps a band of the thresholds,
// `fade_lo <= v < fade_hi`.
float fade_k = in.fade;
uint fade_lo = 0u;
uint fade_hi = 16u;
if (fade_k < 0.0) {
    uint fade_n = uint(floor(-fade_k - 0.5));
    fade_lo = fade_n / 17u;
    fade_hi = fade_n - fade_lo * 17u;
    fade_k = 1.0;
}
// One side of a crossfade between two draws: the material's band too.
float draw_band = float4(material.fade).x;
if (draw_band < 0.0) {
    uint draw_n = uint(floor(-draw_band - 0.5));
    uint draw_lo = draw_n / 17u;
    uint draw_hi = draw_n - draw_lo * 17u;
    fade_lo = draw_lo > fade_lo ? draw_lo : fade_lo;
    fade_hi = draw_hi < fade_hi ? draw_hi : fade_hi;
}
if ((uint(mode.w) & 16384u) != 0u && float4(u.reveal).w != 0.0) {
    fade_k = min(fade_k, reveal_keep(in.world, float4(u.camera).xyz, float4(u.reveal)));
}
if (fade_k < 1.0 || fade_lo > 0u || fade_hi < 16u) {
    uint fade_x = uint(in.position.x) & 3u;
    uint fade_y = uint(in.position.y) & 3u;
    uint fade_a = fade_x ^ fade_y;
    uint fade_v = ((fade_a & 1u) << 3u) | ((fade_y & 1u) << 2u) | (((fade_a >> 1u) & 1u) << 1u)
        | ((fade_y >> 1u) & 1u);
    if (fade_k <= (float(fade_v) + 0.5) / 16.0 || fade_v < fade_lo || fade_v >= fade_hi) {
        discard_fragment();
        return float4(0.0);
    }
}
if (in.tint_alpha <= 0.0) {
    discard_fragment();
    return float4(0.0);
}
if (mode.y > 0.5 && mode.y < 1.5) {
    float a = base_tex.sample(material_samp, uv_b, gradient2d(uv_dx, uv_dy)).w
        * float4(material.base_color).w * vertex_alpha * in.tint_alpha;
    if (a < mode.z) {
        discard_fragment();
        return float4(0.0);
    }
}

",
            scene_depth_pack!()
        )
    };
}

/// The depth program's fragment past its discards: its depth, packed.
macro_rules! scene_depth_pack {
    () => {
        "\
// 24 bits of depth, a byte to each of red, green and blue.
float d = floor(clamp(1.0 - in.light_zw.x / in.light_zw.y, 0.0, 1.0) * 16777215.0);
float hi = floor(d * (1.0 / 65536.0));
float rest = d - hi * 65536.0;
float mid = floor(rest * (1.0 / 256.0));
float lo = rest - mid * 256.0;
return float4(hi, mid, lo, 255.0) / 255.0;"
    };
}

const SCENE_DEPTH_FRAGMENT_BODY: &str = concat!(
    "\
float4 mode = float4(material.mode);
float2 uv_b = in.uv;
float vertex_alpha = 1.0;
",
    scene_depth_fragment!()
);
/// [`SCENE_DEPTH_FRAGMENT_BODY`] of a whole instance in a material that
/// drops none of its fragments.
const SCENE_WHOLE_DEPTH_FRAGMENT_BODY: &str = scene_depth_pack!();
const SCENE_EXTRA_DEPTH_FRAGMENT_BODY: &str = concat!(
    "\
float4 mode = float4(material.mode);
float2 uv_b = (uint(mode.w) & 4u) != 0u ? in.uv1 : in.uv;
float vertex_alpha = (uint(mode.w) & 128u) != 0u ? 1.0 : in.vertex_alpha;
",
    scene_depth_fragment!()
);

/// The motion program's fragment: kept where it is the surface the view's
/// depth holds at its pixel (the two passes place it alike, so only their
/// rounding differs), it writes how far that surface moved on the target
/// since the fill before, both ends without their jitter; from behind the
/// camera, a whole target. In half floats as is, alpha one; else sixteen
/// bits of `x` in red and green and of `y` in blue and alpha, code zero
/// being no motion.
const SCENE_MOTION_FRAGMENT_BODY: &str = "\
float4 mv_params = float4(mvec.params);
float own = floor(clamp(1.0 - in.light_zw.x / in.light_zw.y, 0.0, 1.0) * 16777215.0);
float2 at = float2(in.position.x, in.position.y) * float4(mvec.texel).xy;
float3 held_b = floor(depth_tex.sample(point_samp, at, level(0.0)).xyz * 255.0 + 0.5);
float held = held_b.x * 65536.0 + held_b.y * 256.0 + held_b.z;
if (abs(own - held) > 2.0) {
    discard_fragment();
    return float4(0.0);
}
float2 d = float2(1.0, 1.0);
if (in.prev_clip.w > 0.000001) {
    float2 now = in.clip_xy / in.light_zw.y - float2(mv_params.y, mv_params.z);
    float2 prev = float2(in.prev_clip.x, in.prev_clip.y) / in.prev_clip.w;
    d = float2(now.x - prev.x, prev.y - now.y) * 0.5;
}
if (mv_params.w > 0.5) {
    return float4(d, 0.0, 1.0);
}
float2 e = clamp(d * 0.5 + 0.5, 0.0, 1.0);
float2 q = floor(e * 65534.0 + 0.5) + 1.0;
float2 hi = floor(q * (1.0 / 256.0));
float2 lo = q - hi * 256.0;
return float4(hi.x, lo.x, hi.y, lo.y) / 255.0;";

const GRADIENT_VERTEX_BODY: &str = "\
InstanceIn inst = instances[iid];

// Axis-aligned corner quad, two triangles: (0,0)(1,0)(0,1) and (1,0)(1,1)(0,1).
// Pad by 1px each side so the AA ramp at the rect edge is covered.
float2 corner = float2(float(vid & 1u), float(vid >> 1u));

float4 rect = float4(inst.rect);
float2 pos = rect.xy;
float2 size = rect.zw;
float2 pad = float2(1.0, 1.0);
float2 pixel = pos - pad + corner * (size + 2.0 * pad);

// Pixel-space (top-left origin) → NDC. Y is flipped for Metal.
float2 vp = float2(u.viewport);
float2 at = float2(u.axis_x) * pixel.x + float2(u.axis_y) * pixel.y + float2(u.shift);
float2 ndc = float2(at.x / vp.x * 2.0 - 1.0,
                    1.0 - at.y / vp.y * 2.0);

VOut out;
out.position = float4(ndc, 0.0, 1.0);
out.local = pixel;
out.rect_min = pos;
out.rect_max = pos + size;
out.kind = inst.kind;
out.extend = inst.extend;
float4 points = float4(inst.points);
float4 frame = float4(inst.frame);
float2 rel = pixel - points.xy;
// A radial ramp's sample in the frame of its end circle, the others' p0.
out.g0 = inst.kind == 1u ? frame.xy * rel.x + frame.zw * rel.y : points.xy;
out.g1 = points.zw;
out.lut_v = inst.lut_v;
out.use_lut = inst.use_lut;
out.color0 = float4(inst.color0);
out.color1 = float4(inst.color1);
float4 mask = float4(inst.mask);
out.mask_center = mask.xy + mask.zw * 0.5;
out.mask_half = mask.zw * 0.5;
out.mask_radius = float4(inst.mask_radius);
out.mask_shape = inst.mask_shape;
float4 cover = float4(inst.cover);
out.cover_uv = cover.xy + (pixel - pos) / max(size, float2(1e-6, 1e-6)) * cover.zw;
out.covered = cover.z > 0.0 ? 1u : 0u;
return out;";

const GRADIENT_HELPERS: &str = concat!(
    gradient_ramp_helper!(),
    "\n\n",
    dither_helper!(),
    "\n\n",
    view_aa_helper!(),
    "\n\n",
    clip_helper!()
);

const GRADIENT_FRAGMENT_BODY: &str = "\
// Rectangle coverage: signed distance to the axis-aligned box (negative inside),
// ramped over ~1 device pixel for AA on the edges.
float2 center = (in.rect_min + in.rect_max) * 0.5;
float2 half_ext = (in.rect_max - in.rect_min) * 0.5;
float2 q = abs(in.local - center) - half_ext;
float d = length(max(q, float2(0.0))) + min(max(q.x, q.y), 0.0);
float aa = view_aa(u.axis_x, u.axis_y, u.density);
float cov = clamp(0.5 - d * aa, 0.0, 1.0);
// A rounded mask (a rounded box's background) covers what lies inside it,
// antialiased over one device pixel; without one every sample is in.
float4 r = in.mask_radius;
if (max(max(r.x, r.y), max(r.z, r.w)) > 0.0) {
    cov = cov * rounded_cover(in.local, in.mask_center, in.mask_half, r, in.mask_shape, aa);
}
// A path's coverage, from its slot of the coverage page.
if (in.covered != 0u) {
    cov = cov * dst_tex.sample(samp, in.cover_uv).r;
}

// Gradient color at this sample: raw parameter → extend wrap → LUT sample or
// inline 2-stop lerp. Both the LUT texel and the inline colors are premultiplied
// linear, so the resolved color is already premultiplied.
float2 t = gradient_t(in.kind, in.local, in.g0, in.g1);
float at = gradient_extend(in.extend & 255u, t.x);
float4 grad = in.use_lut != 0u
    ? tex.sample(samp, float2(at, in.lut_v))
    : mix(in.color0, in.color1, at);

// Modulate the premultiplied gradient color by the edge coverage and the
// ramp's reach, then dither it for a target that bands.
float4 color = grad * (cov * t.y * clip_cover(in.position.xy, u.density, u.clip_shapes, u.clip_rect, u.clip_radii, u.outer_rect, u.outer_radii));
uint store = in.extend >> 8u;
if (store != 0u) {
    color = dither(color, in.position.xy, store);
}
return color;";

/// The traced view's helpers: its hash, the world texture's texels, a ray
/// against a box and a triangle, a frame about a normal, and the guides'
/// points and widths.
macro_rules! scene_trace_helpers {
    () => {
        "\
// The PCG hash.
static inline uint pcg(uint v) {
    uint s = v * 747796405u + 2891336453u;
    uint w = ((s >> ((s >> 28u) + 4u)) ^ s) * 277803737u;
    return (w >> 22u) ^ w;
}

// The `dim`th random number in [0, 1) of `nth` at `pixel`.
static inline float rnd(uint pixel, uint nth, uint dim) {
    uint h = pcg(pixel ^ pcg(nth * 64u + dim));
    return float(h >> 8u) * 0.000000059604645;
}

// Texel `i` of the world texture of `rows` rows, 1024 a row.
static inline float2 world_uv(float i, float rows) {
    float y = floor(i / 1024.0);
    float x = i - y * 1024.0;
    return float2((x + 0.5) / 1024.0, (y + 0.5) / rows);
}

// Where a ray of reciprocal direction `inv` enters the box before `far`,
// else past every distance.
static inline float enter_box(float3 lo, float3 hi, float3 from, float3 inv, float far) {
    float3 a = (lo - from) * inv;
    float3 b = (hi - from) * inv;
    float3 mn = min(a, b);
    float3 mx = max(a, b);
    float t0 = max(max(max(0.0, mn.x), mn.y), mn.z);
    float t1 = min(min(min(far, mx.x), mx.y), mx.z);
    return t0 <= t1 ? t0 : 3.0e38;
}

// The distance to a triangle within (tmin, far) and the hit's barycentric
// u and v, w 1; all zero for none.
static inline float4 meet(float3 a, float3 e1, float3 e2, float3 from, float3 dir, float tmin, float far) {
    float3 p = cross(dir, e2);
    float det = dot(e1, p);
    if (abs(det) < 0.000000000001) {
        return float4(0.0);
    }
    float inv = 1.0 / det;
    float3 s = from - a;
    float u = dot(s, p) * inv;
    if (!(u >= 0.0 && u <= 1.0)) {
        return float4(0.0);
    }
    float3 q = cross(s, e1);
    float v = dot(dir, q) * inv;
    if (v < 0.0 || u + v > 1.0) {
        return float4(0.0);
    }
    float d = dot(e2, q) * inv;
    if (d > tmin && d < far) {
        return float4(d, u, v, 1.0);
    }
    return float4(0.0);
}

// Two unit vectors across unit `n`.
static inline float3 across_t(float3 n) {
    float s = n.z >= 0.0 ? 1.0 : -1.0;
    float a = -1.0 / (s + n.z);
    float b = n.x * n.y * a;
    return float3(1.0 + s * n.x * n.x * a, s * b, -s * n.x);
}
static inline float3 across_b(float3 n) {
    float s = n.z >= 0.0 ? 1.0 : -1.0;
    float a = -1.0 / (s + n.z);
    float b = n.x * n.y * a;
    return float3(b, s + n.y * n.y * a, -n.y);
}

static inline float luma(float3 c) {
    return 0.2126 * c.x + 0.7152 * c.y + 0.0722 * c.z;
}

// Light `l` after `bounce` surfaces, held to `limit` (none at 0) past the
// first.
static inline float3 held(float3 l, int bounce, float limit) {
    if (bounce <= 1 || limit <= 0.0) {
        return l;
    }
    float y = luma(l);
    return y > limit ? l * (limit / y) : l;
}
// The point a clip-to-world matrix's columns take clip-space (x, y, z) to.
static inline float3 clip_at(float4 i0, float4 i1, float4 i2, float4 i3, float x, float y, float z) {
    float4 p = i0 * x + i1 * y + i2 * z + i3;
    return p.xyz / p.w;
}

// Where the ray through pixel (x, y)'s centre of a w x h target lies `d`
// along it.
static inline float3 guide_point(float4 i0, float4 i1, float4 i2, float4 i3, float x, float y, float w, float h, float d) {
    float cx = (x + 0.5) / w * 2.0 - 1.0;
    float cy = 1.0 - (y + 0.5) / h * 2.0;
    float3 from = clip_at(i0, i1, i2, i3, cx, cy, 1.0);
    float3 dir = normalize(clip_at(i0, i1, i2, i3, cx, cy, 0.5) - from);
    return from + dir * d;
}

// A pixel's width at `at`: a unit away times its distance from the eye,
// or (negative) the same anywhere.
static inline float foot_of(float4 eye, float3 at) {
    if (eye.w >= 0.0) {
        float3 e = at - eye.xyz;
        return eye.w * sqrt(dot(e, e));
    }
    return -eye.w;
}

// The wavelet's weight `i` taps along.
static inline float wavelet(int i) {
    if (i == 2) {
        return 0.375;
    }
    if (i == 1 || i == 3) {
        return 0.25;
    }
    return 0.0625;
}
"
    };
}

/// The nearest triangle a ray from `from` along `dir` past `tmin` meets in
/// the world texture: `best`, `tri` (-1 for none) and the hit's `hu`, `hv`.
macro_rules! scene_trace_nearest {
    () => {
        "\
// The nearest triangle along the ray, the hierarchy walked by its
// links past each node.
float3 inv = float3(1.0) / dir;
float best = 3.0e38;
float tri = -1.0;
float hu = 0.0;
float hv = 0.0;
float node = 0.0;
for (int walk = 0; walk < 4096 && node >= 0.0; ++walk) {
    float4 na = world_tex.sample(point_samp, world_uv(node * 2.0, rows), level(0.0));
    float4 nb = world_tex.sample(point_samp, world_uv(node * 2.0 + 1.0, rows), level(0.0));
    if (enter_box(na.xyz, nb.xyz, from, inv, best) >= best) {
        node = na.w;
    } else if (nb.w < 0.0) {
        node = node + 1.0;
    } else {
        float first = floor(nb.w / 32.0);
        float count = nb.w - first * 32.0;
        for (int k = 0; k < 16 && float(k) < count; ++k) {
            float i = first + float(k);
            float base = world.x + i * 6.0;
            float4 p0 = world_tex.sample(point_samp, world_uv(base, rows), level(0.0));
            float4 e1 = world_tex.sample(point_samp, world_uv(base + 1.0, rows), level(0.0));
            float4 e2 = world_tex.sample(point_samp, world_uv(base + 2.0, rows), level(0.0));
            float4 m = meet(p0.xyz, e1.xyz, e2.xyz, from, dir, tmin, best);
            if (m.w > 0.5) {
                best = m.x;
                tri = i;
                hu = m.y;
                hv = m.z;
            }
        }
        node = na.w;
    }
}
"
    };
}

/// What the ray meets at triangle `tri`: its `albedo`, `face` and shading
/// normal `n`, both toward where it came from.
macro_rules! scene_trace_surface {
    () => {
        "\
float base = world.x + tri * 6.0;
float4 t0 = world_tex.sample(point_samp, world_uv(base, rows), level(0.0));
float4 t1 = world_tex.sample(point_samp, world_uv(base + 1.0, rows), level(0.0));
float4 t2 = world_tex.sample(point_samp, world_uv(base + 2.0, rows), level(0.0));
float3 n0 = world_tex.sample(point_samp, world_uv(base + 3.0, rows), level(0.0)).xyz;
float3 n1 = world_tex.sample(point_samp, world_uv(base + 4.0, rows), level(0.0)).xyz;
float3 n2 = world_tex.sample(point_samp, world_uv(base + 5.0, rows), level(0.0)).xyz;
float3 albedo = float3(t0.w, t1.w, t2.w);
float3 face = normalize(cross(t1.xyz, t2.xyz));
float side = dot(face, dir) > 0.0 ? -1.0 : 1.0;
face = face * side;
float bu = clamp(hu, 0.0, 1.0);
float bv = clamp(hv, 0.0, 1.0 - bu);
float3 mixed = n0 * (1.0 - bu - bv) + n1 * bu + n2 * bv;
float3 n = face;
if (dot(mixed, mixed) > 0.000000000001) {
    n = normalize(mixed) * side;
}
if (dot(n, face) <= 0.0) {
    n = face;
}
"
    };
}

const SCENE_TRACE_HELPERS: &str = scene_trace_helpers!();

const SCENE_TRACE_FRAGMENT_BODY: &str = concat!(
    "\
float2 ndc = in.ndc;
float4 view = float4(trace.view);
float4 world = float4(trace.world);
float w = view.x;
float h = view.y;
float px = clamp(floor((ndc.x * 0.5 + 0.5) * w), 0.0, w - 1.0);
float py = clamp(floor((0.5 - ndc.y * 0.5) * h), 0.0, h - 1.0);
uint pixel = uint(py * w + px);
uint nth = uint(float4(trace.eye).w);
float jx = (px + rnd(pixel, nth, 0u)) / w * 2.0 - 1.0;
float jy = 1.0 - (py + rnd(pixel, nth, 1u)) / h * 2.0;
float4 i0 = float4(trace.inv_view_proj0);
float4 i1 = float4(trace.inv_view_proj1);
float4 i2 = float4(trace.inv_view_proj2);
float4 i3 = float4(trace.inv_view_proj3);
float4 pn = i0 * jx + i1 * jy + i2 + i3;
float4 pm = i0 * jx + i1 * jy + i2 * 0.5 + i3;
float3 from = pn.xyz / pn.w;
float3 dir = normalize(pm.xyz / pm.w - from);
float4 sun = float4(trace.sun);
float4 light = float4(trace.light);
float3 toward = sun.xyz;
float3 sun_t = across_t(toward);
float3 sun_b = across_b(toward);
int bounces = int(min(world.y, 8.0));
float lift = world.z;
float rows = world.w;
float limit = view.w;
float3 through = float3(1.0);
float3 gathered = float3(0.0);
float3 direct = float3(0.0);
float share = 0.0;
float tmin = 0.0;
float alive = 1.0;
for (int bounce = 0; bounce <= 8; ++bounce) {
    if (alive > 0.5 && bounce <= bounces) {
",
    scene_trace_nearest!(),
    "\
        if (tri < 0.0) {
            // Out to the sky.
            float3 d = dir;
            float3 e = float4(trace.sky[0]).xyz + float4(trace.sky[1]).xyz * d.y + float4(trace.sky[2]).xyz * d.z
                + float4(trace.sky[3]).xyz * d.x + float4(trace.sky[4]).xyz * (d.x * d.y)
                + float4(trace.sky[5]).xyz * (d.y * d.z) + float4(trace.sky[6]).xyz * (3.0 * d.z * d.z - 1.0)
                + float4(trace.sky[7]).xyz * (d.x * d.z) + float4(trace.sky[8]).xyz * (d.x * d.x - d.y * d.y);
            gathered = gathered + held(through * max(e, float3(0.0)) * light.w, bounce, limit);
            alive = 0.0;
        } else if (bounce == bounces) {
            alive = 0.0;
        } else {
",
    scene_trace_surface!(),
    "\
            float3 hit = from + dir * best;
            through = through * albedo;
            float3 off = hit + face * lift;
            uint k = 2u + uint(bounce) * 4u;
            // The sun, over its disc.
            float sa = rnd(pixel, nth, k);
            float sbr = rnd(pixel, nth, k + 1u);
            float z = 1.0 - sa * (1.0 - sun.w);
            float sr = sqrt(max(1.0 - z * z, 0.0));
            float ang = sbr * 6.2831855;
            float3 l = sun_t * (sr * cos(ang)) + sun_b * (sr * sin(ang)) + toward * z;
            float nl = dot(n, l);
            if (nl > 0.0 && dot(face, l) > 0.0) {
                float3 linv = float3(1.0) / l;
                float blocked = 0.0;
                float snode = 0.0;
                for (int walk = 0; walk < 4096 && snode >= 0.0 && blocked < 0.5; ++walk) {
                    float4 na = world_tex.sample(point_samp, world_uv(snode * 2.0, rows), level(0.0));
                    float4 nb = world_tex.sample(point_samp, world_uv(snode * 2.0 + 1.0, rows), level(0.0));
                    if (enter_box(na.xyz, nb.xyz, off, linv, 3.0e38) >= 3.0e38) {
                        snode = na.w;
                    } else if (nb.w < 0.0) {
                        snode = snode + 1.0;
                    } else {
                        float first = floor(nb.w / 32.0);
                        float count = nb.w - first * 32.0;
                        for (int j = 0; j < 16 && float(j) < count && blocked < 0.5; ++j) {
                            float sbase = world.x + (first + float(j)) * 6.0;
                            float4 p0 = world_tex.sample(point_samp, world_uv(sbase, rows), level(0.0));
                            float4 e1 = world_tex.sample(point_samp, world_uv(sbase + 1.0, rows), level(0.0));
                            float4 e2 = world_tex.sample(point_samp, world_uv(sbase + 2.0, rows), level(0.0));
                            if (meet(p0.xyz, e1.xyz, e2.xyz, off, l, -0.5 * lift, 3.0e38).w > 0.5) {
                                blocked = 1.0;
                            }
                        }
                        snode = na.w;
                    }
                }
                if (blocked < 0.5) {
                    float3 lit = through * light.xyz * nl;
                    if (bounce == 0) {
                        direct = lit;
                        share = nl;
                    } else {
                        gathered = gathered + held(lit, bounce, limit);
                    }
                }
            }
            // Onward, cosine-weighted about the shading normal.
            float ba = rnd(pixel, nth, k + 2u);
            float bb = rnd(pixel, nth, k + 3u);
            float3 tn = across_t(n);
            float3 bn = across_b(n);
            float rr = sqrt(ba);
            float bang = bb * 6.2831855;
            float up = sqrt(max(1.0 - ba, 0.0));
            dir = normalize(tn * (rr * cos(bang)) + bn * (rr * sin(bang)) + n * up);
            if (dot(dir, face) <= 0.0) {
                alive = 0.0;
            } else {
                from = off;
                tmin = -0.5 * lift;
                if (bounce >= 2) {
                    float keep = min(max(max(through.x, through.y), through.z), 0.95);
                    if (rnd(pixel, nth, 2u + uint(bounces) * 4u + uint(bounce)) >= keep) {
                        alive = 0.0;
                    } else {
                        through = through / keep;
                    }
                }
            }
        }
    }
}
float3 radiance = gathered + direct;
float2 uv = float2(ndc.x * 0.5 + 0.5, 0.5 - ndc.y * 0.5);
float4 was = history_tex.sample(point_samp, uv, level(0.0));
return float4(was.xyz + (radiance - was.xyz) * view.z, was.w + (share - was.w) * view.z);"
);

const SCENE_TRACE_GUIDE_FRAGMENT_BODY: &str = concat!(
    "\
float2 ndc = in.ndc;
float4 view = float4(trace.view);
float4 world = float4(trace.world);
float rows = world.w;
float w = view.x;
float h = view.y;
float px = clamp(floor((ndc.x * 0.5 + 0.5) * w), 0.0, w - 1.0);
float py = clamp(floor((0.5 - ndc.y * 0.5) * h), 0.0, h - 1.0);
float4 i0 = float4(trace.inv_view_proj0);
float4 i1 = float4(trace.inv_view_proj1);
float4 i2 = float4(trace.inv_view_proj2);
float4 i3 = float4(trace.inv_view_proj3);
float cx = (px + 0.5) / w * 2.0 - 1.0;
float cy = 1.0 - (py + 0.5) / h * 2.0;
float3 from = clip_at(i0, i1, i2, i3, cx, cy, 1.0);
float3 dir = normalize(clip_at(i0, i1, i2, i3, cx, cy, 0.5) - from);
float tmin = 0.0;
",
    scene_trace_nearest!(),
    "\
if (tri < 0.0) {
    return float4(0.0);
}
",
    scene_trace_surface!(),
    "\
if (float4(trace.spare).x < 0.5) {
    return float4(albedo, best);
}
return float4(n, 1.0);"
);

const SCENE_TRACE_FILTER_FRAGMENT_BODY: &str = "\
float2 ndc = in.ndc;
float4 view = float4(trace.view);
float4 spare = float4(trace.spare);
float4 light = float4(trace.light);
float4 eye = float4(trace.eye);
float4 i0 = float4(trace.inv_view_proj0);
float4 i1 = float4(trace.inv_view_proj1);
float4 i2 = float4(trace.inv_view_proj2);
float4 i3 = float4(trace.inv_view_proj3);
float w = view.x;
float h = view.y;
float plane = view.w;
float x = clamp(floor((ndc.x * 0.5 + 0.5) * w), 0.0, w - 1.0);
float y = clamp(floor((0.5 - ndc.y * 0.5) * h), 0.0, h - 1.0);
float2 uv = float2((x + 0.5) / w, (y + 0.5) / h);
float4 pn = normal_tex.sample(point_samp, uv, level(0.0));
if (pn.w < 0.5) {
    if (spare.y > 0.5) {
        return float4(0.0);
    }
    return filter_tex.sample(point_samp, uv, level(0.0));
}
float4 pa = albedo_tex.sample(point_samp, uv, level(0.0));
float3 np = normalize(pn.xyz);
float3 xp = guide_point(i0, i1, i2, i3, x, y, w, h, pa.w);
float footp = foot_of(eye, xp);
if (spare.y > 0.5) {
    // The light arriving from around, parted from the mean, and its
    // spread over the same surface's pixels about it.
    float4 mp = history_tex.sample(point_samp, uv, level(0.0));
    float3 lp = max(mp.xyz - pa.xyz * light.xyz * mp.w, float3(0.0)) / max(pa.xyz, float3(0.001));
    float m1 = 0.0;
    float m2 = 0.0;
    float kk = 0.0;
    for (int dy = -1; dy <= 1; ++dy) {
        for (int dx = -1; dx <= 1; ++dx) {
            float qx = x + float(dx);
            float qy = y + float(dy);
            if (qx >= 0.0 && qy >= 0.0 && qx < w && qy < h) {
                float2 quv = float2((qx + 0.5) / w, (qy + 0.5) / h);
                float4 qn = normal_tex.sample(point_samp, quv, level(0.0));
                if (qn.w > 0.5) {
                    float4 qa = albedo_tex.sample(point_samp, quv, level(0.0));
                    float3 xq = guide_point(i0, i1, i2, i3, qx, qy, w, h, qa.w);
                    float3 nq = normalize(qn.xyz);
                    if (dot(np, nq) > 0.9 && abs(dot(np, xq - xp)) < plane * footp * 2.0) {
                        float4 mq = history_tex.sample(point_samp, quv, level(0.0));
                        float3 lq = max(mq.xyz - qa.xyz * light.xyz * mq.w, float3(0.0)) / max(qa.xyz, float3(0.001));
                        float yq = luma(lq);
                        m1 = m1 + yq;
                        m2 = m2 + yq * yq;
                        kk = kk + 1.0;
                    }
                }
            }
        }
    }
    float mm = m1 / kk;
    return float4(lp, max(m2 / kk - mm * mm, 0.0));
}
float4 lp4 = filter_tex.sample(point_samp, uv, level(0.0));
// Its variance blurred about it, so one odd estimate stops nothing.
float vp = 0.0;
float vw = 0.0;
for (int dy = -1; dy <= 1; ++dy) {
    for (int dx = -1; dx <= 1; ++dx) {
        float qx = x + float(dx);
        float qy = y + float(dy);
        if (qx >= 0.0 && qy >= 0.0 && qx < w && qy < h) {
            float2 quv = float2((qx + 0.5) / w, (qy + 0.5) / h);
            if (normal_tex.sample(point_samp, quv, level(0.0)).w > 0.5) {
                float kx = dx == 0 ? 0.5 : 0.25;
                float ky = dy == 0 ? 0.5 : 0.25;
                vp = vp + kx * ky * filter_tex.sample(point_samp, quv, level(0.0)).w;
                vw = vw + kx * ky;
            }
        }
    }
}
float sigma = spare.w * sqrt(vp / vw) + 0.0001;
float lpy = luma(lp4.xyz);
float stride = spare.x;
float reach = plane * footp * stride + 0.000001;
float3 sum = float3(0.0);
float var = 0.0;
float weight = 0.0;
for (int dy = 0; dy < 5; ++dy) {
    for (int dx = 0; dx < 5; ++dx) {
        float qx = x + float(dx - 2) * stride;
        float qy = y + float(dy - 2) * stride;
        if (qx >= 0.0 && qy >= 0.0 && qx < w && qy < h) {
            float2 quv = float2((qx + 0.5) / w, (qy + 0.5) / h);
            float4 qn = normal_tex.sample(point_samp, quv, level(0.0));
            if (qn.w > 0.5) {
                float3 nq = normalize(qn.xyz);
                float c = dot(np, nq);
                if (c > 0.0) {
                    float4 qa = albedo_tex.sample(point_samp, quv, level(0.0));
                    float3 xq = guide_point(i0, i1, i2, i3, qx, qy, w, h, qa.w);
                    float4 lq = filter_tex.sample(point_samp, quv, level(0.0));
                    float off = spare.z * (1.0 - c) + abs(dot(np, xq - xp)) / reach + abs(lpy - luma(lq.xyz)) / sigma;
                    float wq = wavelet(dx) * wavelet(dy) * exp(-off);
                    sum = sum + lq.xyz * wq;
                    var = var + wq * wq * lq.w;
                    weight = weight + wq;
                }
            }
        }
    }
}
if (weight > 0.0) {
    return float4(sum / weight, var / (weight * weight));
}
return lp4;";

const SCENE_TRACE_SHOW_HELPERS: &str = scene_tonemap!();

const SCENE_TRACE_SHOW_FRAGMENT_BODY: &str = "\
float2 ndc = in.ndc;
float2 uv = float2(ndc.x * 0.5 + 0.5, 0.5 - ndc.y * 0.5);
float4 c = history_tex.sample(point_samp, uv, level(0.0));
float3 lit = c.xyz;
if (float4(trace.spare).z > 0.5) {
    float4 view = float4(trace.view);
    float px = clamp(floor((ndc.x * 0.5 + 0.5) * view.x), 0.0, view.x - 1.0);
    float py = clamp(floor((0.5 - ndc.y * 0.5) * view.y), 0.0, view.y - 1.0);
    float2 at = float2((px + 0.5) / view.x, (py + 0.5) / view.y);
    float4 n = normal_tex.sample(point_samp, at, level(0.0));
    if (n.w > 0.5) {
        float4 a = albedo_tex.sample(point_samp, at, level(0.0));
        float4 f = filter_tex.sample(point_samp, at, level(0.0));
        float4 m = history_tex.sample(point_samp, at, level(0.0));
        lit = f.xyz * max(a.xyz, float3(0.001)) + a.xyz * float4(trace.light).xyz * m.w;
    }
}
float3 m = lit * float4(u.camera).w;
if (float4(u.ambient).w > 0.5) {
    return float4(min(max(m, float3(0.0)), float3(60000.0)), 1.0);
}
return float4(clamp(tonemap(m), 0.0, 1.0), 1.0);";

/// Whether a ray from `off` along `l` meets a triangle of the world
/// texture within (`tmin`, `far`): `blocked` 1 where it does.
macro_rules! scene_trace_blocked {
    () => {
        "\
float3 linv = float3(1.0) / l;
float blocked = 0.0;
float snode = 0.0;
for (int walk = 0; walk < 4096 && snode >= 0.0 && blocked < 0.5; ++walk) {
    float4 na = world_tex.sample(point_samp, world_uv(snode * 2.0, rows), level(0.0));
    float4 nb = world_tex.sample(point_samp, world_uv(snode * 2.0 + 1.0, rows), level(0.0));
    if (enter_box(na.xyz, nb.xyz, off, linv, far) >= far) {
        snode = na.w;
    } else if (nb.w < 0.0) {
        snode = snode + 1.0;
    } else {
        float first = floor(nb.w / 32.0);
        float count = nb.w - first * 32.0;
        for (int j = 0; j < 16 && float(j) < count && blocked < 0.5; ++j) {
            float sbase = world.x + (first + float(j)) * 6.0;
            float4 p0 = world_tex.sample(point_samp, world_uv(sbase, rows), level(0.0));
            float4 e1 = world_tex.sample(point_samp, world_uv(sbase + 1.0, rows), level(0.0));
            float4 e2 = world_tex.sample(point_samp, world_uv(sbase + 2.0, rows), level(0.0));
            if (meet(p0.xyz, e1.xyz, e2.xyz, off, l, tmin, far).w > 0.5) {
                blocked = 1.0;
            }
        }
        snode = na.w;
    }
}
"
    };
}

/// `bake_r2`: sample `k` of a point's sequence turned by `seed`.
macro_rules! scene_bake_r2 {
    () => {
        "
// Sample `k` of a point's sequence turned by `seed`: the R2 sequence
// shifted per point by a hash.
static inline float2 bake_r2(uint k, uint seed) {
    uint h = (seed * 2654435769u) ^ (seed >> 15u);
    uint h2 = (h * 2246822507u) ^ (h >> 13u);
    float r1 = float(h >> 8u) * 0.000000059604645;
    float r2 = float(h2 >> 8u) * 0.000000059604645;
    float kk = float(k);
    return float2(fract(0.5 + 0.7548777 * kk + r1), fract(0.5 + 0.5698403 * kk + r2));
}
"
    };
}

const SCENE_LIGHTMAP_HELPERS: &str = concat!(scene_trace_helpers!(), scene_bake_r2!());

const SCENE_LIGHTMAP_BAKE_FRAGMENT_BODY: &str = concat!(
    "\
float2 ndc = in.ndc;
float4 view = float4(trace.view);
float4 world = float4(trace.world);
float4 spare = float4(trace.spare);
float4 sunv = float4(trace.sun);
float rows = world.w;
float w = view.x;
float h = view.y;
float x = clamp(floor((ndc.x * 0.5 + 0.5) * w), 0.0, w - 1.0);
float y = clamp(floor((0.5 - ndc.y * 0.5) * h), 0.0, h - 1.0);
float2 uv = float2((x + 0.5) / w, (y + 0.5) / h);
float4 hi = point_hi.sample(point_samp, uv, level(0.0));
if (hi.w < 0.5) {
    return float4(0.0);
}
float3 p = hi.xyz + point_lo.sample(point_samp, uv, level(0.0)).xyz;
float3 n = normalize(point_normal.sample(point_samp, uv, level(0.0)).xyz);
float lift = world.z;
float3 from = p + n * lift;
float tmin = -0.5 * lift;
uint seed = uint(y * w + x);
int sun_rays = int(min(spare.x, 1024.0));
float sun = 1.0;
if (sun_rays > 0) {
    float3 toward = sunv.xyz;
    float3 tn = across_t(toward);
    float3 bn = across_b(toward);
    float open = 0.0;
    for (int k = 0; k < 1024 && k < sun_rays; ++k) {
        float2 r = bake_r2(uint(k), seed);
        float z = 1.0 - r.x * (1.0 - sunv.w);
        float sr = sqrt(max(1.0 - z * z, 0.0));
        float ang = r.y * 6.2831855;
        float3 l = tn * (sr * cos(ang)) + bn * (sr * sin(ang)) + toward * z;
        if (dot(l, n) > 0.0) {
            float3 off = from;
            float far = 3.0e38;
",
    scene_trace_blocked!(),
    "\
            if (blocked < 0.5) {
                open = open + 1.0;
            }
        }
    }
    sun = open / float(sun_rays);
}
int sky_rays = int(min(spare.y, 1024.0));
float sky = 1.0;
if (sky_rays > 0) {
    float3 tn = across_t(n);
    float3 bn = across_b(n);
    float open = 0.0;
    for (int k = 0; k < 1024 && k < sky_rays; ++k) {
        float2 r = bake_r2(uint(k), seed ^ 1540483477u);
        float rr = sqrt(r.x);
        float ang = r.y * 6.2831855;
        float up = sqrt(max(1.0 - r.x, 0.0));
        float3 l = tn * (rr * cos(ang)) + bn * (rr * sin(ang)) + n * up;
        float3 off = from;
        float far = spare.z;
",
    scene_trace_blocked!(),
    "\
        if (blocked < 0.5) {
            open = open + 1.0;
        }
    }
    sky = open / float(sky_rays);
}
return float4(sky, sun, 0.0, 1.0);"
);

const SCENE_LIGHTMAP_MASK_FRAGMENT_BODY: &str = concat!(
    "\
float2 ndc = in.ndc;
float4 view = float4(trace.view);
float4 world = float4(trace.world);
float4 sunv = float4(trace.sun);
float rows = world.w;
float w = view.x;
float h = view.y;
float x = clamp(floor((ndc.x * 0.5 + 0.5) * w), 0.0, w - 1.0);
float y = clamp(floor((0.5 - ndc.y * 0.5) * h), 0.0, h - 1.0);
float2 uv = float2((x + 0.5) / w, (y + 0.5) / h);
float4 hi = point_hi.sample(point_samp, uv, level(0.0));
if (hi.w < 0.5) {
    return float4(0.0);
}
float3 p = hi.xyz + point_lo.sample(point_samp, uv, level(0.0)).xyz;
float3 n = normalize(point_normal.sample(point_samp, uv, level(0.0)).xyz);
float3 across = step_across.sample(point_samp, uv, level(0.0)).xyz;
float3 down = step_down.sample(point_samp, uv, level(0.0)).xyz;
float lift = world.z;
float tmin = -0.5 * lift;
float3 l = sunv.xyz;
uint mask = 0u;
if (dot(l, n) > 0.0) {
    for (int k = 0; k < 16; ++k) {
        uint kk = uint(k);
        float ox = (float(kk & 3u) + 0.5) * 0.25 - 0.5;
        float oy = (float(kk >> 2u) + 0.5) * 0.25 - 0.5;
        float3 off = p + across * ox + down * oy + n * lift;
        float far = 3.0e38;
",
    scene_trace_blocked!(),
    "\
        if (blocked < 0.5) {
            mask = mask | (1u << kk);
        }
    }
}
return float4(float(mask & 255u) / 255.0, float(mask >> 8u) / 255.0, 0.0, 1.0);"
);

const SCENE_LIGHTMAP_FIELD_FRAGMENT_BODY: &str = concat!(
    "\
float2 ndc = in.ndc;
float4 view = float4(trace.view);
float4 world = float4(trace.world);
float4 sunv = float4(trace.sun);
float rows = world.w;
float w = view.x;
float h = view.y;
float x = clamp(floor((ndc.x * 0.5 + 0.5) * w), 0.0, w - 1.0);
float y = clamp(floor((0.5 - ndc.y * 0.5) * h), 0.0, h - 1.0);
float2 uv = float2((x + 0.5) / w, (y + 0.5) / h);
float4 c = baked_tex.sample(point_samp, uv, level(0.0));
float lit_side = 0.0;
if (c.y >= 0.5) {
    lit_side = 1.0;
}
// The texel's surface, or an uncovered one's first covered neighbour's
// carried on to it.
float3 cp = float3(0.0);
float3 cn = float3(0.0, 1.0, 0.0);
float3 ca = float3(0.0);
float3 cd = float3(0.0);
float found = 0.0;
float4 chi = point_hi.sample(point_samp, uv, level(0.0));
if (chi.w > 0.5) {
    cp = chi.xyz + point_lo.sample(point_samp, uv, level(0.0)).xyz;
    cn = normalize(point_normal.sample(point_samp, uv, level(0.0)).xyz);
    ca = step_across.sample(point_samp, uv, level(0.0)).xyz;
    cd = step_down.sample(point_samp, uv, level(0.0)).xyz;
    found = 1.0;
}
for (int r = 0; r < 8 && found < 0.5; ++r) {
    float rx = 0.0;
    float ry = 0.0;
    if (r == 0) {
        rx = -1.0;
    }
    if (r == 1) {
        rx = 1.0;
    }
    if (r == 2) {
        ry = -1.0;
    }
    if (r == 3) {
        ry = 1.0;
    }
    if (r >= 4) {
        rx = -1.0;
        ry = -1.0;
        if (r == 5 || r == 7) {
            rx = 1.0;
        }
        if (r >= 6) {
            ry = 1.0;
        }
    }
    float rqx = x + rx;
    float rqy = y + ry;
    if (rqx >= 0.0 && rqy >= 0.0 && rqx < w && rqy < h) {
        float2 ru = float2((rqx + 0.5) / w, (rqy + 0.5) / h);
        float4 rhi = point_hi.sample(point_samp, ru, level(0.0));
        if (rhi.w > 0.5) {
            ca = step_across.sample(point_samp, ru, level(0.0)).xyz;
            cd = step_down.sample(point_samp, ru, level(0.0)).xyz;
            cn = normalize(point_normal.sample(point_samp, ru, level(0.0)).xyz);
            cp = rhi.xyz + point_lo.sample(point_samp, ru, level(0.0)).xyz - ca * rx - cd * ry;
            found = 1.0;
        }
    }
}
if (found < 0.5) {
    return float4(c.x, c.y, lit_side, 0.0);
}
float size = max(sqrt(length(ca) * length(cd)), 0.000000000001);
// All lit or all shadowed about it: past the reach.
float uniform_state = -1.0;
float mixed = 0.0;
for (int uy = 0; uy < 9 && mixed < 0.5; ++uy) {
    for (int ux = 0; ux < 9 && mixed < 0.5; ++ux) {
        float vx = x + float(ux) - 4.0;
        float vy = y + float(uy) - 4.0;
        if (vx >= 0.0 && vy >= 0.0 && vx < w && vy < h) {
            float2 vu = float2((vx + 0.5) / w, (vy + 0.5) / h);
            float4 vm = mask_tex.sample(point_samp, vu, level(0.0));
            if (vm.w > 0.5) {
                float state = -2.0;
                if (vm.x > 0.998 && vm.y > 0.998) {
                    state = 1.0;
                }
                if (vm.x < 0.002 && vm.y < 0.002) {
                    state = 0.0;
                }
                if (state < -1.5 || (uniform_state > -0.5 && state != uniform_state)) {
                    mixed = 1.0;
                }
                uniform_state = state;
            }
        }
    }
}
if (mixed < 0.5 && uniform_state > -0.5) {
    float partial = 0.0;
    if (c.y > 0.02 && c.y < 0.98) {
        partial = 0.996078;
    }
    return float4(c.x, c.y, uniform_state, partial);
}
float to_lit = 3.0e38;
float to_shadow = 3.0e38;
float3 sp = float3(0.0);
float3 sn = float3(0.0, 1.0, 0.0);
for (int jy = 0; jy < 9; ++jy) {
    float fy = float(jy) - 4.0;
    for (int jx = 0; jx < 9; ++jx) {
        float fx = float(jx) - 4.0;
        float qx = x + fx;
        float qy = y + fy;
        if (qx >= 0.0 && qy >= 0.0 && qx < w && qy < h) {
            float2 qu = float2((qx + 0.5) / w, (qy + 0.5) / h);
            float4 qhi = point_hi.sample(point_samp, qu, level(0.0));
            if (qhi.w > 0.5) {
                float3 qp = qhi.xyz + point_lo.sample(point_samp, qu, level(0.0)).xyz;
                float3 qn = normalize(point_normal.sample(point_samp, qu, level(0.0)).xyz);
                float off = length(qp - (cp + ca * fx + cd * fy));
                if (off <= size * (0.5 + 0.125 * (fx * fx + fy * fy)) && dot(qn, cn) >= 0.5) {
                    float4 mk = mask_tex.sample(point_samp, qu, level(0.0));
                    uint bits = uint(floor(mk.x * 255.0 + 0.5)) | (uint(floor(mk.y * 255.0 + 0.5)) << 8u);
                    for (int ks = 0; ks < 16; ++ks) {
                        uint kk = uint(ks);
                        float sx = (float(kk & 3u) + 0.5) * 0.25 - 0.5;
                        float sy = (float(kk >> 2u) + 0.5) * 0.25 - 0.5;
                        float ex = fx + sx;
                        float ey = fy + sy;
                        float dd = sqrt(ex * ex + ey * ey);
                        if (((bits >> kk) & 1u) == 1u) {
                            to_lit = min(to_lit, dd);
                        } else {
                            if (dd < to_shadow) {
                                float3 qa = step_across.sample(point_samp, qu, level(0.0)).xyz;
                                float3 qd = step_down.sample(point_samp, qu, level(0.0)).xyz;
                                to_shadow = dd;
                                sp = qp + qa * sx + qd * sy;
                                sn = qn;
                            }
                        }
                    }
                }
            }
        }
    }
}
if (to_lit > 1.0e38 && to_shadow > 1.0e38) {
    return float4(c.x, c.y, lit_side, 0.0);
}
float dist = 0.0;
if (to_lit <= to_shadow) {
    dist = min(to_shadow - 0.125, 4.0);
} else {
    dist = -min(to_lit - 0.125, 4.0);
}
float width = 0.0;
float lift = world.z;
if (abs(dist) < 4.0 && to_shadow < 1.0e38) {
    float3 from = sp + sn * lift;
    float3 dir = sunv.xyz;
    float tmin = -0.5 * lift;
",
    scene_trace_nearest!(),
    "\
    if (tri >= 0.0) {
        width = 2.0 * acos(clamp(sunv.w, -1.0, 1.0)) * best / size;
    }
} else {
    if (c.y > 0.02 && c.y < 0.98) {
        width = 12.0;
    }
}
return float4(c.x, c.y, clamp(0.5 + dist / 8.0, 0.0, 1.0), clamp(width / 12.0, 0.0, 0.996078));"
);

const SCENE_LIGHTMAP_LAMP_FRAGMENT_BODY: &str = concat!(
    "\
float2 ndc = in.ndc;
float4 view = float4(trace.view);
float4 world = float4(trace.world);
float4 spare = float4(trace.spare);
float4 lamp = float4(trace.sun);
float4 lightv = float4(trace.light);
float4 eyev = float4(trace.eye);
float4 extra = float4(trace.inv_view_proj0);
float rows = world.w;
float w = view.x;
float h = view.y;
float x = clamp(floor((ndc.x * 0.5 + 0.5) * w), 0.0, w - 1.0);
float y = clamp(floor((0.5 - ndc.y * 0.5) * h), 0.0, h - 1.0);
float2 uv = float2((x + 0.5) / w, (y + 0.5) / h);
float4 hi = point_hi.sample(point_samp, uv, level(0.0));
if (hi.w < 0.5) {
    return float4(0.0);
}
float3 before = float3(0.0);
if (spare.w < 0.5) {
    before = baked_tex.sample(point_samp, uv, level(0.0)).xyz;
}
float3 p = hi.xyz + point_lo.sample(point_samp, uv, level(0.0)).xyz;
float3 n = normalize(point_normal.sample(point_samp, uv, level(0.0)).xyz);
float lift = world.z;
float3 from = p + n * lift;
float tmin = -0.5 * lift;
uint seed = (uint(y * w + x) ^ 739982445u) + uint(spare.z) * 40503u;
float3 centre = lamp.xyz;
float range = lamp.w;
float3 to = centre - p;
float d2 = max(dot(to, to), 0.0001);
float lit = 0.0;
if (range > 0.0 && d2 < range * range) {
    float q = d2 / (range * range);
    float win = clamp(1.0 - q * q, 0.0, 1.0);
    win = win * win;
    int rays = int(clamp(spare.x, 1.0, 1024.0));
    if (lightv.w > 1.5) {
        float3 ea = eyev.xyz;
        float3 eb = extra.xyz;
        float3 face = normalize(cross(ea, eb));
        if (dot(p - centre, face) > 0.0) {
            float spread = 4.0 * length(ea) * length(eb) / 3.14159265;
            float sum = 0.0;
            for (int k = 0; k < 1024 && k < rays; ++k) {
                float2 r = bake_r2(uint(k), seed);
                float3 at = centre + ea * (2.0 * r.x - 1.0) + eb * (2.0 * r.y - 1.0);
                float3 dd = at - p;
                float dist2 = max(dot(dd, dd), 0.000001);
                float3 ll = dd / sqrt(dist2);
                float cs = dot(n, ll);
                float cl = -dot(ll, face);
                if (cs > 0.0 && cl > 0.0) {
                    float3 ray = at - from;
                    float len = length(ray);
                    if (len > 0.000001) {
                        float3 off = from;
                        float3 l = ray / len;
                        float far = len * 0.999;
",
    scene_trace_blocked!(),
    "\
                        if (blocked < 0.5) {
                            sum = sum + cs * cl / (dist2 + spread / float(rays));
                        }
                    }
                }
            }
            lit = sum / float(rays) * win;
        }
    } else {
        float3 ll = to / sqrt(d2);
        float nl = dot(n, ll);
        float cone = 1.0;
        if (lightv.w > 0.5) {
            float3 dir = normalize(eyev.xyz);
            float c = clamp((-dot(ll, dir) - eyev.w) / max(extra.x - eyev.w, 0.0001), 0.0, 1.0);
            cone = c * c;
        }
        if (nl > 0.0 && cone > 0.0) {
            float radius = max(spare.y, 0.0);
            int taken = rays;
            if (radius <= 0.0) {
                taken = 1;
            }
            float3 tn = across_t(ll);
            float3 bn = across_b(ll);
            float reached = 0.0;
            for (int k = 0; k < 1024 && k < taken; ++k) {
                float2 r = bake_r2(uint(k), seed);
                float ang = r.y * 6.2831855;
                float rr = radius * sqrt(r.x);
                float3 at = centre + tn * (rr * cos(ang)) + bn * (rr * sin(ang));
                float3 ray = at - from;
                float len = length(ray);
                if (len > 0.000001) {
                    float3 off = from;
                    float3 l = ray / len;
                    float far = len * 0.999;
",
    scene_trace_blocked!(),
    "\
                    if (blocked < 0.5) {
                        reached = reached + 1.0;
                    }
                }
            }
            lit = nl * win / max(d2, 0.01) * cone * reached / float(taken);
        }
    }
}
return float4(before + lightv.xyz * lit, 1.0);"
);

const SCENE_LIGHTMAP_PACK_FRAGMENT_BODY: &str = "\
float2 ndc = in.ndc;
float4 view = float4(trace.view);
float w = view.x;
float h = view.y;
float x = clamp(floor((ndc.x * 0.5 + 0.5) * w), 0.0, w - 1.0);
float y = clamp(floor((0.5 - ndc.y * 0.5) * h), 0.0, h - 1.0);
float3 c = baked_tex.sample(point_samp, float2((x + 0.5) / w, (y + 0.5) / h), level(0.0)).xyz;
c = clamp(c, float3(0.0), float3(16.0));
float most = max(max(c.x, c.y), c.z) / 16.0;
if (most <= 0.0) {
    return float4(0.0);
}
float m = clamp(ceil(most * 255.0), 1.0, 255.0);
float k = 255.0 / (m / 255.0 * 16.0);
float3 b = min(floor(c * k + 0.5), float3(255.0));
return float4(b / 255.0, m / 255.0);";

const SCENE_PROBE_HELPERS: &str = concat!(
    scene_trace_helpers!(),
    scene_bake_r2!(),
    "
// The way ray `k` of a probe of `seed` goes: over the sphere evenly.
static inline float3 probe_dir(uint k, uint seed) {
    float2 r = bake_r2(k, seed);
    float z = 1.0 - 2.0 * r.x;
    float s = sqrt(max(1.0 - z * z, 0.0));
    float a = r.y * 6.2831855;
    return float3(s * cos(a), s * sin(a), z);
}

// The seed of the rays of probe `slot` of cascade `c` traced `traces`
// times before.
static inline uint probe_seed(float slot, float c, float traces) {
    return ((uint(slot) ^ (uint(c) << 20u)) * 625341585u) ^ uint(traces);
}

// Nine spherical harmonic terms' irradiance at unit `n`, none below zero.
static inline float3 sh9(float4 s0, float4 s1, float4 s2, float4 s3, float4 s4, float4 s5, float4 s6, float4 s7, float4 s8, float3 n) {
    float3 e = s0.xyz + s1.xyz * n.y + s2.xyz * n.z + s3.xyz * n.x + s4.xyz * (n.x * n.y)
        + s5.xyz * (n.y * n.z) + s6.xyz * (3.0 * n.z * n.z - 1.0) + s7.xyz * (n.x * n.z)
        + s8.xyz * (n.x * n.x - n.y * n.y);
    return max(e, float3(0.0));
}

// The light map coordinate of its texel `i`, for a map one over
// `inv_height` texels tall.
static inline float2 light_map_uv(int i, float inv_height) {
    return float2((float(i & 1023) + 0.5) * (1.0 / 1024.0), (float(i / 1024) + 0.5) * inv_height);
}

// A probe's three ratios of its first band to its constant, each eight
// bits of [-2, 2], packed as one whole float.
static inline float3 probe_ratio(float v) {
    float x = floor(v * (1.0 / 65536.0));
    float rest = v - x * 65536.0;
    float y = floor(rest * (1.0 / 256.0));
    float z = rest - y * 256.0;
    return float3(x, y, z) * (4.0 / 255.0) - float3(2.0);
}

static inline float pack_ratio(float3 r) {
    float3 q = floor((clamp(r, float3(-2.0), float3(2.0)) + float3(2.0)) * (255.0 / 4.0) + float3(0.5));
    return (q.x * 256.0 + q.y) * 256.0 + q.z;
}

// The texture coordinate of texel `t` of the probes' states.
static inline float2 state_uv(int t) {
    return float2((float(t & 1023) + 0.5) / 1024.0, (float(t >> 10) + 0.5) / 32.0);
}
"
);

/// Whether the ray from `off` along `l` within `(tmin, far)` meets
/// nothing, into `name` (`1` where so), in a scope of its own.
macro_rules! scene_probe_open {
    ($name:literal, $dir:literal) => {
        concat!(
            "float3 l = ",
            $dir,
            ";\nfloat3 off = hit + n * lift;\nfloat far = 3.0e38;\n",
            scene_trace_blocked!(),
            $name,
            " = 1.0 - blocked;\n"
        )
    };
}

const SCENE_PROBE_TRACE_FRAGMENT_BODY: &str = concat!(
    "\
float2 ndc = in.ndc;
float4 view = float4(trace.view);
float4 world = float4(trace.world);
float4 eye = float4(trace.eye);
float4 sunv = float4(trace.sun);
float4 lightv = float4(trace.light);
float4 c0 = float4(trace.inv_view_proj0);
float4 c1 = float4(trace.inv_view_proj1);
float4 c2 = float4(trace.inv_view_proj2);
float4 counts = float4(trace.inv_view_proj3);
float4 s0 = float4(trace.sky[0]);
float4 s1 = float4(trace.sky[1]);
float4 s2 = float4(trace.sky[2]);
float4 s3 = float4(trace.sky[3]);
float4 s4 = float4(trace.sky[4]);
float4 s5 = float4(trace.sky[5]);
float4 s6 = float4(trace.sky[6]);
float4 s7 = float4(trace.sky[7]);
float4 s8 = float4(trace.sky[8]);
float rows = world.w;
float w = view.x;
float h = view.y;
float rk = clamp(floor((ndc.x * 0.5 + 0.5) * w), 0.0, w - 1.0);
float row = clamp(floor((0.5 - ndc.y * 0.5) * h), 0.0, h - 1.0);
float4 place = point_hi.sample(point_samp, float2(0.25, (row + 0.5) / h), level(0.0));
float4 at = point_hi.sample(point_samp, float2(0.75, (row + 0.5) / h), level(0.0));
float3 from = place.xyz;
uint seed = probe_seed(at.x, place.w, at.y);
float3 dir = probe_dir(uint(rk), seed);
float lift = world.z;
float tmin = -0.5 * lift;
",
    scene_trace_nearest!(),
    "\
if (tri < 0.0) {
    return float4(sh9(s0, s1, s2, s3, s4, s5, s6, s7, s8, dir) * lightv.w, 0.0);
}
float base = world.x + tri * 6.0;
float4 t0 = world_tex.sample(point_samp, world_uv(base, rows), level(0.0));
float4 t1 = world_tex.sample(point_samp, world_uv(base + 1.0, rows), level(0.0));
float4 t2 = world_tex.sample(point_samp, world_uv(base + 2.0, rows), level(0.0));
float3 n = normalize(cross(t1.xyz, t2.xyz));
if (dot(n, dir) > 0.0) {
    return float4(0.0, 0.0, 0.0, 1.0);
}
float3 albedo = float3(t0.w, t1.w, t2.w);
float3 hit = from + dir * best;
float3 toward = sunv.xyz;
float nl = dot(n, toward);
float sun = 0.0;
if (nl > 0.0) {
    float lit = 0.0;
",
    scene_probe_open!("lit", "toward"),
    "\
    if (lit > 0.5) {
        sun = nl;
    }
}
// What the probes hold there, as the mesh programs read them.
int pr_per = int(counts.x * counts.y * counts.z);
float3 probe_light = float3(0.0);
float pr_left = 1.0;
if (counts.w > 0.0) {
    for (int pc = 0; pc < 3; ++pc) {
        float4 pr_cascade = pc == 0 ? c0 : (pc == 1 ? c1 : c2);
        float pr_spacing = max(pr_cascade.w, 0.0001);
        float3 pr_q = (hit + n * (pr_spacing * 0.2)) / pr_spacing;
        float3 pr_cell = floor(pr_q);
        float3 pr_hi = pr_cascade.xyz + counts.xyz - float3(2.0);
        bool pr_inside = pr_cell.x >= pr_cascade.x && pr_cell.y >= pr_cascade.y && pr_cell.z >= pr_cascade.z
            && pr_cell.x <= pr_hi.x && pr_cell.y <= pr_hi.y && pr_cell.z <= pr_hi.z;
        if (pr_left > 0.0 && pr_cascade.w > 0.0 && pr_inside) {
            float3 pr_lo = pr_q - pr_cascade.xyz;
            float3 pr_up = pr_cascade.xyz + counts.xyz - float3(1.0) - pr_q;
            float pr_depth = min(min(min(pr_lo.x, pr_lo.y), min(pr_lo.z, pr_up.x)), min(pr_up.y, pr_up.z));
            float3 pr_f = pr_q - pr_cell;
            float3 pr_sum = float3(0.0);
            float pr_weight = 0.0;
            for (int corner = 0; corner < 8; ++corner) {
                float3 o = float3(float(corner & 1), float((corner >> 1) & 1), float(corner >> 2));
                float3 pr_at = pr_cell + o;
                float3 pr_slot = pr_at - counts.xyz * floor(pr_at / counts.xyz);
                int pi = pc * pr_per + int((pr_slot.z * counts.y + pr_slot.y) * counts.x + pr_slot.x);
                float4 pt = baked_tex.sample(point_samp, light_map_uv(14336 + pi, counts.w),
                    level(0.0));
                if (pt.x >= 0.0) {
                    float3 tri3 = mix(float3(1.0) - pr_f, pr_f, o);
                    float3 pr_to = pr_at * pr_spacing - hit;
                    float front = (dot(pr_to, n) / max(length(pr_to), 0.000001) + 1.0) * 0.5;
                    float pw = tri3.x * tri3.y * tri3.z * (front * front + 0.2);
                    float pr_turn = max(1.0 + dot(probe_ratio(pt.w), n), 0.0);
                    pr_sum = pr_sum + pt.xyz * (pw * pr_turn);
                    pr_weight = pr_weight + pw;
                }
            }
            if (pr_weight > 0.000001) {
                float pr_share = pr_left * clamp(pr_depth, 0.0, 1.0);
                probe_light = probe_light + pr_sum * (pr_share / pr_weight);
                pr_left = pr_left - pr_share;
            }
        }
    }
}
float share = 1.0 - pr_left;
// Past the coarsest cascade, the sky along one ray off the surface where
// it gets out.
int cc = int(eye.y);
float4 coarse = cc == 0 ? c0 : (cc == 1 ? c1 : c2);
float3 cell = floor(hit / coarse.w);
float3 coarse_hi = coarse.xyz + counts.xyz;
bool within = cell.x >= coarse.x && cell.y >= coarse.y && cell.z >= coarse.z
    && cell.x < coarse_hi.x && cell.y < coarse_hi.y && cell.z < coarse_hi.z;
float3 rest = float3(0.0);
if (share < 1.0 && !within) {
    float2 r = bake_r2(uint(rk), seed ^ 1759714724u);
    float3 tn = across_t(n);
    float3 bn = across_b(n);
    float rr = sqrt(r.x);
    float ang = r.y * 6.2831855;
    float up = sqrt(max(1.0 - r.x, 0.0));
    float3 away = tn * (rr * cos(ang)) + bn * (rr * sin(ang)) + n * up;
    float gets_out = 0.0;
",
    scene_probe_open!("gets_out", "away"),
    "\
    if (gets_out > 0.5) {
        rest = sh9(s0, s1, s2, s3, s4, s5, s6, s7, s8, away) * lightv.w;
    }
}
float3 bounce = probe_light + rest * (1.0 - share);
return float4(min(albedo, float3(0.95)) * (lightv.xyz * sun + bounce), 0.0);"
);

const SCENE_PROBE_GATHER_FRAGMENT_BODY: &str = "\
float2 ndc = in.ndc;
float4 view = float4(trace.view);
float4 eye = float4(trace.eye);
float w = view.x;
float h = view.y;
float x = clamp(floor((ndc.x * 0.5 + 0.5) * w), 0.0, w - 1.0);
float y = clamp(floor((0.5 - ndc.y * 0.5) * h), 0.0, h - 1.0);
int texel = int(y * w + x);
int i = texel >> 2;
int j = texel & 3;
int q = i >> 2;
int m = i & 3;
float4 info4 = point_normal.sample(point_samp, float2((float(q & 1023) + 0.5) / 1024.0, (float(q >> 10) + 0.5) / 2.0),
    level(0.0));
float info = m == 0 ? info4.x : (m == 1 ? info4.y : (m == 2 ? info4.z : info4.w));
float2 here = float2((x + 0.5) / w, (y + 0.5) / h);
if (info < -1.5) {
    return baked_tex.sample(point_samp, here, level(0.0));
}
if (info < 0.0) {
    return float4(0.0);
}
float rows = 2048.0;
float4 place = point_hi.sample(point_samp, float2(0.25, (info + 0.5) / rows), level(0.0));
float4 at = point_hi.sample(point_samp, float2(0.75, (info + 0.5) / rows), level(0.0));
float traces = at.y;
uint seed = probe_seed(at.x, place.w, traces);
float rays = eye.x;
float3 sum = float3(0.0);
float back = 0.0;
for (int k = 0; k < 1024 && float(k) < rays; ++k) {
    float4 ray = point_lo.sample(point_samp, float2((float(k) + 0.5) / rays, (info + 0.5) / rows),
        level(0.0));
    back = back + ray.w;
    float3 d = probe_dir(uint(k), seed);
    if (j == 0) {
        sum = sum + ray.xyz * 0.282095;
    } else {
        sum = sum + ray.xyz * 0.488603 * (j == 1 ? d.x : (j == 2 ? d.y : d.z));
    }
}
float kk = 12.566371 / rays;
float4 old = float4(0.0);
if (traces > 0.0) {
    old = baked_tex.sample(point_samp, here, level(0.0));
}
float share = 1.0 / (traces + 1.0);
float3 nw = old.xyz + (sum * kk - old.xyz) * share;
float counted = (j != 0 || back * 4.0 <= rays) ? 1.0 : 0.0;
return float4(nw, counted);";

const SCENE_PROBE_PACK_FRAGMENT_BODY: &str = "\
float2 ndc = in.ndc;
float4 view = float4(trace.view);
float w = view.x;
float h = view.y;
float x = clamp(floor((ndc.x * 0.5 + 0.5) * w), 0.0, w - 1.0);
float y = clamp(floor((0.5 - ndc.y * 0.5) * h), 0.0, h - 1.0);
if (y < 14.0) {
    return float4(0.0);
}
int i = int((y - 14.0) * w + x);
float4 a = baked_tex.sample(point_samp, state_uv(i * 4), level(0.0));
if (a.w < 0.5) {
    return float4(-1.0, 0.0, 0.0, 0.0);
}
float4 b = baked_tex.sample(point_samp, state_uv(i * 4 + 1), level(0.0));
float4 c = baked_tex.sample(point_samp, state_uv(i * 4 + 2), level(0.0));
float4 d = baked_tex.sample(point_samp, state_uv(i * 4 + 3), level(0.0));
float base = luma(a.xyz) * 0.282095;
float k = base > 0.000001 ? 2.0 / 3.0 * 0.488603 / base : 0.0;
float ratio = pack_ratio(float3(luma(b.xyz) * k, luma(c.xyz) * k, luma(d.xyz) * k));
return float4(max(a.xyz * 0.282095, float3(0.0)), ratio);";

const SCENE_LIGHTMAP_DILATE_FRAGMENT_BODY: &str = "\
float2 ndc = in.ndc;
float4 view = float4(trace.view);
float w = view.x;
float h = view.y;
float x = clamp(floor((ndc.x * 0.5 + 0.5) * w), 0.0, w - 1.0);
float y = clamp(floor((0.5 - ndc.y * 0.5) * h), 0.0, h - 1.0);
float4 c = baked_tex.sample(point_samp, float2((x + 0.5) / w, (y + 0.5) / h), level(0.0));
if (c.w > 0.5) {
    return c;
}
float3 sum = float3(0.0);
float k = 0.0;
for (int dy = -1; dy <= 1; ++dy) {
    for (int dx = -1; dx <= 1; ++dx) {
        float qx = x + float(dx);
        float qy = y + float(dy);
        if (!(dx == 0 && dy == 0) && qx >= 0.0 && qy >= 0.0 && qx < w && qy < h) {
            float4 q = baked_tex.sample(point_samp, float2((qx + 0.5) / w, (qy + 0.5) / h), level(0.0));
            if (q.w > 0.5) {
                sum = sum + q.xyz;
                k = k + 1.0;
            }
        }
    }
}
if (k > 0.0) {
    return float4(sum / k, 1.0);
}
if (float4(trace.spare).w > 0.5) {
    return float4(1.0, 1.0, 0.0, 1.0);
}
return float4(0.0);";
