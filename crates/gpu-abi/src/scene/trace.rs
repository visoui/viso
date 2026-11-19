//! The path-traced view ([`SceneProgram::Trace`](super::SceneProgram::Trace)
//! and [`TraceShow`](super::SceneProgram::TraceShow)): each pixel one more
//! path through a still world held in a texture, blended into the mean the
//! fill before left; then that mean exposed and tone mapped. What a path does
//! is the CPU path tracer's (a surface returns its albedo times the sun's
//! color by the cosine toward it and times the light arriving from around
//! it): the same hashes draw the same random numbers.
//!
//! The world texture (`rgba32float`, [`TRACE_WIDTH`] texels a row, read
//! through the nearest sampler in [`TRACE_WORLD_SLOT`]) holds a bounding
//! volume hierarchy's nodes from texel 0, [`TRACE_NODE_TEXELS`] each, its
//! children depth first (an inner node's first child just after it) so a
//! ray walks it without a stack:
//!
//! ```text
//!   0  lo.xyz, the node to go on to past this one and all under it (-1: none)
//!   1  hi.xyz, -1 for an inner node, else its first triangle × 32 + count
//! ```
//!
//! and from [`TraceUniforms::world`]`[0]` its triangles,
//! [`TRACE_TRIANGLE_TEXELS`] each:
//!
//! ```text
//!   0  a corner, its albedo's red      3  the corner's normal
//!   1  the edge from it, green         4  the second corner's
//!   2  the other edge, blue            5  the third's
//! ```

use super::{FrameUniforms, LIGHT_MAP_SLOT, SceneTextures, sh_irradiance, tonemap};

/// The texels a row of the world texture holds.
pub const TRACE_WIDTH: u32 = 1024;
/// The texels of one node, and of one triangle.
pub const TRACE_NODE_TEXELS: u32 = 2;
pub const TRACE_TRIANGLE_TEXELS: u32 = 6;
/// The most triangles a traced world holds: a leaf's first triangle times
/// 32 stays a whole number a float holds exactly.
pub const TRACE_MAX_TRIANGLES: usize = 1 << 19;
/// The most nodes a ray visits.
pub const TRACE_STEPS: u32 = 4096;
/// The most triangles a leaf holds.
pub const TRACE_LEAF: u32 = 16;
/// The most bounces a path takes.
pub const TRACE_MAX_BOUNCES: u32 = 8;
/// The random dimensions one path draws from: the pixel's jitter, four a
/// bounce (the sun's two, the bounce's two), then one a bounce for Russian
/// roulette.
pub const TRACE_DIMS: u32 = 64;
/// The texture slot of the world, read through the nearest sampler.
pub const TRACE_WORLD_SLOT: usize = LIGHT_MAP_SLOT;
/// The texture slot of the mean so far, read through the nearest sampler.
pub const TRACE_HISTORY_SLOT: usize = 6;

/// The traced view's uniform block, uniform slot 1 of a
/// [`SceneProgram::Trace`](super::SceneProgram::Trace) or
/// [`TraceShow`](super::SceneProgram::TraceShow) draw. 304 bytes.
#[derive(Debug, Clone, Copy, PartialEq, Default)]
#[repr(C)]
pub struct TraceUniforms {
    /// Clip to world space of the view, column-major.
    pub inv_view_proj: [f32; 16],
    /// The eye, then the sample this fill traces.
    pub eye: [f32; 4],
    /// The unit direction toward the sun, then the cosine of its disc's
    /// half width.
    pub sun: [f32; 4],
    /// The sun's color, its intensity in, then how strongly the sky
    /// lights.
    pub light: [f32; 4],
    /// The sky's irradiance over π as nine spherical harmonic terms.
    pub sky: [[f32; 4]; 9],
    /// The world texture's first triangle texel, the bounces a path takes,
    /// how far a ray starts off the surface it leaves, and the texture's
    /// rows.
    pub world: [f32; 4],
    /// The target's width and height in texels, the share of the mean this
    /// fill's path takes (`1 / (sample + 1)`), and the brightest a path's
    /// light past its first surface reads (`0` for no limit).
    pub view: [f32; 4],
    /// Spare.
    pub spare: [f32; 4],
}

/// The PCG hash of `v`.
#[inline]
pub fn trace_pcg(v: u32) -> u32 {
    let s = v.wrapping_mul(747_796_405).wrapping_add(2_891_336_453);
    let w = ((s >> ((s >> 28) + 4)) ^ s).wrapping_mul(277_803_737);
    (w >> 22) ^ w
}

/// The `dim`th random number in `[0, 1)` of `sample` at `pixel`.
#[inline]
pub fn trace_random(pixel: u32, sample: u32, dim: u32) -> f32 {
    let h = trace_pcg(pixel ^ trace_pcg(sample.wrapping_mul(TRACE_DIMS).wrapping_add(dim)));
    (h >> 8) as f32 * (1.0 / 16_777_216.0)
}

type V3 = [f32; 3];

#[inline]
fn sub(a: V3, b: V3) -> V3 {
    [a[0] - b[0], a[1] - b[1], a[2] - b[2]]
}

#[inline]
fn add(a: V3, b: V3) -> V3 {
    [a[0] + b[0], a[1] + b[1], a[2] + b[2]]
}

#[inline]
fn scale(a: V3, k: f32) -> V3 {
    [a[0] * k, a[1] * k, a[2] * k]
}

#[inline]
fn mul(a: V3, b: V3) -> V3 {
    [a[0] * b[0], a[1] * b[1], a[2] * b[2]]
}

#[inline]
fn dot(a: V3, b: V3) -> f32 {
    a[0] * b[0] + a[1] * b[1] + a[2] * b[2]
}

#[inline]
fn cross(a: V3, b: V3) -> V3 {
    [
        a[1] * b[2] - a[2] * b[1],
        a[2] * b[0] - a[0] * b[2],
        a[0] * b[1] - a[1] * b[0],
    ]
}

#[inline]
fn unit(a: V3) -> V3 {
    let l = dot(a, a).sqrt();
    if l > 0.0 { scale(a, 1.0 / l) } else { a }
}

#[inline]
fn xyz(v: [f32; 4]) -> V3 {
    [v[0], v[1], v[2]]
}

/// A color's luminance (Rec. 709).
#[inline]
pub fn trace_luminance(c: V3) -> f32 {
    0.2126 * c[0] + 0.7152 * c[1] + 0.0722 * c[2]
}

/// Two unit vectors across unit `n`.
#[inline]
pub fn trace_frame(n: V3) -> (V3, V3) {
    let s = 1.0f32.copysign(n[2]);
    let a = -1.0 / (s + n[2]);
    let b = n[0] * n[1] * a;
    (
        [1.0 + s * n[0] * n[0] * a, s * b, -s * n[0]],
        [b, s + n[1] * n[1] * a, -n[1]],
    )
}

/// Texel `i` of the world texture of `rows` rows.
#[inline]
fn fetch(tex: &dyn SceneTextures, i: f32, rows: f32) -> [f32; 4] {
    let w = TRACE_WIDTH as f32;
    let y = (i / w).floor();
    let x = i - y * w;
    tex.sample(
        TRACE_WORLD_SLOT,
        [(x + 0.5) / w, (y + 0.5) / rows],
        [0.0; 2],
        [0.0; 2],
    )
}

/// Where a ray of reciprocal direction `inv` enters the box `lo..hi`
/// before `far`, else infinity.
#[inline]
pub fn trace_enter(lo: V3, hi: V3, from: V3, inv: V3, far: f32) -> f32 {
    let (mut t0, mut t1) = (0.0f32, far);
    for k in 0..3 {
        let a = (lo[k] - from[k]) * inv[k];
        let b = (hi[k] - from[k]) * inv[k];
        let (a, b) = (a.min(b), a.max(b));
        t0 = t0.max(a);
        t1 = t1.min(b);
    }
    if t0 <= t1 { t0 } else { f32::INFINITY }
}

/// The distance along a ray to the triangle at corner `a` with edges `e1`,
/// `e2` within `(near, far)`, either side of it, and the hit's barycentric
/// `u`, `v`.
#[inline]
pub fn trace_meet(
    a: V3,
    e1: V3,
    e2: V3,
    from: V3,
    dir: V3,
    near: f32,
    far: f32,
) -> Option<(f32, f32, f32)> {
    let p = cross(dir, e2);
    let det = dot(e1, p);
    if det.abs() < 1e-12 {
        return None;
    }
    let inv = 1.0 / det;
    let s = sub(from, a);
    let u = dot(s, p) * inv;
    if !(0.0..=1.0).contains(&u) {
        return None;
    }
    let q = cross(s, e1);
    let v = dot(dir, q) * inv;
    if v < 0.0 || u + v > 1.0 {
        return None;
    }
    let d = dot(e2, q) * inv;
    (d > near && d < far).then_some((d, u, v))
}

/// The nearest triangle a ray from `from` along unit `dir` meets in
/// `near..far` (the first found where `any`): its distance, number and
/// barycentric `u`, `v`.
fn cast(
    t: &TraceUniforms,
    tex: &dyn SceneTextures,
    from: V3,
    dir: V3,
    near: f32,
    far: f32,
    any: bool,
) -> Option<(f32, f32, f32, f32)> {
    let rows = t.world[3];
    let inv = dir.map(|d| 1.0 / d);
    let mut best = far;
    let mut hit = None;
    let mut node = 0.0f32;
    for _ in 0..TRACE_STEPS {
        if node < 0.0 {
            break;
        }
        let a = fetch(tex, node * TRACE_NODE_TEXELS as f32, rows);
        let b = fetch(tex, node * TRACE_NODE_TEXELS as f32 + 1.0, rows);
        if trace_enter(xyz(a), xyz(b), from, inv, best) >= best {
            node = a[3];
            continue;
        }
        if b[3] < 0.0 {
            node += 1.0;
            continue;
        }
        let first = (b[3] / 32.0).floor();
        let count = b[3] - first * 32.0;
        for k in 0..TRACE_LEAF {
            if k as f32 >= count {
                break;
            }
            let i = first + k as f32;
            let base = t.world[0] + i * TRACE_TRIANGLE_TEXELS as f32;
            let p0 = fetch(tex, base, rows);
            let e1 = fetch(tex, base + 1.0, rows);
            let e2 = fetch(tex, base + 2.0, rows);
            if let Some((d, u, v)) = trace_meet(xyz(p0), xyz(e1), xyz(e2), from, dir, near, best) {
                best = d;
                hit = Some((d, i, u, v));
                if any {
                    return hit;
                }
            }
        }
        node = a[3];
    }
    hit
}

/// Light `l` a path brought after `bounce` surfaces, held to `clamp`
/// (none at `0`) past the first.
#[inline]
pub fn trace_held(l: V3, bounce: u32, clamp: f32) -> V3 {
    if bounce <= 1 || clamp <= 0.0 {
        return l;
    }
    let y = trace_luminance(l);
    if y > clamp { scale(l, clamp / y) } else { l }
}

/// The ray of the view through clip-space point `ndc`: where it starts on
/// the near plane and its unit direction.
#[inline]
pub fn trace_ray(inv: &[f32; 16], ndc: [f32; 2]) -> (V3, V3) {
    let at = |z: f32| {
        let v = [ndc[0], ndc[1], z, 1.0];
        let p: [f32; 4] =
            core::array::from_fn(|r| (0..4).map(|c| inv[c * 4 + r] * v[c]).sum::<f32>());
        let w = if p[3].abs() > 1e-20 { p[3] } else { 1e-20 };
        [p[0] / w, p[1] / w, p[2] / w]
    };
    let (near, mid) = (at(1.0), at(0.5));
    (near, unit(sub(mid, near)))
}

/// The light sample `t.eye[3]` of the path through clip-space point `ndc`
/// brings, and of it the sun's on its first surface.
pub fn trace_path(t: &TraceUniforms, ndc: [f32; 2], tex: &dyn SceneTextures) -> (V3, V3) {
    let [w, h] = [t.view[0], t.view[1]];
    let px = ((ndc[0] * 0.5 + 0.5) * w).floor().clamp(0.0, w - 1.0);
    let py = ((0.5 - ndc[1] * 0.5) * h).floor().clamp(0.0, h - 1.0);
    let pixel = (py * w + px) as u32;
    let sample = t.eye[3] as u32;
    let r = |dim: u32| trace_random(pixel, sample, dim);
    let jx = (px + r(0)) / w * 2.0 - 1.0;
    let jy = 1.0 - (py + r(1)) / h * 2.0;
    let (mut from, mut dir) = trace_ray(&t.inv_view_proj, [jx, jy]);
    let toward = xyz(t.sun);
    let cos_edge = t.sun[3];
    let sun_color = xyz(t.light);
    let ambient = t.light[3];
    let bounces = (t.world[1] as u32).min(TRACE_MAX_BOUNCES);
    let lift = t.world[2];
    let clamp = t.view[3];
    let rows = t.world[3];
    let (sun_t, sun_b) = trace_frame(toward);
    let mut through = [1.0f32; 3];
    let mut gathered = [0.0f32; 3];
    let mut direct = [0.0f32; 3];
    let mut near = 0.0f32;
    for bounce in 0..=bounces {
        let Some((d, tri, u, v)) = cast(t, tex, from, dir, near, f32::MAX, false) else {
            let sky = sh_irradiance(&t.sky, dir).map(|c| c * ambient);
            gathered = add(gathered, trace_held(mul(through, sky), bounce, clamp));
            break;
        };
        if bounce == bounces {
            break;
        }
        let base = t.world[0] + tri * TRACE_TRIANGLE_TEXELS as f32;
        let t1 = fetch(tex, base + 1.0, rows);
        let t2 = fetch(tex, base + 2.0, rows);
        let t0 = fetch(tex, base, rows);
        let albedo = [t0[3], t1[3], t2[3]];
        let face = unit(cross(xyz(t1), xyz(t2)));
        let side = if dot(face, dir) > 0.0 { -1.0 } else { 1.0 };
        let face = scale(face, side);
        let n0 = xyz(fetch(tex, base + 3.0, rows));
        let n1 = xyz(fetch(tex, base + 4.0, rows));
        let n2 = xyz(fetch(tex, base + 5.0, rows));
        let (u, v) = (u.clamp(0.0, 1.0), v.clamp(0.0, 1.0 - u.clamp(0.0, 1.0)));
        let m = add(add(scale(n0, 1.0 - u - v), scale(n1, u)), scale(n2, v));
        let mut n = if dot(m, m) > 1e-12 {
            scale(unit(m), side)
        } else {
            face
        };
        if dot(n, face) <= 0.0 {
            n = face;
        }
        let hit = add(from, scale(dir, d));
        through = mul(through, albedo);
        let off = add(hit, scale(face, lift));
        let k = 2 + bounce * 4;
        // The sun, over its disc.
        let (a, b) = (r(k), r(k + 1));
        let z = 1.0 - a * (1.0 - cos_edge);
        let sr = (1.0 - z * z).max(0.0).sqrt();
        let (sn, cs) = (b * core::f32::consts::TAU).sin_cos();
        let l = add(
            add(scale(sun_t, sr * cs), scale(sun_b, sr * sn)),
            scale(toward, z),
        );
        let nl = dot(n, l);
        if nl > 0.0
            && dot(face, l) > 0.0
            && cast(t, tex, off, l, -0.5 * lift, f32::MAX, true).is_none()
        {
            let lit = mul(through, scale(sun_color, nl));
            if bounce == 0 {
                direct = lit;
            } else {
                gathered = add(gathered, trace_held(lit, bounce, clamp));
            }
        }
        // Onward, cosine-weighted about the shading normal.
        let (a, b) = (r(k + 2), r(k + 3));
        let (tn, bn) = trace_frame(n);
        let rr = a.sqrt();
        let (sn, cs) = (b * core::f32::consts::TAU).sin_cos();
        let up = (1.0 - a).max(0.0).sqrt();
        dir = unit(add(
            add(scale(tn, rr * cs), scale(bn, rr * sn)),
            scale(n, up),
        ));
        if dot(dir, face) <= 0.0 {
            break;
        }
        from = off;
        near = -0.5 * lift;
        if bounce >= 2 {
            let keep = through[0].max(through[1]).max(through[2]).min(0.95);
            if r(2 + bounces * 4 + bounce) >= keep {
                break;
            }
            through = scale(through, 1.0 / keep);
        }
    }
    (add(gathered, direct), direct)
}

/// A [`SceneProgram::Trace`](super::SceneProgram::Trace) fragment at
/// clip-space point `ndc`: the mean so far (slot
/// [`TRACE_HISTORY_SLOT`]) moved toward this fill's path by
/// `t.view[2]`.
pub fn shade_trace(t: &TraceUniforms, ndc: [f32; 2], tex: &dyn SceneTextures) -> [f32; 4] {
    let (light, _) = trace_path(t, ndc, tex);
    let uv = [ndc[0] * 0.5 + 0.5, 0.5 - ndc[1] * 0.5];
    let was = tex.sample(TRACE_HISTORY_SLOT, uv, [0.0; 2], [0.0; 2]);
    let k = t.view[2];
    [
        was[0] + (light[0] - was[0]) * k,
        was[1] + (light[1] - was[1]) * k,
        was[2] + (light[2] - was[2]) * k,
        1.0,
    ]
}

/// A [`SceneProgram::TraceShow`](super::SceneProgram::TraceShow) fragment
/// at clip-space point `ndc`: the mean (slot [`TRACE_HISTORY_SLOT`])
/// exposed, and tone mapped where the target holds no more than white.
pub fn shade_trace_show(frame: &FrameUniforms, ndc: [f32; 2], tex: &dyn SceneTextures) -> [f32; 4] {
    let uv = [ndc[0] * 0.5 + 0.5, 0.5 - ndc[1] * 0.5];
    let c = tex.sample(TRACE_HISTORY_SLOT, uv, [0.0; 2], [0.0; 2]);
    let m = [c[0], c[1], c[2]].map(|v| v * frame.camera[3]);
    if frame.past_white() {
        let m = m.map(|v| v.clamp(0.0, super::shade::PAST_WHITE));
        return [m[0], m[1], m[2], 1.0];
    }
    let c = tonemap(m);
    [
        c[0].clamp(0.0, 1.0),
        c[1].clamp(0.0, 1.0),
        c[2].clamp(0.0, 1.0),
        1.0,
    ]
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_hash_is_the_pcg_hash() {
        // The published PCG hash's first values.
        assert_eq!(trace_pcg(0), 129_708_002);
        assert_eq!(trace_pcg(1), 2_831_084_092);
        let r = trace_random(7, 3, 5);
        assert!((0.0..1.0).contains(&r));
        assert_ne!(r, trace_random(7, 3, 6));
    }
}
