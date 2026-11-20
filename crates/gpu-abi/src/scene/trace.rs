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

use super::sun_field::{
    FieldTexel, SUN_FIELD_MASK_SLOT, SUN_FIELD_REACH, SUN_FIELD_SPLIT, SUN_FIELD_STEP_SLOTS,
    SUN_FIELD_WIDEST, pack_sun_field, sun_field_edge, sun_field_offset, sun_field_width,
};
use super::{FrameUniforms, LIGHT_MAP_SLOT, SceneTextures, sh_irradiance, tonemap};

mod probes;

pub use probes::{
    PROBE_CLEARED, PROBE_INFO_ROWS, PROBE_INFO_SLOT, PROBE_KEPT, PROBE_LIST_SLOT, PROBE_MAX_BATCH,
    PROBE_MAX_RAYS, PROBE_RAYS_SLOT, PROBE_READ_SLOT, PROBE_STATE_ROWS, PROBE_STATE_TEXELS,
    probe_ray, probe_seed, probe_texel, shade_probe_gather, shade_probe_pack, shade_probe_trace,
};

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
/// The texture slot of the mean so far, read through the nearest sampler:
/// the light, and in alpha the mean share of the sun's light the first
/// surface takes (its cosine toward the sun where the sun is seen), so the
/// denoising parts the sun's light on it from the light around it.
pub const TRACE_HISTORY_SLOT: usize = 6;
/// The texture slots of each pixel's first surface: its albedo and
/// distance along the ray, and its normal and `1` (all zero where none).
pub const TRACE_ALBEDO_SLOT: usize = 0;
pub const TRACE_NORMAL_SLOT: usize = 1;
/// The texture slot of the light a denoising pass filters: the light
/// arriving at each first surface, and its variance.
pub const TRACE_FILTER_SLOT: usize = 2;
/// The most wavelet passes the denoising takes.
pub const TRACE_MAX_PASSES: u32 = 8;
/// The texture slots of a device lightmap's points, a texel each: where
/// it lies, rounded to half floats and `1` where a triangle covers it;
/// what that rounding left; its unit normal.
pub const LIGHTMAP_POINT_SLOTS: [usize; 3] = [0, 1, 2];
/// The texture slot the lightmap a dilation pass fills is read from.
pub const LIGHTMAP_BAKED_SLOT: usize = 6;
/// The most rays a device lightmap's texel casts toward the sun or the
/// sky.
pub const LIGHTMAP_RAYS: u32 = 1024;
/// The texels a row of a mesh's vertex occlusion baked on the device
/// holds: vertex `i` at texel `(i % VERTEX_OCCLUSION_WIDTH, i /
/// VERTEX_OCCLUSION_WIDTH)`, the sky it sees in red.
pub const VERTEX_OCCLUSION_WIDTH: u32 = 1024;

/// The texture coordinates of vertex `i`'s texel in a vertex occlusion map
/// `width × height` texels large.
#[inline]
pub fn vertex_occlusion_uv(i: u32, width: u32, height: u32) -> [f32; 2] {
    let (x, y) = (i % width.max(1), i / width.max(1));
    [
        (x as f32 + 0.5) / width.max(1) as f32,
        (y as f32 + 0.5) / height.max(1) as f32,
    ]
}

/// The traced view's uniform block, uniform slot 1 of each of its programs'
/// draws. 304 bytes. A [`TraceFilter`](super::SceneProgram::TraceFilter)
/// pass reads `eye[3]` as a pixel's width a unit away (negative for an
/// orthographic view, its magnitude the width anywhere), `view[3]` as how
/// far off a pixel's plane another may lie in widths there, and `spare` as
/// its step in pixels, `1` for the pass parting the light from the mean,
/// how alike two normals must be (the power their cosine is raised to), and
/// how many standard errors apart two lights may read. A
/// [`TraceGuide`](super::SceneProgram::TraceGuide) draw writes the albedo
/// at `spare[0]` 0, the normal at 1; a
/// [`TraceShow`](super::SceneProgram::TraceShow) draw shows the filtered
/// light where `spare[2]` is 1.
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
    /// What a guide, filter or show pass reads (above).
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

/// What a path meets where it meets triangle `tri` at barycentric `u`,
/// `v` along `dir`: the triangle's albedo, its face's normal and its
/// shading normal, both toward where the ray came from.
fn surface(
    t: &TraceUniforms,
    tex: &dyn SceneTextures,
    tri: f32,
    (u, v): (f32, f32),
    dir: V3,
) -> (V3, V3, V3) {
    let rows = t.world[3];
    let base = t.world[0] + tri * TRACE_TRIANGLE_TEXELS as f32;
    let t0 = fetch(tex, base, rows);
    let t1 = fetch(tex, base + 1.0, rows);
    let t2 = fetch(tex, base + 2.0, rows);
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
    (albedo, face, n)
}

/// The pixel of a `w × h` target clip-space point `ndc` falls in.
#[inline]
fn pixel_of(ndc: [f32; 2], w: f32, h: f32) -> (f32, f32) {
    (
        ((ndc[0] * 0.5 + 0.5) * w).floor().clamp(0.0, w - 1.0),
        ((0.5 - ndc[1] * 0.5) * h).floor().clamp(0.0, h - 1.0),
    )
}

/// The clip-space point of pixel `(x, y)`'s centre on a `w × h` target.
#[inline]
fn centre(x: f32, y: f32, w: f32, h: f32) -> [f32; 2] {
    [(x + 0.5) / w * 2.0 - 1.0, 1.0 - (y + 0.5) / h * 2.0]
}

/// What the path of sample `t.eye[3]` through clip-space point `ndc`
/// brings: its light, of it the sun's on its first surface, and that
/// surface's share of the sun (its cosine toward the sun where the sun is
/// seen; `0` where none).
pub fn trace_path(t: &TraceUniforms, ndc: [f32; 2], tex: &dyn SceneTextures) -> (V3, V3, f32) {
    let [w, h] = [t.view[0], t.view[1]];
    let (px, py) = pixel_of(ndc, w, h);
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
    let (sun_t, sun_b) = trace_frame(toward);
    let mut through = [1.0f32; 3];
    let mut gathered = [0.0f32; 3];
    let mut direct = [0.0f32; 3];
    let mut share = 0.0f32;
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
        let (albedo, face, n) = surface(t, tex, tri, (u, v), dir);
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
                share = nl;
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
    (add(gathered, direct), direct, share)
}

/// A [`SceneProgram::Trace`](super::SceneProgram::Trace) fragment at
/// clip-space point `ndc`: the mean so far (slot
/// [`TRACE_HISTORY_SLOT`]) moved toward this fill's path by
/// `t.view[2]`, its light and its first surface's share of the sun.
pub fn shade_trace(t: &TraceUniforms, ndc: [f32; 2], tex: &dyn SceneTextures) -> [f32; 4] {
    let (light, _, share) = trace_path(t, ndc, tex);
    let uv = [ndc[0] * 0.5 + 0.5, 0.5 - ndc[1] * 0.5];
    let was = tex.sample(TRACE_HISTORY_SLOT, uv, [0.0; 2], [0.0; 2]);
    let k = t.view[2];
    [
        was[0] + (light[0] - was[0]) * k,
        was[1] + (light[1] - was[1]) * k,
        was[2] + (light[2] - was[2]) * k,
        was[3] + (share - was[3]) * k,
    ]
}

/// A [`SceneProgram::TraceGuide`](super::SceneProgram::TraceGuide)
/// fragment at clip-space point `ndc`: the first surface the ray through
/// its pixel's centre meets, its albedo and distance along the ray
/// (`t.spare[0]` 0) or its shading normal and `1` (1); zero where none.
pub fn shade_trace_guide(t: &TraceUniforms, ndc: [f32; 2], tex: &dyn SceneTextures) -> [f32; 4] {
    let [w, h] = [t.view[0], t.view[1]];
    let (px, py) = pixel_of(ndc, w, h);
    let (from, dir) = trace_ray(&t.inv_view_proj, centre(px, py, w, h));
    let Some((d, tri, u, v)) = cast(t, tex, from, dir, 0.0, f32::MAX, false) else {
        return [0.0; 4];
    };
    let (albedo, _, n) = surface(t, tex, tri, (u, v), dir);
    if t.spare[0] < 0.5 {
        [albedo[0], albedo[1], albedo[2], d]
    } else {
        [n[0], n[1], n[2], 1.0]
    }
}

/// The first surface of pixel `(x, y)` of a `w × h` target as the guides
/// hold it: its normal, where it lies, its albedo and a pixel's width
/// there; `None` where the pixel meets none.
fn guide_at(
    t: &TraceUniforms,
    tex: &dyn SceneTextures,
    (x, y): (f32, f32),
    (w, h): (f32, f32),
) -> Option<(V3, V3, V3, f32)> {
    let uv = [(x + 0.5) / w, (y + 0.5) / h];
    let n = tex.sample(TRACE_NORMAL_SLOT, uv, [0.0; 2], [0.0; 2]);
    if n[3] < 0.5 {
        return None;
    }
    let a = tex.sample(TRACE_ALBEDO_SLOT, uv, [0.0; 2], [0.0; 2]);
    let (from, dir) = trace_ray(&t.inv_view_proj, centre(x, y, w, h));
    let at = add(from, scale(dir, a[3]));
    let foot = if t.eye[3] >= 0.0 {
        let e = sub(at, xyz(t.eye));
        t.eye[3] * dot(e, e).sqrt()
    } else {
        -t.eye[3]
    };
    Some((unit(xyz(n)), at, xyz(a), foot))
}

/// The light arriving at pixel `(x, y)`'s first surface of `albedo` from
/// around it: the mean less the sun's light on it, its albedo divided out.
fn arriving(t: &TraceUniforms, tex: &dyn SceneTextures, (x, y): (f32, f32), albedo: V3) -> V3 {
    let uv = [(x + 0.5) / t.view[0], (y + 0.5) / t.view[1]];
    let m = tex.sample(TRACE_HISTORY_SLOT, uv, [0.0; 2], [0.0; 2]);
    core::array::from_fn(|k| {
        let sun = albedo[k] * t.light[k] * m[3];
        (m[k] - sun).max(0.0) / albedo[k].max(1e-3)
    })
}

/// A [`SceneProgram::TraceFilter`](super::SceneProgram::TraceFilter)
/// fragment at clip-space point `ndc`. The first pass (`t.spare[1]` 1)
/// parts the light arriving at the pixel's first surface from the mean
/// (slot [`TRACE_HISTORY_SLOT`]) with its variance, its luminance's
/// spread over the same surface's pixels about it; each later pass is a
/// step of an edge-stopping wavelet filter `t.spare[0]` pixels apart over
/// the last's (slot [`TRACE_FILTER_SLOT`]), kept from crossing a change of
/// normal, of plane or of light, as [`trace_luminance`]'s standard error
/// says. A pixel meeting no surface keeps what it holds.
pub fn shade_trace_filter(t: &TraceUniforms, ndc: [f32; 2], tex: &dyn SceneTextures) -> [f32; 4] {
    let (w, h) = (t.view[0], t.view[1]);
    let (x, y) = pixel_of(ndc, w, h);
    let uv = [(x + 0.5) / w, (y + 0.5) / h];
    let inside = |qx: f32, qy: f32| qx >= 0.0 && qy >= 0.0 && qx < w && qy < h;
    let plane = t.view[3];
    let same = |p: &(V3, V3, V3, f32), q: &(V3, V3, V3, f32)| {
        dot(p.0, q.0) > 0.9 && dot(p.0, sub(q.1, p.1)).abs() < plane * p.3 * 2.0
    };
    let Some(p) = guide_at(t, tex, (x, y), (w, h)) else {
        return if t.spare[1] > 0.5 {
            [0.0; 4]
        } else {
            tex.sample(TRACE_FILTER_SLOT, uv, [0.0; 2], [0.0; 2])
        };
    };
    if t.spare[1] > 0.5 {
        let l = arriving(t, tex, (x, y), p.2);
        let (mut m1, mut m2, mut k) = (0.0f32, 0.0f32, 0.0f32);
        for dy in -1..=1 {
            for dx in -1..=1 {
                let (qx, qy) = (x + dx as f32, y + dy as f32);
                if !inside(qx, qy) {
                    continue;
                }
                let Some(q) = guide_at(t, tex, (qx, qy), (w, h)) else {
                    continue;
                };
                if same(&p, &q) {
                    let y = trace_luminance(arriving(t, tex, (qx, qy), q.2));
                    (m1, m2, k) = (m1 + y, m2 + y * y, k + 1.0);
                }
            }
        }
        let m = m1 / k;
        return [l[0], l[1], l[2], (m2 / k - m * m).max(0.0)];
    }
    let at = |qx: f32, qy: f32| {
        tex.sample(
            TRACE_FILTER_SLOT,
            [(qx + 0.5) / w, (qy + 0.5) / h],
            [0.0; 2],
            [0.0; 2],
        )
    };
    let lp = at(x, y);
    // Its variance blurred about it, so one odd estimate stops nothing.
    let (mut vp, mut vw) = (0.0f32, 0.0f32);
    for dy in -1..=1 {
        for dx in -1..=1 {
            let (qx, qy) = (x + dx as f32, y + dy as f32);
            if inside(qx, qy) && guide_at(t, tex, (qx, qy), (w, h)).is_some() {
                let k = [0.25, 0.5, 0.25][(dx + 1) as usize] * [0.25, 0.5, 0.25][(dy + 1) as usize];
                (vp, vw) = (vp + k * at(qx, qy)[3], vw + k);
            }
        }
    }
    let sigma = t.spare[3] * (vp / vw).sqrt() + 1e-4;
    let lp_y = trace_luminance(xyz(lp));
    let step = t.spare[0];
    let reach = plane * p.3 * step + 1e-6;
    const H: [f32; 5] = [1.0 / 16.0, 1.0 / 4.0, 3.0 / 8.0, 1.0 / 4.0, 1.0 / 16.0];
    let (mut sum, mut var, mut weight) = ([0.0f32; 3], 0.0f32, 0.0f32);
    for (dy, hy) in H.iter().enumerate() {
        let qy = y + (dy as f32 - 2.0) * step;
        for (dx, hx) in H.iter().enumerate() {
            let qx = x + (dx as f32 - 2.0) * step;
            if !inside(qx, qy) {
                continue;
            }
            let Some(q) = guide_at(t, tex, (qx, qy), (w, h)) else {
                continue;
            };
            let c = dot(p.0, q.0);
            if c <= 0.0 {
                continue;
            }
            let lq = at(qx, qy);
            let off = t.spare[2] * (1.0 - c)
                + dot(p.0, sub(q.1, p.1)).abs() / reach
                + (lp_y - trace_luminance(xyz(lq))).abs() / sigma;
            let wq = hx * hy * (-off).exp();
            sum = add(sum, scale(xyz(lq), wq));
            var += wq * wq * lq[3];
            weight += wq;
        }
    }
    if weight > 0.0 {
        let s = scale(sum, 1.0 / weight);
        [s[0], s[1], s[2], var / (weight * weight)]
    } else {
        lp
    }
}

/// A [`SceneProgram::TraceShow`](super::SceneProgram::TraceShow) fragment
/// at clip-space point `ndc`: the mean (slot [`TRACE_HISTORY_SLOT`]), or
/// where `t.spare[2]` is 1 the filtered light arriving at its first
/// surface (slot [`TRACE_FILTER_SLOT`]) times its albedo and the sun's
/// light on it added, exposed, and tone mapped where the target holds no
/// more than white.
pub fn shade_trace_show(
    frame: &FrameUniforms,
    t: &TraceUniforms,
    ndc: [f32; 2],
    tex: &dyn SceneTextures,
) -> [f32; 4] {
    let uv = [ndc[0] * 0.5 + 0.5, 0.5 - ndc[1] * 0.5];
    let c = tex.sample(TRACE_HISTORY_SLOT, uv, [0.0; 2], [0.0; 2]);
    let mut light = [c[0], c[1], c[2]];
    if t.spare[2] > 0.5 {
        let (w, h) = (t.view[0], t.view[1]);
        let (x, y) = pixel_of(ndc, w, h);
        let at = [(x + 0.5) / w, (y + 0.5) / h];
        let n = tex.sample(TRACE_NORMAL_SLOT, at, [0.0; 2], [0.0; 2]);
        if n[3] > 0.5 {
            let a = tex.sample(TRACE_ALBEDO_SLOT, at, [0.0; 2], [0.0; 2]);
            let f = tex.sample(TRACE_FILTER_SLOT, at, [0.0; 2], [0.0; 2]);
            let m = tex.sample(TRACE_HISTORY_SLOT, at, [0.0; 2], [0.0; 2]);
            light = core::array::from_fn(|k| f[k] * a[k].max(1e-3) + a[k] * t.light[k] * m[3]);
        }
    }
    let m = light.map(|v| v * frame.camera[3]);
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

/// Sample `k` of a point's sequence turned by `seed`: two numbers in
/// `[0, 1)`, the R2 sequence shifted per point by a hash.
#[inline]
pub fn bake_sample(k: u32, seed: u32) -> (f32, f32) {
    const A1: f32 = 0.754_877_7;
    const A2: f32 = 0.569_840_3;
    let h = seed.wrapping_mul(0x9E37_79B9) ^ seed >> 15;
    let h2 = h.wrapping_mul(0x85EB_CA6B) ^ h >> 13;
    let (r1, r2) = (
        (h >> 8) as f32 / (1u32 << 24) as f32,
        (h2 >> 8) as f32 / (1u32 << 24) as f32,
    );
    let k = k as f32;
    ((0.5 + A1 * k + r1).fract(), (0.5 + A2 * k + r2).fract())
}

/// A [`SceneProgram::LightmapBake`](super::SceneProgram::LightmapBake)
/// fragment at clip-space point `ndc` of a `t.view[0] × t.view[1]`
/// lightmap: where a triangle covers its texel, the sky's occlusion in
/// red and the sun's visibility in green (`1` where not baked) and `1` in
/// alpha, as the CPU baker takes them (the sun's `t.spare[0]` rays over
/// its disc toward `t.sun`, the sky's `t.spare[1]` cosine-weighted rays
/// looking `t.spare[2]`, each a texel's own turn of the sequence); zero
/// elsewhere.
pub fn shade_lightmap_bake(t: &TraceUniforms, ndc: [f32; 2], tex: &dyn SceneTextures) -> [f32; 4] {
    let (w, h) = (t.view[0], t.view[1]);
    let (x, y) = pixel_of(ndc, w, h);
    let uv = [(x + 0.5) / w, (y + 0.5) / h];
    let read = |slot: usize| tex.sample(slot, uv, [0.0; 2], [0.0; 2]);
    let [hi, lo, n] = LIGHTMAP_POINT_SLOTS.map(read);
    if hi[3] < 0.5 {
        return [0.0; 4];
    }
    let p = add(xyz(hi), xyz(lo));
    let n = unit(xyz(n));
    let lift = t.world[2];
    let from = add(p, scale(n, lift));
    let seed = (y * w + x) as u32;
    let sun_rays = (t.spare[0] as u32).min(LIGHTMAP_RAYS);
    let sun = if sun_rays == 0 {
        1.0
    } else {
        let toward = xyz(t.sun);
        let (tn, bn) = trace_frame(toward);
        let mut open = 0;
        for k in 0..sun_rays {
            let (u, v) = bake_sample(k, seed);
            let z = 1.0 - u * (1.0 - t.sun[3]);
            let r = (1.0 - z * z).max(0.0).sqrt();
            let (s, c) = (v * core::f32::consts::TAU).sin_cos();
            let dir = add(add(scale(tn, r * c), scale(bn, r * s)), scale(toward, z));
            if dot(dir, n) > 0.0 && cast(t, tex, from, dir, -0.5 * lift, f32::MAX, true).is_none() {
                open += 1;
            }
        }
        open as f32 / sun_rays as f32
    };
    let sky_rays = (t.spare[1] as u32).min(LIGHTMAP_RAYS);
    let sky = if sky_rays == 0 {
        1.0
    } else {
        let (tn, bn) = trace_frame(n);
        let reach = t.spare[2];
        let mut open = 0;
        for k in 0..sky_rays {
            let (u, v) = bake_sample(k, seed ^ 0x5bd1_e995);
            let (r, phi) = (u.sqrt(), v * core::f32::consts::TAU);
            let (s, c) = phi.sin_cos();
            let up = (1.0 - u).max(0.0).sqrt();
            let dir = add(add(scale(tn, r * c), scale(bn, r * s)), scale(n, up));
            if cast(t, tex, from, dir, -0.5 * lift, reach, true).is_none() {
                open += 1;
            }
        }
        open as f32 / sky_rays as f32
    };
    [sky, sun, 0.0, 1.0]
}

/// A [`SceneProgram::LightmapDilate`](super::SceneProgram::LightmapDilate)
/// fragment at clip-space point `ndc`: a texel of the lightmap read in
/// slot [`LIGHTMAP_BAKED_SLOT`] as it is where covered (alpha `1`), else
/// the mean of its covered neighbours', covered now; on the last pass
/// (`t.spare[3]` 1) one still uncovered all lit.
pub fn shade_lightmap_dilate(
    t: &TraceUniforms,
    ndc: [f32; 2],
    tex: &dyn SceneTextures,
) -> [f32; 4] {
    let (w, h) = (t.view[0], t.view[1]);
    let (x, y) = pixel_of(ndc, w, h);
    let at = |qx: f32, qy: f32| {
        tex.sample(
            LIGHTMAP_BAKED_SLOT,
            [(qx + 0.5) / w, (qy + 0.5) / h],
            [0.0; 2],
            [0.0; 2],
        )
    };
    let c = at(x, y);
    if c[3] > 0.5 {
        return c;
    }
    let (mut sum, mut n) = ([0.0f32; 3], 0.0f32);
    for dy in -1..=1 {
        for dx in -1..=1 {
            let (qx, qy) = (x + dx as f32, y + dy as f32);
            if (dx == 0 && dy == 0) || qx < 0.0 || qy < 0.0 || qx >= w || qy >= h {
                continue;
            }
            let q = at(qx, qy);
            if q[3] > 0.5 {
                sum = add(sum, xyz(q));
                n += 1.0;
            }
        }
    }
    if n > 0.0 {
        [sum[0] / n, sum[1] / n, sum[2] / n, 1.0]
    } else if t.spare[3] > 0.5 {
        [1.0, 1.0, 0.0, 1.0]
    } else {
        [0.0; 4]
    }
}

/// The light still lamp `t` names leaves at the point of a device
/// lightmap's texel `(x, y)` facing `n`, as the CPU baker finds it: by
/// `t.spare[0]` rays to its points that reach (over a disc
/// `t.spare[1]` across facing the point for a point or spot lamp, over
/// the face for a rectangle), each texel's own turn of the sequence.
fn lamp_light(t: &TraceUniforms, tex: &dyn SceneTextures, p: V3, n: V3, seed: u32) -> V3 {
    let centre = xyz(t.sun);
    let range = t.sun[3];
    let to = sub(centre, p);
    let d2 = dot(to, to).max(1e-4);
    if range.is_nan() || range <= 0.0 || d2 >= range * range {
        return [0.0; 3];
    }
    let q = d2 / (range * range);
    let window = (1.0 - q * q).clamp(0.0, 1.0);
    let window = window * window;
    let rays = (t.spare[0] as u32).clamp(1, LIGHTMAP_RAYS);
    let lift = t.world[2];
    let from = add(p, scale(n, lift));
    let open = |target: V3| {
        let d = sub(target, from);
        let len = dot(d, d).sqrt();
        len > 1e-6
            && cast(
                t,
                tex,
                from,
                scale(d, 1.0 / len),
                -0.5 * lift,
                len * 0.999,
                true,
            )
            .is_none()
    };
    let kind = t.light[3];
    let lit = if kind > 1.5 {
        let (ea, eb) = (
            xyz(t.eye),
            [t.inv_view_proj[0], t.inv_view_proj[1], t.inv_view_proj[2]],
        );
        let face = unit(cross(ea, eb));
        if dot(sub(p, centre), face) <= 0.0 {
            return [0.0; 3];
        }
        let spread = 4.0 * dot(ea, ea).sqrt() * dot(eb, eb).sqrt() / core::f32::consts::PI;
        let mut sum = 0.0;
        for k in 0..rays {
            let (u, v) = bake_sample(k, seed);
            let at = add(
                centre,
                add(scale(ea, 2.0 * u - 1.0), scale(eb, 2.0 * v - 1.0)),
            );
            let d = sub(at, p);
            let d2 = dot(d, d).max(1e-6);
            let l = scale(d, 1.0 / d2.sqrt());
            let (cs, cl) = (dot(n, l), -dot(l, face));
            if cs > 0.0 && cl > 0.0 && open(at) {
                sum += cs * cl / (d2 + spread / rays as f32);
            }
        }
        sum / rays as f32 * window
    } else {
        let ll = scale(to, 1.0 / d2.sqrt());
        let nl = dot(n, ll);
        if nl <= 0.0 {
            return [0.0; 3];
        }
        let cone = if kind > 0.5 {
            let dir = unit(xyz(t.eye));
            let (lo, hi) = (t.eye[3], t.inv_view_proj[0]);
            let c = ((-dot(ll, dir) - lo) / (hi - lo).max(1e-4)).clamp(0.0, 1.0);
            c * c
        } else {
            1.0
        };
        if cone <= 0.0 {
            return [0.0; 3];
        }
        let radius = t.spare[1].max(0.0);
        let rays = if radius > 0.0 { rays } else { 1 };
        let (tn, bn) = trace_frame(ll);
        let mut reached = 0;
        for k in 0..rays {
            let (u, v) = bake_sample(k, seed);
            let (s, c) = (v * core::f32::consts::TAU).sin_cos();
            let r = radius * u.sqrt();
            if open(add(centre, add(scale(tn, r * c), scale(bn, r * s)))) {
                reached += 1;
            }
        }
        nl * window / d2.max(0.01) * cone * reached as f32 / rays as f32
    };
    scale(xyz(t.light), lit)
}

/// A [`SceneProgram::LightmapLamp`](super::SceneProgram::LightmapLamp)
/// fragment at clip-space point `ndc` of a `t.view[0] × t.view[1]`
/// lightmap: where a triangle covers its texel, the light the lamp the
/// block names leaves there ([`lamp_light`]: `t.sun` its place and range,
/// `t.light` its color by its intensity and its kind, 0 a point, 1 a spot,
/// 2 a rectangle; a spot's `t.eye` the way it points and its outer cone's
/// cosine and `t.inv_view_proj[0]` its inner's, a rectangle's `t.eye` and
/// `t.inv_view_proj[0..3]` its half sides) added to what the lamps before
/// it left in slot [`LIGHTMAP_BAKED_SLOT`] (none where `t.spare[3]` is 1),
/// `1` in alpha; zero elsewhere. `t.spare[2]` is the lamp's place among
/// them, turning its sequence as the CPU baker does.
pub fn shade_lightmap_lamp(t: &TraceUniforms, ndc: [f32; 2], tex: &dyn SceneTextures) -> [f32; 4] {
    let (w, h) = (t.view[0], t.view[1]);
    let (x, y) = pixel_of(ndc, w, h);
    let uv = [(x + 0.5) / w, (y + 0.5) / h];
    let read = |slot: usize| tex.sample(slot, uv, [0.0; 2], [0.0; 2]);
    let [hi, lo, n] = LIGHTMAP_POINT_SLOTS.map(read);
    if hi[3] < 0.5 {
        return [0.0; 4];
    }
    let before = if t.spare[3] > 0.5 {
        [0.0; 3]
    } else {
        xyz(read(LIGHTMAP_BAKED_SLOT))
    };
    let p = add(xyz(hi), xyz(lo));
    let n = unit(xyz(n));
    let seed =
        ((y * w + x) as u32 ^ 0x2c1b_3c6d).wrapping_add((t.spare[2] as u32).wrapping_mul(0x9e37));
    let l = add(before, lamp_light(t, tex, p, n, seed));
    [l[0], l[1], l[2], 1.0]
}

/// A [`SceneProgram::LightmapPack`](super::SceneProgram::LightmapPack)
/// fragment at clip-space point `ndc`: the lamps' light in slot
/// [`LIGHTMAP_BAKED_SLOT`] as [`pack_lamp`](super::pack_lamp) stores it,
/// each byte over 255.
pub fn shade_lightmap_pack(t: &TraceUniforms, ndc: [f32; 2], tex: &dyn SceneTextures) -> [f32; 4] {
    let (w, h) = (t.view[0], t.view[1]);
    let (x, y) = pixel_of(ndc, w, h);
    let c = tex.sample(
        LIGHTMAP_BAKED_SLOT,
        [(x + 0.5) / w, (y + 0.5) / h],
        [0.0; 2],
        [0.0; 2],
    );
    super::pack_lamp(xyz(c)).map(|b| f32::from(b) / 255.0)
}

/// A [`SceneProgram::LightmapMask`](super::SceneProgram::LightmapMask)
/// fragment at clip-space point `ndc` of a `t.view[0] × t.view[1]`
/// lightmap: where a triangle covers its texel, bit `k` set where point
/// `k` of its [`SUN_FIELD_SPLIT`]² ([`sun_field_offset`], on its tangent
/// plane by its steps in [`SUN_FIELD_STEP_SLOTS`]) sees the sun's centre
/// toward `t.sun`, the low byte in red and the high in green, and `1` in
/// alpha; zero elsewhere.
pub fn shade_lightmap_mask(t: &TraceUniforms, ndc: [f32; 2], tex: &dyn SceneTextures) -> [f32; 4] {
    let (w, h) = (t.view[0], t.view[1]);
    let (x, y) = pixel_of(ndc, w, h);
    let Some(c) = field_texel(tex, x, y, w, h) else {
        return [0.0; 4];
    };
    let toward = xyz(t.sun);
    let lift = t.world[2];
    let mut mask = 0u32;
    if dot(toward, c.n) > 0.0 {
        for k in 0..SUN_FIELD_SPLIT * SUN_FIELD_SPLIT {
            let from = add(c.at(sun_field_offset(k)), scale(c.n, lift));
            if cast(t, tex, from, toward, -0.5 * lift, f32::MAX, true).is_none() {
                mask |= 1 << k;
            }
        }
    }
    [
        (mask & 255) as f32 / 255.0,
        (mask >> 8) as f32 / 255.0,
        0.0,
        1.0,
    ]
}

/// A [`SceneProgram::LightmapField`](super::SceneProgram::LightmapField)
/// fragment at clip-space point `ndc`: the lightmap read in slot
/// [`LIGHTMAP_BAKED_SLOT`] (baked and filled) with its blue and alpha the
/// sun field ([`pack_sun_field`]) the hard masks in slot
/// [`SUN_FIELD_MASK_SLOT`] make about the texel ([`sun_field_edge`]); the
/// penumbra's width from what casts the nearest shadow within reach (a ray
/// from it toward the sun's centre), and where none is within reach none,
/// or the widest where the visibility over the disc is partial (a penumbra
/// wider than the reach, which it then holds).
pub fn shade_lightmap_field(t: &TraceUniforms, ndc: [f32; 2], tex: &dyn SceneTextures) -> [f32; 4] {
    let (w, h) = (t.view[0], t.view[1]);
    let (x, y) = pixel_of(ndc, w, h);
    let c = tex.sample(
        LIGHTMAP_BAKED_SLOT,
        [(x + 0.5) / w, (y + 0.5) / h],
        [0.0; 2],
        [0.0; 2],
    );
    let texel = |dx: i32, dy: i32| {
        let (qx, qy) = (x + dx as f32, y + dy as f32);
        let q = field_texel(tex, qx, qy, w, h)?;
        let m = tex.sample(
            SUN_FIELD_MASK_SLOT,
            [(qx + 0.5) / w, (qy + 0.5) / h],
            [0.0; 2],
            [0.0; 2],
        );
        let byte = |v: f32| (v * 255.0 + 0.5) as u32;
        Some((q, byte(m[0]) | byte(m[1]) << 8))
    };
    let Some(edge) = sun_field_edge(texel) else {
        let [f, w] = pack_sun_field(
            if c[1] >= 0.5 {
                SUN_FIELD_REACH
            } else {
                -SUN_FIELD_REACH
            },
            0.0,
        );
        return [c[0], c[1], f, w];
    };
    let lift = t.world[2];
    let width = match edge.shadowed {
        Some((p, n)) => {
            let from = add(p, scale(n, lift));
            match cast(t, tex, from, xyz(t.sun), -0.5 * lift, f32::MAX, false) {
                Some((d, ..)) => sun_field_width(d, edge.size, t.sun[3]),
                None => 0.0,
            }
        }
        None if c[1] > 0.02 && c[1] < 0.98 => SUN_FIELD_WIDEST,
        None => 0.0,
    };
    let [f, w] = pack_sun_field(edge.distance, width);
    [c[0], c[1], f, w]
}

/// Texel `(x, y)` of a `w × h` device lightmap as its sun field reads it,
/// where a triangle covers it.
fn field_texel(tex: &dyn SceneTextures, x: f32, y: f32, w: f32, h: f32) -> Option<FieldTexel> {
    if x < 0.0 || y < 0.0 || x >= w || y >= h {
        return None;
    }
    let uv = [(x + 0.5) / w, (y + 0.5) / h];
    let read = |slot: usize| tex.sample(slot, uv, [0.0; 2], [0.0; 2]);
    let [hi, lo, n] = LIGHTMAP_POINT_SLOTS.map(read);
    if hi[3] < 0.5 {
        return None;
    }
    let [across, down] = SUN_FIELD_STEP_SLOTS.map(|s| xyz(read(s)));
    Some(FieldTexel {
        p: add(xyz(hi), xyz(lo)),
        n: unit(xyz(n)),
        across,
        down,
    })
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
