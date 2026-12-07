//! Frozen copies of the original hand-written built-in MSL, kept only for tests.
//!
//! These four strings were once the shipping source of truth in
//! `msl.rs`; now the MSL is derived from the typed [`ir`](crate::ir). These frozen
//! literals let the codegen tests assert the derived MSL is *byte-for-byte* the
//! historical text — an independent oracle, not a tautology against the live
//! `msl.rs` accessors (which now project from the same IR the codegen does).
//!
//! If a body fragment is intentionally changed, update the matching literal here
//! and verify on a real Metal device (the headless backend does not compile MSL;
//! see `viso-msl-reserved-half`).

/// The original hand-written QUAD MSL, frozen as a codegen oracle.
pub const QUAD_MSL_ORIGINAL: &str = r##"
#include <metal_stdlib>
using namespace metal;

static inline uint pack_half2(float2 v) {
    return as_type<uint>(half2(v));
}

static inline float2 unpack_half2(uint w) {
    return float2(as_type<half2>(w));
}

struct InstanceIn {
    packed_float2 rect_pos;
    packed_float2 rect_size;
    packed_float4 color;
    float radius;
    float border_width;
    packed_float4 border_color;
};

struct Uniforms {
    packed_float2 viewport;
    packed_float2 shift;
    packed_float2 axis_x;
    packed_float2 axis_y;
    packed_float4 clip_rect;
    packed_float4 clip_radii;
    packed_float4 outer_rect;
    packed_float4 outer_radii;
    packed_float2 density;
    packed_float2 clip_shapes;
};

struct VOut {
    float4 position [[position]];
    float2 local;        // position from the rect's center (points)
    float2 half_size [[flat]];    // half extents of the rect (points)
    float radius [[flat]];
    float border_width [[flat]];
    uint4 colors [[flat]];        // fill then border, half floats two a word
};

vertex VOut vertex_main(uint vid [[vertex_id]],
                        uint iid [[instance_id]],
                        const device InstanceIn* instances [[buffer(1)]],
                        constant Uniforms& u [[buffer(0)]]) {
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
    return out;
}

// Signed distance to a rounded box (IQ), negative inside. `k` is the doubled,
// clamped corner radius.
// `half_ext` is the box's half-extents. (Do not name it `half` — that is a
// reserved MSL type name, the 16-bit float.)
static inline float box_sdf(float2 p, float2 center, float2 half_ext, float k) {
    float2 q = abs(p - center) - (half_ext - k);
    float2 mx = max(q, float2(0.0));
    return length(mx) + min(max(q.x, q.y), 0.0) - k;
}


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
}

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
}

fragment float4 fragment_main(VOut in [[stage_in]],
                              constant Uniforms& u [[buffer(0)]]) {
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
    return src * clip_cover(in.position.xy, u.density, u.clip_shapes, u.clip_rect, u.clip_radii, u.outer_rect, u.outer_radii);
}
"##;

/// The IMAGE MSL, frozen as a codegen oracle: the hand-written original with
/// the rounded mask a clip's composite and a rounded box's image cover by.
pub const IMAGE_MSL_ORIGINAL: &str = r##"
#include <metal_stdlib>
using namespace metal;

struct InstanceIn {
    packed_float2 rect_pos;
    packed_float2 rect_size;
    packed_float2 uv_pos;
    packed_float2 uv_size;
    packed_float4 color;
    packed_float2 mask_pos;
    packed_float2 mask_size;
    packed_float4 mask_radius;
    packed_float2 turn;
    float mask_shape;
    packed_float2 tone;
    float slot;
    float recolor;
};

struct Uniforms {
    packed_float2 viewport;
    packed_float2 shift;
    packed_float2 axis_x;
    packed_float2 axis_y;
    packed_float4 clip_rect;
    packed_float4 clip_radii;
    packed_float4 outer_rect;
    packed_float4 outer_radii;
    packed_float2 density;
    packed_float2 clip_shapes;
};

struct VOut {
    float4 position [[position]];
    float2 uv;
    float4 tint;
    float2 local;          // point-space sample position
    float2 mask_center;
    float2 mask_half;
    float4 mask_radius;    // lt, rt, rb, lb; all 0 = unmasked
    float mask_shape [[flat]];      // the mask's corner shape
    float2 tone [[flat]];           // an HDR texture's peak and the light it rolls off into
    float slot [[flat]];            // the texture's entry in a texture table
    float recolor [[flat]];         // 1 paints the image in the tint, 0 multiplies it
};

vertex VOut vertex_main(uint vid [[vertex_id]],
                        uint iid [[instance_id]],
                        const device InstanceIn* instances [[buffer(1)]],
                        constant Uniforms& u [[buffer(0)]]) {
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
    return out;
}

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
}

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
}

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
}

fragment float4 fragment_main(VOut in [[stage_in]],
                              constant Uniforms& u [[buffer(0)]],
                              texture2d<float> tex [[texture(0)]],
                              sampler samp [[sampler(0)]]) {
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
    return texel * (t * (cov * clip_cover(in.position.xy, u.density, u.clip_shapes, u.clip_rect, u.clip_radii, u.outer_rect, u.outer_radii)));
}
"##;

/// The intended GLYPHRUN MSL, frozen as a codegen oracle.
///
/// The glyph path samples a single-channel A8 coverage atlas directly (`cov =
/// texel.r`), adjusted by the ink's luminance; there is no
/// signed-distance decode and no per-instance `px_range`.
/// This text is the on-device-verified target, not a pre-migration baseline.
pub const GLYPHRUN_MSL_ORIGINAL: &str = r##"
#include <metal_stdlib>
using namespace metal;

struct InstanceIn {
    packed_float2 rect_pos;
    packed_float2 rect_size;
    packed_float2 uv_pos;
    packed_float2 uv_size;
    packed_float4 color;
    packed_float2 turn;
    float grow;
};

struct Uniforms {
    packed_float2 viewport;
    packed_float2 shift;
    packed_float2 axis_x;
    packed_float2 axis_y;
    packed_float4 clip_rect;
    packed_float4 clip_radii;
    packed_float4 outer_rect;
    packed_float4 outer_radii;
    packed_float2 density;
    packed_float2 clip_shapes;
};

struct VOut {
    float4 position [[position]];
    float2 uv;
    float4 color;
};

vertex VOut vertex_main(uint vid [[vertex_id]],
                        uint iid [[instance_id]],
                        const device InstanceIn* instances [[buffer(1)]],
                        constant Uniforms& u [[buffer(0)]]) {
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
    return out;
}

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
}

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
}

fragment float4 fragment_main(VOut in [[stage_in]],
                              constant Uniforms& u [[buffer(0)]],
                              texture2d<float> tex [[texture(0)]],
                              sampler samp [[sampler(0)]]) {
    // Single-channel A8 coverage sampled directly: the atlas texel's red channel
    // is exact per-pixel coverage. Modulate the run color by it, premultiplied.
    float cov = ink_coverage(tex.sample(samp, in.uv).r, in.color.rgb);
    float a = in.color.a * cov;
    return float4(in.color.rgb * a, a) * clip_cover(in.position.xy, u.density, u.clip_shapes, u.clip_rect, u.clip_radii, u.outer_rect, u.outer_radii);
}
"##;

/// The intended MTSDF MSL, frozen as a codegen oracle.
///
/// The scalable text lane: an RGBA field whose three color channels are per-edge
/// signed distances and whose alpha is the true signed distance. Their median
/// reconstructs a corner the A8 lane cannot, and the varying `span` carries the
/// quad's device-pixel-per-uv scale so the range converts to pixels without a
/// derivative. This text is the on-device-verified target, not a pre-migration
/// baseline.
pub const MTSDF_MSL_ORIGINAL: &str = r##"
#include <metal_stdlib>
using namespace metal;

struct InstanceIn {
    packed_float2 rect_pos;
    packed_float2 rect_size;
    packed_float2 uv_pos;
    packed_float2 uv_size;
    packed_float4 color;
    packed_float2 turn;
    float grow;
};

struct Uniforms {
    packed_float2 viewport;
    packed_float2 shift;
    packed_float2 axis_x;
    packed_float2 axis_y;
    packed_float4 clip_rect;
    packed_float4 clip_radii;
    packed_float4 outer_rect;
    packed_float4 outer_radii;
    packed_float2 density;
    packed_float2 clip_shapes;
};

struct VOut {
    float4 position [[position]];
    float2 uv;
    float4 color;
    float grow [[flat]];
};

vertex VOut vertex_main(uint vid [[vertex_id]],
                        uint iid [[instance_id]],
                        const device InstanceIn* instances [[buffer(1)]],
                        constant Uniforms& u [[buffer(0)]]) {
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
    return out;
}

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
}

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
}

fragment float4 fragment_main(VOut in [[stage_in]],
                              constant Uniforms& u [[buffer(0)]],
                              texture2d<float> tex [[texture(0)]],
                              sampler samp [[sampler(0)]]) {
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
    return float4(in.color.rgb * a, a) * clip_cover(in.position.xy, u.density, u.clip_shapes, u.clip_rect, u.clip_radii, u.outer_rect, u.outer_radii);
}
"##;

/// The original hand-written MESH MSL, frozen as a codegen oracle.
pub const MESH_MSL_ORIGINAL: &str = r##"
#include <metal_stdlib>
using namespace metal;

struct VertexIn {
    packed_float2 pos;
    packed_float4 color;
    float edge;
    packed_float2 extrude;
};

struct Uniforms {
    packed_float2 viewport;
    packed_float2 shift;
    packed_float2 axis_x;
    packed_float2 axis_y;
    packed_float4 clip_rect;
    packed_float4 clip_radii;
    packed_float4 outer_rect;
    packed_float4 outer_radii;
    packed_float2 density;
    packed_float2 clip_shapes;
};

struct VOut {
    float4 position [[position]];
    float4 color;
    float edge;
};

vertex VOut vertex_main(uint vid [[vertex_id]],
                        const device VertexIn* verts [[buffer(0)]],
                        constant Uniforms& u [[buffer(1)]]) {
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
    return out;
}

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
}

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
}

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
}

fragment float4 fragment_main(VOut in [[stage_in]],
                              constant Uniforms& u [[buffer(1)]]) {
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
    return color;
}
"##;

/// The AnalyticRRect MSL, frozen as a codegen oracle.
///
/// Unlike the four pre-existing built-ins, this family has no pre-migration
/// hand-written source: it was introduced directly on the typed IR, so its oracle
/// is the codegen output itself, locked by the byte-equivalence self-consistency
/// test. It still needs a one-time real-Metal compile to trust (the headless
/// backend does not compile MSL; see `viso-msl-reserved-half`).
pub const ANALYTIC_RRECT_MSL_ORIGINAL: &str = r##"
#include <metal_stdlib>
using namespace metal;

struct InstanceIn {
    packed_float2 rect_pos;
    packed_float2 rect_size;
    packed_float4 color;
    packed_float4 radius;
    float border_width;
    packed_float4 border_color;
    float shape;
};

struct Uniforms {
    packed_float2 viewport;
    packed_float2 shift;
    packed_float2 axis_x;
    packed_float2 axis_y;
    packed_float4 clip_rect;
    packed_float4 clip_radii;
    packed_float4 outer_rect;
    packed_float4 outer_radii;
    packed_float2 density;
    packed_float2 clip_shapes;
};

struct VOut {
    float4 position [[position]];
    float2 local;        // pixel-space position relative to the padded rect
    float2 half_size;    // half extents of the rect (pixels)
    float2 center;       // rect center (pixels)
    float4 radius;       // per-corner radius: lt, rt, rb, lb
    float border_width;
    float4 color;
    float4 border_color;
    float shape [[flat]];         // the corners' shape
};

vertex VOut vertex_main(uint vid [[vertex_id]],
                        uint iid [[instance_id]],
                        const device InstanceIn* instances [[buffer(1)]],
                        constant Uniforms& u [[buffer(0)]]) {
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
    return out;
}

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
}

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
}

fragment float4 fragment_main(VOut in [[stage_in]],
                              constant Uniforms& u [[buffer(0)]]) {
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
    return src * clip_cover(in.position.xy, u.density, u.clip_shapes, u.clip_rect, u.clip_radii, u.outer_rect, u.outer_radii);
}
"##;

/// The AnalyticEllipse MSL, frozen as a codegen oracle. Same provenance as
/// [`ANALYTIC_RRECT_MSL_ORIGINAL`].
pub const ANALYTIC_ELLIPSE_MSL_ORIGINAL: &str = r##"
#include <metal_stdlib>
using namespace metal;

struct InstanceIn {
    packed_float2 rect_pos;
    packed_float2 rect_size;
    packed_float4 color;
    float border_width;
    packed_float4 border_color;
};

struct Uniforms {
    packed_float2 viewport;
    packed_float2 shift;
    packed_float2 axis_x;
    packed_float2 axis_y;
    packed_float4 clip_rect;
    packed_float4 clip_radii;
    packed_float4 outer_rect;
    packed_float4 outer_radii;
    packed_float2 density;
    packed_float2 clip_shapes;
};

struct VOut {
    float4 position [[position]];
    float2 local;        // pixel-space position relative to the padded rect
    float2 half_size;    // ellipse radii = half extents (pixels)
    float2 center;       // ellipse center (pixels)
    float border_width;
    float4 color;
    float4 border_color;
};

vertex VOut vertex_main(uint vid [[vertex_id]],
                        uint iid [[instance_id]],
                        const device InstanceIn* instances [[buffer(1)]],
                        constant Uniforms& u [[buffer(0)]]) {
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
    return out;
}

// Signed distance to an axis-aligned ellipse, negative inside. The point is
// normalized by the per-axis radii and offset by the unit circle, then scaled
// back by the smaller radius to approximate pixel-space distance for the AA
// ramp. `radii` are the ellipse's half-extents.
static inline float ellipse_sdf(float2 p, float2 center, float2 radii) {
    float2 n = (p - center) / radii;
    return (length(n) - 1.0) * min(radii.x, radii.y);
}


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
}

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
}

fragment float4 fragment_main(VOut in [[stage_in]],
                              constant Uniforms& u [[buffer(0)]]) {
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
    return src * clip_cover(in.position.xy, u.density, u.clip_shapes, u.clip_rect, u.clip_radii, u.outer_rect, u.outer_radii);
}
"##;

/// The AnalyticCapsule MSL, frozen as a codegen oracle. Same provenance as
/// [`ANALYTIC_RRECT_MSL_ORIGINAL`]: a new family with no historical hand-
/// written Metal, so the oracle is the codegen output itself, locked by the
/// byte-equivalence self-check in `codegen_msl`.
pub const ANALYTIC_CAPSULE_MSL_ORIGINAL: &str = r##"
#include <metal_stdlib>
using namespace metal;

struct InstanceIn {
    packed_float2 rect_pos;
    packed_float2 rect_size;
    packed_float4 color;
    float border_width;
    packed_float4 border_color;
};

struct Uniforms {
    packed_float2 viewport;
    packed_float2 shift;
    packed_float2 axis_x;
    packed_float2 axis_y;
    packed_float4 clip_rect;
    packed_float4 clip_radii;
    packed_float4 outer_rect;
    packed_float4 outer_radii;
    packed_float2 density;
    packed_float2 clip_shapes;
};

struct VOut {
    float4 position [[position]];
    float2 local;        // pixel-space position relative to the padded rect
    float2 half_size;    // box half extents (pixels); capsule radius = min of the two
    float2 center;       // capsule center (pixels)
    float border_width;
    float4 color;
    float4 border_color;
};

vertex VOut vertex_main(uint vid [[vertex_id]],
                        uint iid [[instance_id]],
                        const device InstanceIn* instances [[buffer(1)]],
                        constant Uniforms& u [[buffer(0)]]) {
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
    return out;
}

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
}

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
}

fragment float4 fragment_main(VOut in [[stage_in]],
                              constant Uniforms& u [[buffer(0)]]) {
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
    return src * clip_cover(in.position.xy, u.density, u.clip_shapes, u.clip_rect, u.clip_radii, u.outer_rect, u.outer_radii);
}
"##;

/// The AnalyticLine MSL, frozen as a codegen oracle.
///
/// Like the other analytic families, this has no pre-migration hand-written
/// source: it was introduced directly on the typed IR, so its oracle is the
/// codegen output itself, locked by the byte-equivalence self-consistency test.
/// It still needs a one-time real-Metal compile to trust (the headless backend
/// does not compile MSL; see `viso-msl-reserved-half`).
pub const ANALYTIC_LINE_MSL_ORIGINAL: &str = r##"
#include <metal_stdlib>
using namespace metal;

struct InstanceIn {
    packed_float2 p0;
    packed_float2 p1;
    float width;
    packed_float4 color;
    uint cap;
    uint join;
    float miter_limit;
    float border_width;
    packed_float4 border_color;
};

struct Uniforms {
    packed_float2 viewport;
    packed_float2 shift;
    packed_float2 axis_x;
    packed_float2 axis_y;
    packed_float4 clip_rect;
    packed_float4 clip_radii;
    packed_float4 outer_rect;
    packed_float4 outer_radii;
    packed_float2 density;
    packed_float2 clip_shapes;
};

struct VOut {
    float4 position [[position]];
    float2 local;        // pixel-space sample position
    float2 seg_a;        // segment start (pixels)
    float2 seg_b;        // segment end (pixels)
    float half_width;    // stroke half-width (pixels)
    uint cap [[flat]];            // 0=butt 1=square 2=round
    uint join [[flat]];           // 0=miter 1=bevel 2=round
    float miter_limit;
    float border_width;
    float4 color;
    float4 border_color;
};

vertex VOut vertex_main(uint vid [[vertex_id]],
                        uint iid [[instance_id]],
                        const device InstanceIn* instances [[buffer(1)]],
                        constant Uniforms& u [[buffer(0)]]) {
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
    return out;
}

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
}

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
}

fragment float4 fragment_main(VOut in [[stage_in]],
                              constant Uniforms& u [[buffer(0)]]) {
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
    return src * clip_cover(in.position.xy, u.density, u.clip_shapes, u.clip_rect, u.clip_radii, u.outer_rect, u.outer_radii);
}
"##;

/// The Gradient MSL, frozen as a codegen oracle.
///
/// Unlike the other literals here, the Gradient built-in never had hand-written
/// text: it is a new primitive whose source of truth is `gradient_ir`
/// (crate::ir::module). This literal is the *first* emitted `emit_msl` output,
/// captured verbatim so the byte-equivalence test pins the codegen against a fixed
/// reference. A real Metal device has not yet compiled it (the headless backend
/// does not compile MSL; see `viso-msl-reserved-half`).
pub const GRADIENT_MSL_ORIGINAL: &str = r##"
#include <metal_stdlib>
using namespace metal;

struct InstanceIn {
    packed_float4 rect;
    uint kind;
    uint extend;
    packed_float4 points;
    float lut_v;
    uint use_lut;
    packed_float4 color0;
    packed_float4 color1;
    packed_float4 mask;
    packed_float4 mask_radius;
    packed_float4 cover;
    float mask_shape;
    packed_float4 frame;
};

struct Uniforms {
    packed_float2 viewport;
    packed_float2 shift;
    packed_float2 axis_x;
    packed_float2 axis_y;
    packed_float4 clip_rect;
    packed_float4 clip_radii;
    packed_float4 outer_rect;
    packed_float4 outer_radii;
    packed_float2 density;
    packed_float2 clip_shapes;
};

struct VOut {
    float4 position [[position]];
    float2 local;          // pixel-space sample position
    float2 cover_uv;       // coverage page uv
    uint covered [[flat]];          // 1 = the coverage page applies
    float2 rect_min;       // rect top-left (pixels)
    float2 rect_max;       // rect bottom-right (pixels)
    uint kind [[flat]];             // 0=linear 1=radial 2=sweep
    uint extend [[flat]];           // 0=clamp 1=repeat 2=mirror
    float2 g0;             // gradient p0 (pixels) / radial sample in the unit frame
    float2 g1;             // gradient p1 / (center distance, start radius) / (angle,_)
    float lut_v;           // LUT row for this gradient
    uint use_lut [[flat]];          // 0=inline 2-stop 1=LUT
    float4 color0;         // inline stop 0 (premultiplied)
    float4 color1;         // inline stop 1 (premultiplied)
    float2 mask_center;
    float2 mask_half;
    float4 mask_radius;    // lt, rt, rb, lb; all 0 = unmasked
    float mask_shape [[flat]];      // the mask's corner shape
};

vertex VOut vertex_main(uint vid [[vertex_id]],
                        uint iid [[instance_id]],
                        const device InstanceIn* instances [[buffer(1)]],
                        constant Uniforms& u [[buffer(0)]]) {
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
    return out;
}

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
}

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
}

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
}

fragment float4 fragment_main(VOut in [[stage_in]],
                              constant Uniforms& u [[buffer(0)]],
                              texture2d<float> tex [[texture(0)]],
                              texture2d<float> dst_tex [[texture(1)]],
                              sampler samp [[sampler(0)]]) {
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
    return color;
}
"##;

/// The AnalyticShadow MSL, frozen as a codegen oracle. Same provenance as
/// [`ANALYTIC_CAPSULE_MSL_ORIGINAL`]: a new family with no historical hand-
/// written Metal, so the oracle is the codegen output itself, locked by the
/// byte-equivalence self-check in `codegen_msl`.
pub const ANALYTIC_SHADOW_MSL_ORIGINAL: &str = r##"
#include <metal_stdlib>
using namespace metal;

struct InstanceIn {
    packed_float2 rect_pos;
    packed_float2 rect_size;
    packed_float4 color;
    packed_float4 radius;
    packed_float2 offset;
    float sigma;
    float spread;
    uint shape;
    uint inner;
};

struct Uniforms {
    packed_float2 viewport;
    packed_float2 shift;
    packed_float2 axis_x;
    packed_float2 axis_y;
    packed_float4 clip_rect;
    packed_float4 clip_radii;
    packed_float4 outer_rect;
    packed_float4 outer_radii;
    packed_float2 density;
    packed_float2 clip_shapes;
};

struct VOut {
    float4 position [[position]];
    float2 local;        // pixel-space position relative to the padded rect
    float2 half_size;    // half extents of the source rect (pixels)
    float2 center;       // source rect center (pixels)
    float4 radius;       // per-corner radius: lt, rt, rb, lb
    float2 offset;       // shadow offset (pixels)
    float sigma;         // blur standard deviation (pixels)
    float spread;        // silhouette grow/shrink (pixels)
    uint shape [[flat]];          // 0=rounded box 1=ellipse 2=capsule
    uint inner [[flat]];          // 0=outer drop shadow 1=inner shadow
    float4 color;
};

vertex VOut vertex_main(uint vid [[vertex_id]],
                        uint iid [[instance_id]],
                        const device InstanceIn* instances [[buffer(1)]],
                        constant Uniforms& u [[buffer(0)]]) {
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
    return out;
}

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
}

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
}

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
}

fragment float4 fragment_main(VOut in [[stage_in]],
                              constant Uniforms& u [[buffer(0)]]) {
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
    return float4(in.color.rgb * fa, fa) * clip_cover(in.position.xy, u.density, u.clip_shapes, u.clip_rect, u.clip_radii, u.outer_rect, u.outer_radii);
}
"##;
