//! The scene's post passes as the CPU raster runs them: the temporal
//! resolve, the bloom's downsamples and upsamples, then FXAA and the bloom
//! over the picture.
//! Each covers its target with one triangle and computes these
//! expressions per fragment, as every backend's program does, in the same
//! order.

use super::screen::{unproject, view_depth};
use super::shade::{
    cascade_point, cluster_entry, cluster_span, cube_face, in_cascade, light_texel,
    shadow_view_texel,
};
use super::{
    DofUniforms, FOG_VOLUMES, FrameUniforms, MotionBlurUniforms, OutlineUniforms, PostUniforms,
    SHADOW_CASCADES, SceneTextures, ShadowTile, ShaftUniforms, TaaUniforms, ToneCurve, cluster_of,
    dot, length, motion_texel, read_motion, scale, sub, tone_curve, tonemap, unpack_depth,
};

/// The target coordinate of clip-space `ndc`, `y` down.
#[inline]
fn uv_of(ndc: [f32; 2]) -> [f32; 2] {
    [ndc[0] * 0.5 + 0.5, 0.5 - ndc[1] * 0.5]
}

/// Texture `slot` at `uv`, clamped into the `[0, bound]` that holds a
/// picture.
#[inline]
fn tap(tex: &dyn SceneTextures, slot: usize, uv: [f32; 2], bound: [f32; 2]) -> [f32; 4] {
    let at = [uv[0].clamp(0.0, bound[0]), uv[1].clamp(0.0, bound[1])];
    tex.sample(slot, at, [0.0; 2], [0.0; 2])
}

#[inline]
fn mad(acc: [f32; 4], c: [f32; 4], w: f32) -> [f32; 4] {
    core::array::from_fn(|i| acc[i] + c[i] * w)
}

/// The most light, by luminance, the bloom takes from one texel: a picture
/// past white blooms the brighter the light, up to this, so one blazing
/// texel never floods the frame.
pub const BLOOM_PEAK: f32 = 4.0;

/// A bloom downsample at clip-space `ndc`: thirteen bilinear taps of the
/// level above (texture slot 7) in five overlapping blocks of four, the
/// inner one counting half, the corner ones an eighth each. The first,
/// from the picture, weighs each block also by `1 / (1 + luminance)`, so
/// a lone blazing texel does not flicker as it moves across texels, and
/// keeps only what is brighter (by luminance) than the threshold, with a
/// soft knee below it, and at most [`BLOOM_PEAK`] of it.
pub fn shade_bloom_down(post: &PostUniforms, ndc: [f32; 2], tex: &dyn SceneTextures) -> [f32; 4] {
    let uv = uv_of(ndc);
    let b = [post.texel[2], post.texel[3]];
    let s = |x: f32, y: f32| {
        let at = [uv[0] + x * post.texel[0], uv[1] + y * post.texel[1]];
        tap(tex, 7, at, b)
    };
    let first = post.params[3] > 0.5;
    // The thirteen taps, once each: the centre, the inner four, the outer
    // eight.
    let o = s(0.0, 0.0);
    let [i0, i1, i2, i3] =
        [(-1.0, -1.0), (1.0, -1.0), (-1.0, 1.0), (1.0, 1.0)].map(|(x, y)| s(x, y));
    let [tl, tc, tr, ml, mr, bl, bc, br] = [
        (-2.0, -2.0),
        (0.0, -2.0),
        (2.0, -2.0),
        (-2.0, 0.0),
        (2.0, 0.0),
        (-2.0, 2.0),
        (0.0, 2.0),
        (2.0, 2.0),
    ]
    .map(|(x, y)| s(x, y));
    let quad = |q: [[f32; 4]; 4]| q.iter().fold([0.0; 4], |acc, &t| mad(acc, t, 0.25));
    let blocks = [
        (quad([i0, i1, i2, i3]), 0.5),
        (quad([tl, tc, ml, o]), 0.125),
        (quad([tc, tr, o, mr]), 0.125),
        (quad([ml, o, bl, bc]), 0.125),
        (quad([o, mr, bc, br]), 0.125),
    ];
    let (mut c, mut sum) = ([0.0; 4], 0.0);
    for (q, w) in blocks {
        let w = if first {
            w / (1.0 + q[0] * 0.2126 + q[1] * 0.7152 + q[2] * 0.0722)
        } else {
            w
        };
        c = mad(c, q, w);
        sum += w;
    }
    let c = c.map(|v| v / sum);
    let mut keep = 1.0;
    if first {
        let bright = c[0] * 0.2126 + c[1] * 0.7152 + c[2] * 0.0722;
        let (threshold, knee) = (post.params[0], post.params[1]);
        let soft = (bright - threshold + knee).clamp(0.0, 2.0 * knee);
        let soft = soft * soft / (4.0 * knee + 0.00001);
        keep = soft.max(bright - threshold).min(BLOOM_PEAK) / bright.max(0.00001);
    }
    [c[0] * keep, c[1] * keep, c[2] * keep, 1.0]
}

/// A bloom upsample at clip-space `ndc`: a tent of nine bilinear taps of
/// the level below (texture slot 7) mixed into this level's downsample
/// (slot 5) by the scatter (`params[0]`): how much of the wider glow each
/// level keeps.
pub fn shade_bloom_up(post: &PostUniforms, ndc: [f32; 2], tex: &dyn SceneTextures) -> [f32; 4] {
    let uv = uv_of(ndc);
    let b = [post.texel[2], post.texel[3]];
    let s = |x: f32, y: f32| {
        let at = [uv[0] + x * post.texel[0], uv[1] + y * post.texel[1]];
        tap(tex, 7, at, b)
    };
    let mut c = mad([0.0; 4], s(0.0, 0.0), 0.25);
    for (x, y) in [(0.0, -1.0), (-1.0, 0.0), (1.0, 0.0), (0.0, 1.0)] {
        c = mad(c, s(x, y), 0.125);
    }
    for (x, y) in [(-1.0, -1.0), (1.0, -1.0), (-1.0, 1.0), (1.0, 1.0)] {
        c = mad(c, s(x, y), 0.0625);
    }
    let d = tap(tex, 5, uv, [post.bound[0], post.bound[1]]);
    let k = post.params[0];
    [
        d[0] + (c[0] - d[0]) * k,
        d[1] + (c[1] - d[1]) * k,
        d[2] + (c[2] - d[2]) * k,
        1.0,
    ]
}

/// The perceived brightness FXAA compares: of the color's square root,
/// about its sRGB encoding, tone mapped first from a picture past white.
#[inline]
fn luma(c: [f32; 4], hdr: f32) -> f32 {
    let v = if hdr > 0.5 {
        tonemap([c[0], c[1], c[2]])
    } else {
        [c[0], c[1], c[2]]
    };
    v[0].max(0.0).sqrt() * 0.299 + v[1].max(0.0).sqrt() * 0.587 + v[2].max(0.0).sqrt() * 0.114
}

/// The scene's last pass at clip-space `ndc`: its picture (texture slot 7),
/// anti-aliased by FXAA when asked, the bloom (slot 5) added at its
/// strength; premultiplied, its alpha at least the light it adds.
pub fn shade_post(post: &PostUniforms, ndc: [f32; 2], tex: &dyn SceneTextures) -> [f32; 4] {
    let screen = uv_of(ndc);
    let t = [post.texel[0], post.texel[1]];
    let b = [post.texel[2], post.texel[3]];
    let centre = [b[0] * 0.5, b[1] * 0.5];
    // Where on the picture the pixel looks, zoomed and moved.
    let uv: [f32; 2] = core::array::from_fn(|i| {
        centre[i] + (screen[i] - centre[i]) / post.lens[0] + post.lens[1 + i] * b[i]
    });
    let s = |x: f32, y: f32| tap(tex, 7, [uv[0] + x * t[0], uv[1] + y * t[1]], b);
    let m = s(0.0, 0.0);
    let mut c = m;
    if post.params[3] > 0.5 {
        let hdr = post.bound[2];
        let lm = luma(m, hdr);
        let lnw = luma(s(-1.0, -1.0), hdr);
        let lne = luma(s(1.0, -1.0), hdr);
        let lsw = luma(s(-1.0, 1.0), hdr);
        let lse = luma(s(1.0, 1.0), hdr);
        let lo = lm.min(lnw.min(lne).min(lsw.min(lse)));
        let hi = lm.max(lnw.max(lne).max(lsw.max(lse)));
        if hi - lo >= (hi * 0.125).max(0.0312) {
            let dx = -((lnw + lne) - (lsw + lse));
            let dy = (lnw + lsw) - (lne + lse);
            let reduce = ((lnw + lne + lsw + lse) * 0.03125).max(0.0078125);
            let rcp = 1.0 / (dx.abs().min(dy.abs()) + reduce);
            let dir = [
                (dx * rcp).clamp(-8.0, 8.0) * t[0],
                (dy * rcp).clamp(-8.0, 8.0) * t[1],
            ];
            let along = |k: f32| tap(tex, 7, [uv[0] + dir[0] * k, uv[1] + dir[1] * k], b);
            let a = along(-0.16666667);
            let a = mad(mad([0.0; 4], a, 0.5), along(0.16666667), 0.5);
            let o = mad(mad([0.0; 4], along(-0.5), 0.25), along(0.5), 0.25);
            let wide = mad(o, a, 0.5);
            let lw = luma(wide, hdr);
            c = if lw < lo || lw > hi { a } else { wide };
        }
    }
    if post.screen[2] > 0.0 {
        // Red and blue spread apart towards the edge.
        let k = [
            (uv[0] - centre[0]) * post.screen[2],
            (uv[1] - centre[1]) * post.screen[2],
        ];
        c[0] = tap(tex, 7, [uv[0] + k[0], uv[1] + k[1]], b)[0];
        c[2] = tap(tex, 7, [uv[0] - k[0], uv[1] - k[1]], b)[2];
    }
    let mut rgb = [c[0], c[1], c[2]];
    if post.params[2] > 0.0 {
        let bloom = tap(tex, 5, uv, [post.bound[0], post.bound[1]]);
        for i in 0..3 {
            rgb[i] += bloom[i] * post.params[2] * post.glow[i];
        }
    }
    for i in 0..3 {
        rgb[i] *= post.balance[i];
    }
    if post.bound[2] > 0.5 {
        let mut gain = post.grade[0];
        if post.bound[3] > 0.5 {
            gain /= tex.sample(6, [0.5; 2], [0.0; 2], [0.0; 2])[0].exp2();
        }
        rgb = rgb.map(|v| v * gain);
        rgb = tone_curve(rgb, ToneCurve::of_code(post.grade[3]));
    }
    let mut rgb = rgb.map(|v| v.clamp(0.0, 1.0));
    if post.grade[1] != 1.0 {
        rgb = rgb.map(|v| 0.18 * (v / 0.18).powf(post.grade[1]));
    }
    if post.grade[2] != 1.0 {
        let l = rgb[0] * 0.2126 + rgb[1] * 0.7152 + rgb[2] * 0.0722;
        rgb = rgb.map(|v| l + (v - l) * post.grade[2]);
    }
    if post.glow[3] > 0.0 {
        let to = look(tex, rgb.map(srgb_encode), post.lens[3]).map(srgb_decode);
        rgb = core::array::from_fn(|i| rgb[i] + (to[i] - rgb[i]) * post.glow[3]);
    }
    if post.screen[0] > 0.0 {
        let d = (((screen[0] - centre[0]) / centre[0]).powi(2)
            + ((screen[1] - centre[1]) / centre[1]).powi(2))
        .sqrt()
            * core::f32::consts::FRAC_1_SQRT_2;
        rgb = rgb.map(|v| v * (1.0 - post.screen[0] * smoothstep(1.0 - post.screen[1], 1.0, d)));
    }
    // Grain as film's: added to the display color, strongest in the
    // midtones and fading towards black and white, so it does not swamp the
    // shadows.
    if post.balance[3] > 0.0 {
        let n = grain([
            (screen[0] / t[0]).floor() + post.screen[3],
            (screen[1] / t[1]).floor(),
        ]);
        let e = rgb.map(srgb_encode);
        let l = (e[0] * 0.2126 + e[1] * 0.7152 + e[2] * 0.0722).clamp(0.0, 1.0);
        let k = (n - 0.5) * post.balance[3] * 4.0 * l * (1.0 - l);
        rgb = e.map(|v| srgb_decode((v + k).clamp(0.0, 1.0)));
    }
    if post.fade[3] > 0.0 {
        rgb = core::array::from_fn(|i| rgb[i] + (post.fade[i] - rgb[i]) * post.fade[3]);
    }
    let rgb = rgb.map(|v| v.clamp(0.0, 1.0));
    let a = c[3].max(rgb[0].max(rgb[1]).max(rgb[2])).min(1.0);
    // Black bars across the top and the bottom.
    let bar = post.bars[0];
    if bar > 0.0 && (screen[1] < b[1] * bar || screen[1] > b[1] * (1.0 - bar)) {
        return [0.0, 0.0, 0.0, 1.0];
    }
    [rgb[0], rgb[1], rgb[2], a]
}

/// Linear light in `[0, 1]` as sRGB encodes it.
#[inline]
fn srgb_encode(v: f32) -> f32 {
    if v <= 0.0031308 {
        v * 12.92
    } else {
        1.055 * v.powf(1.0 / 2.4) - 0.055
    }
}

/// An sRGB encoded value as linear light.
#[inline]
fn srgb_decode(v: f32) -> f32 {
    if v <= 0.04045 {
        v / 12.92
    } else {
        ((v + 0.055) / 1.055).powf(2.4)
    }
}

/// What a color lookup table of `n` points an axis (texture slot 4, its
/// blue slices side by side) maps display color `e` to: two bilinear taps
/// in the slices either side of its blue, mixed between.
fn look(tex: &dyn SceneTextures, e: [f32; 3], n: f32) -> [f32; 3] {
    let x = e.map(|v| v.clamp(0.0, 1.0) * (n - 1.0));
    let b0 = x[2].floor().min(n - 2.0);
    let f = x[2] - b0;
    let u = (x[0] + 0.5 + b0 * n) / (n * n);
    let v = (x[1] + 0.5) / n;
    let c0 = tex.sample(4, [u, v], [0.0; 2], [0.0; 2]);
    let c1 = tex.sample(4, [u + 1.0 / n, v], [0.0; 2], [0.0; 2]);
    core::array::from_fn(|i| c0[i] + (c1[i] - c0[i]) * f)
}

/// How many taps a side the meter takes of the picture.
pub const METER_TAPS: usize = 8;

/// The meter at clip-space `ndc`: the centre-weighted mean log2 luminance of
/// a grid of taps of the picture (texture slot 7), within `params[2]..=
/// params[3]`, eased from the last fill's (slot 5) by `params[0]`.
pub fn shade_meter(post: &PostUniforms, _ndc: [f32; 2], tex: &dyn SceneTextures) -> [f32; 4] {
    let b = [post.texel[2], post.texel[3]];
    let (mut sum, mut weight) = (0.0, 0.0);
    for j in 0..METER_TAPS {
        for i in 0..METER_TAPS {
            let f = [
                (i as f32 + 0.5) / METER_TAPS as f32,
                (j as f32 + 0.5) / METER_TAPS as f32,
            ];
            let c = tap(tex, 7, [f[0] * b[0], f[1] * b[1]], b);
            let l = (c[0] * 0.2126 + c[1] * 0.7152 + c[2] * 0.0722).max(0.0001);
            let d = [f[0] - 0.5, f[1] - 0.5];
            let w = 1.0 - (2.0 * (d[0] * d[0] + d[1] * d[1])).min(0.75);
            sum += l.log2() * w;
            weight += w;
        }
    }
    let ev = (sum / weight).clamp(post.params[2], post.params[3]);
    let before = tex.sample(5, [0.5; 2], [0.0; 2], [0.0; 2])[0];
    [before + (ev - before) * post.params[0], 0.0, 0.0, 1.0]
}

#[inline]
fn smoothstep(e0: f32, e1: f32, x: f32) -> f32 {
    let t = ((x - e0) / (e1 - e0)).clamp(0.0, 1.0);
    t * t * (3.0 - 2.0 * t)
}

/// A value in `[0, 1)` scattered over the pixels at `p`.
#[inline]
fn grain(p: [f32; 2]) -> f32 {
    let fract = |v: f32| v - v.floor();
    let mut q = [
        fract(p[0] * 0.1031),
        fract(p[1] * 0.1031),
        fract(p[0] * 0.1031),
    ];
    let d = q[0] * (q[1] + 33.33) + q[1] * (q[2] + 33.33) + q[2] * (q[0] + 33.33);
    q = q.map(|v| v + d);
    fract((q[0] + q[1]) * q[2])
}

/// The temporal resolve at clip-space `ndc`: this frame's jittered picture
/// (texture slot 7) blended into the history (slot 5) where the surface
/// in front about the pixel was a frame ago. That surface is the nearest
/// depth (slot 6) of its 3×3 neighbourhood, so an edge moves with what is
/// in front of it; where the motion target (slot 4, [`read_motion`]) holds
/// how far it moved there, the history is read that far back, else where
/// the depth, unprojected, was in the view of the frame before. The history
/// is first held inside the picture's 3×3 neighbourhood so what appeared
/// does not linger. Past white each is weighed by `1 / (1 + luminance)`,
/// so a lone bright texel does not flicker.
///
/// [`read_motion`]: super::read_motion
pub fn shade_taa(taa: &TaaUniforms, ndc: [f32; 2], tex: &dyn SceneTextures) -> [f32; 4] {
    let uv = uv_of(ndc);
    let t = [taa.texel[0], taa.texel[1]];
    let b = [taa.texel[2], taa.texel[3]];
    let c = tap(tex, 7, uv, b);
    // An accumulation: its share of the mean, the history unmoved.
    if taa.params[3] > 0.5 {
        let keep = taa.params[0];
        if keep >= 1.0 {
            return c;
        }
        let h = tap(tex, 5, uv, b);
        return core::array::from_fn(|i| c[i] * keep + h[i] * (1.0 - keep));
    }
    let (mut lo, mut hi) = (c, c);
    // The nearest depth about it, so an edge moves with what is in front.
    let mut z = view_depth(tex, uv);
    let mut near = [0.0; 2];
    for (x, y) in [
        (-1.0, -1.0),
        (0.0, -1.0),
        (1.0, -1.0),
        (-1.0, 0.0),
        (1.0, 0.0),
        (-1.0, 1.0),
        (0.0, 1.0),
        (1.0, 1.0),
    ] {
        let at = [uv[0] + x * t[0], uv[1] + y * t[1]];
        let n = tap(tex, 7, at, b);
        for i in 0..4 {
            lo[i] = lo[i].min(n[i]);
            hi[i] = hi[i].max(n[i]);
        }
        let d = view_depth(tex, at);
        if d > z {
            z = d;
            near = [x, y];
        }
    }
    let mut keep = taa.params[0];
    let mut was = uv;
    let at = [uv[0] + near[0] * t[0], uv[1] + near[1] * t[1]];
    let moved = read_motion(tex.sample(4, at, [0.0; 2], [0.0; 2]), taa.params[2] > 0.5);
    if let Some(d) = moved {
        was = [uv[0] - d[0], uv[1] - d[1]];
    } else {
        // Where nothing was drawn the sky is far: a point along the view ray.
        let z = z.max(0.000001);
        let p = unproject(&taa.inv_view_proj, ndc, z);
        let m = &taa.prev_view_proj;
        let q: [f32; 4] =
            core::array::from_fn(|i| m[i] * p[0] + m[4 + i] * p[1] + m[8 + i] * p[2] + m[12 + i]);
        if q[3] > 0.000001 {
            was = uv_of([q[0] / q[3], q[1] / q[3]]);
        } else {
            keep = 1.0;
        }
    }
    if was[0] < 0.0 || was[1] < 0.0 || was[0] > b[0] + t[0] || was[1] > b[1] + t[1] {
        keep = 1.0;
    }
    // A new history holds nothing to read.
    let mut h = c;
    if keep < 1.0 {
        h = tap(tex, 5, was, b);
        for i in 0..4 {
            h[i] = h[i].clamp(lo[i], hi[i]);
        }
    }
    let (mut wc, mut wh) = (keep, 1.0 - keep);
    if taa.params[1] > 0.5 {
        let luminance = |v: [f32; 4]| v[0] * 0.2126 + v[1] * 0.7152 + v[2] * 0.0722;
        wc /= 1.0 + luminance(c);
        wh /= 1.0 + luminance(h);
    }
    let w = 1.0 / (wc + wh).max(0.000001);
    core::array::from_fn(|i| (c[i] * wc + h[i] * wh) * w)
}

/// How many taps of the downsample the depth of field gathers per texel.
pub const DOF_TAPS: usize = 32;

/// The distance treated as where nothing was drawn, the sky: far past any
/// focus.
const DOF_FAR: f32 = 1.0e9;

/// How far from the camera the surface at `uv` (clip-space `ndc`) is, by
/// the view's depth (slot 6).
fn distance_at(
    frame: &FrameUniforms,
    dof: &DofUniforms,
    ndc: [f32; 2],
    uv: [f32; 2],
    tex: &dyn SceneTextures,
) -> f32 {
    let z = view_depth(tex, uv);
    if z <= 0.0 {
        return DOF_FAR;
    }
    let p = unproject(&dof.inv_view_proj, ndc, z);
    let v = [
        p[0] - frame.camera[0],
        p[1] - frame.camera[1],
        p[2] - frame.camera[2],
    ];
    (v[0] * v[0] + v[1] * v[1] + v[2] * v[2]).sqrt()
}

/// How blurred a surface at distance `d` is, `0` to `1` of the most: none
/// within `range` of the focus `distance`, growing over the next `range`.
fn blur_at(dof: &DofUniforms, d: f32) -> f32 {
    let range = dof.params[1].max(0.001);
    (((d - dof.params[0]).abs() - range) / range).clamp(0.0, 1.0)
}

/// The depth of field's downsample at clip-space `ndc`: the picture
/// (texture slot 7) at half its size, one bilinear tap amid each block of
/// four texels; its alpha the block's signed blur in texels of the
/// downsample, negative in front of the focus, by the nearest of the four
/// depths under it (slot 6), so a near edge keeps its own blur.
pub fn shade_dof_down(
    frame: &FrameUniforms,
    dof: &DofUniforms,
    ndc: [f32; 2],
    tex: &dyn SceneTextures,
) -> [f32; 4] {
    let uv = uv_of(ndc);
    let t = [dof.texel[0], dof.texel[1]];
    let b = [dof.texel[2], dof.texel[3]];
    let c = tap(tex, 7, uv, b);
    let mut d = DOF_FAR;
    for (x, y) in [(-0.5, -0.5), (0.5, -0.5), (-0.5, 0.5), (0.5, 0.5)] {
        let at = [uv[0] + x * t[0], uv[1] + y * t[1]];
        d = d.min(distance_at(frame, dof, ndc_of(at), at, tex));
    }
    let most = dof.params[2];
    let blur = most * blur_at(dof, d);
    let signed = if d < dof.params[0] { -blur } else { blur };
    let a = if dof.params[3] > 0.5 {
        signed
    } else {
        signed / most.max(0.000001) * 0.5 + 0.5
    };
    [c[0], c[1], c[2], a]
}

/// The signed blur a downsample texel's alpha `a` holds, in its texels,
/// whose most is `most`.
#[inline]
fn signed_blur(dof: &DofUniforms, a: f32, most: f32) -> f32 {
    if dof.params[3] > 0.5 {
        a
    } else {
        (a - 0.5) * 2.0 * most
    }
}

/// The depth of field's blur at clip-space `ndc`: the downsample (texture
/// slot 7) gathered over a disc as wide as the most blur, [`DOF_TAPS`]
/// taps on a golden-angle spiral, each at a texel's centre and its own
/// signed blur. A tap counts as far as its blur reaches the texel; one
/// behind the texel's surface reaches at most twice the texel's own blur,
/// so a sharp surface keeps its edge over a blurred background, while a
/// blurred one in front spreads over it. Alpha is how much such a blurred
/// surface in front covers the texel, which the last pass blurs by.
pub fn shade_dof_gather(dof: &DofUniforms, ndc: [f32; 2], tex: &dyn SceneTextures) -> [f32; 4] {
    let uv = uv_of(ndc);
    let t = [dof.texel[0], dof.texel[1]];
    let b = [dof.texel[2], dof.texel[3]];
    let c0 = tap(tex, 7, uv, b);
    let z0 = signed_blur(dof, c0[3], dof.params[2]);
    let s0 = z0.abs();
    let most = dof.params[2];
    let mut acc = [c0[0], c0[1], c0[2]];
    let mut n = 1.0f32;
    let mut front = 0.0f32;
    for k in 0..DOF_TAPS {
        let kf = k as f32;
        let r = most * ((kf + 0.5) / DOF_TAPS as f32).sqrt();
        let a = kf * 2.3999632;
        // At a texel's centre, so a tap never takes in its neighbour's
        // light across an edge.
        let at = [0, 1].map(|i| {
            let off = if i == 0 { a.cos() } else { a.sin() };
            let p = uv[i] + off * r * t[i];
            (((p / t[i]).floor() + 0.5) * t[i]).clamp(0.0, b[i])
        });
        let c = tex.sample(7, at, [0.0; 2], [0.0; 2]);
        let z = signed_blur(dof, c[3], dof.params[2]);
        let mut s = z.abs();
        if z > z0 {
            s = s.min(s0 * 2.0);
        }
        let m = smoothstep(r - 0.5, r + 0.5, s);
        if z < z0 - 0.5 {
            front += m;
        }
        acc = core::array::from_fn(|i| acc[i] + acc[i] / n * (1.0 - m) + c[i] * m);
        n += 1.0;
    }
    let cover = (front * 2.0 / DOF_TAPS as f32).min(1.0);
    [acc[0] / n, acc[1] / n, acc[2] / n, cover]
}

/// The depth of field's last pass at clip-space `ndc`: the picture
/// (texture slot 7) mixed into its blur (slot 5, half its size) by how
/// blurred the surface at the pixel is, by the view's depth (slot 6), or
/// how much a blurred surface in front covers it, whichever is more. A
/// blur under a texel and a half stays the picture's. The blur is taken
/// from its four texels about the pixel, each weighed by how near the
/// signed blur the downsample (slot 4, bilinear) holds there is the
/// pixel's, so a sharp edge's texels do not halo the blurred surface
/// beside it; where the downsample's blur about the pixel is the pixel's
/// own, bilinear. Its alpha is the picture's.
pub fn shade_dof(
    frame: &FrameUniforms,
    dof: &DofUniforms,
    ndc: [f32; 2],
    tex: &dyn SceneTextures,
) -> [f32; 4] {
    let uv = uv_of(ndc);
    let b = [dof.texel[2], dof.texel[3]];
    let c = tap(tex, 7, uv, b);
    let d = distance_at(frame, dof, ndc, uv, tex);
    let blur = dof.params[2] * blur_at(dof, d);
    let half = dof.params[2] * 0.5;
    let own = if d < dof.params[0] { -blur } else { blur } * 0.5;
    let ht = [dof.bound[2], dof.bound[3]];
    let bb = [dof.bound[0], dof.bound[1]];
    let blurred = if (signed_blur(dof, tap(tex, 4, uv, bb)[3], half) - own).abs() < 0.02 {
        // No edge in the blur about it: as it lies.
        tap(tex, 5, uv, bb)
    } else {
        let p = [uv[0] / ht[0] - 0.5, uv[1] / ht[1] - 0.5];
        let base = [p[0].floor(), p[1].floor()];
        let f = [p[0] - base[0], p[1] - base[1]];
        let mut sum = [0.0f32; 4];
        let mut weight = 0.0f32;
        for (dx, dy) in [(0.0, 0.0), (1.0, 0.0), (0.0, 1.0), (1.0, 1.0)] {
            let at = [
                ((base[0] + dx + 0.5) * ht[0]).clamp(0.0, bb[0]),
                ((base[1] + dy + 0.5) * ht[1]).clamp(0.0, bb[1]),
            ];
            let near = signed_blur(dof, tex.sample(4, at, [0.0; 2], [0.0; 2])[3], half);
            let wb = (if dx > 0.5 { f[0] } else { 1.0 - f[0] })
                * (if dy > 0.5 { f[1] } else { 1.0 - f[1] });
            let gap = near - own;
            let w = wb * ((-4.0 * gap * gap).exp() + 0.0001);
            let t = tex.sample(5, at, [0.0; 2], [0.0; 2]);
            sum = core::array::from_fn(|i| sum[i] + t[i] * w);
            weight += w;
        }
        sum.map(|v| v / weight.max(0.000001))
    };
    let w = smoothstep(0.5, 1.5, blur).max(blurred[3]);
    [
        c[0] + (blurred[0] - c[0]) * w,
        c[1] + (blurred[1] - c[1]) * w,
        c[2] + (blurred[2] - c[2]) * w,
        c[3],
    ]
}

/// The outline pass at clip-space `ndc`: the picture (texture slot 7)
/// drawn over in the line's color where the view's depth (slot 6) about
/// the pixel, a line's reach away across and down, says an edge is near.
/// A silhouette where a neighbour is farther by more than its share of the
/// pixel's depth, so the line lies on the nearer surface; a crease where
/// the depth bends by more than its share, the clip depth being affine
/// across a plane on the target, so a flat surface never creases however
/// it is turned, and no nearer surface beside it by more than the
/// silhouette's share, whose line that is. Each is soft over twice its
/// threshold; where nothing was drawn there is no line.
pub fn shade_outline(o: &OutlineUniforms, ndc: [f32; 2], tex: &dyn SceneTextures) -> [f32; 4] {
    let uv = uv_of(ndc);
    let b = [o.texel[2], o.texel[3]];
    let c = highlight(o, uv, tex, tap(tex, 7, uv, b));
    let z = view_depth(tex, uv);
    if z <= 0.0 || o.params[0] <= 0.0 {
        return c;
    }
    let w = o.params[0];
    let at = |x: f32, y: f32| {
        let p = [
            (uv[0] + x * w * o.texel[0]).clamp(0.0, b[0]),
            (uv[1] + y * w * o.texel[1]).clamp(0.0, b[1]),
        ];
        view_depth(tex, p)
    };
    let (l, r, u, d) = (at(-1.0, 0.0), at(1.0, 0.0), at(0.0, -1.0), at(0.0, 1.0));
    // Nearer is larger: the farthest neighbour's step back, of the depth.
    let back = (z - l.min(r).min(u).min(d)) / z;
    let threshold = o.params[1].max(0.000001);
    let mut edge = smoothstep(threshold, threshold * 2.0, back);
    // A crease of this surface, not the silhouette of a nearer one.
    let ahead = (l.max(r).max(u).max(d) - z) / z;
    if o.params[2] > 0.0 && ahead <= threshold {
        let bend = (l + r - 2.0 * z).abs().max((u + d - 2.0 * z).abs()) / z;
        edge = edge.max(smoothstep(o.params[2], o.params[2] * 2.0, bend));
    }
    let a = o.color[3] * edge;
    [
        c[0] * (1.0 - a) + o.color[0] * edge,
        c[1] * (1.0 - a) + o.color[1] * edge,
        c[2] * (1.0 - a) + o.color[2] * edge,
        c[3] * (1.0 - a) + a,
    ]
}

/// How much of the sun reaches world point `p` in the air: one point tap
/// of the shadow atlas (texture slot `slot`) in the nearest cascade that
/// holds it, a texel's bias nearer the light; in full light past the
/// cascades.
pub(super) fn sun_reach(
    frame: &FrameUniforms,
    p: [f32; 3],
    tex: &dyn SceneTextures,
    slot: usize,
) -> f32 {
    let strength = frame.shadow_params[0];
    if strength <= 0.0 {
        return 1.0;
    }
    let Some((c, q)) = (0..SHADOW_CASCADES)
        .map(|c| (c, cascade_point(frame, c, p)))
        .find(|&(_, q)| in_cascade(q))
    else {
        return 1.0;
    };
    let tile = ShadowTile::cascade(frame, c);
    let e = tile.texel;
    let snap = |t: f32| (((t / e).floor() + 0.5) * e).clamp(0.5 * e, 1.0 - 0.5 * e);
    let at = [
        tile.origin[0] + snap(q[0] * 0.5 + 0.5) * tile.size[0],
        tile.origin[1] + snap(0.5 - q[1] * 0.5) * tile.size[1],
    ];
    let reference = q[2] - frame.shadow[c * 4 + 3][0];
    if reference <= unpack_depth(tex.sample(slot, at, [0.0; 2], [0.0; 2])) {
        1.0
    } else {
        1.0 - strength
    }
}

/// The full-size pixel half-size march texel `h` takes its depth from:
/// the first of the four it covers, its centre in the picture's
/// coordinates.
#[inline]
fn marched_at(s: &ShaftUniforms, h: [f32; 2]) -> [f32; 2] {
    [
        (2.0 * h[0] + 0.5) * s.texel[0],
        (2.0 * h[1] + 0.5) * s.texel[1],
    ]
}

/// The cell across and down and the slice of the froxel texel `h` of the
/// froxels' atlas holds: its slices stacked down, each a grid of cells.
fn froxel_of(s: &ShaftUniforms, h: [f32; 2]) -> ([f32; 2], f32) {
    let rows = s.lights[3].max(1.0);
    let slice = (h[1] / rows).floor();
    ([h[0], h[1] - slice * rows], slice)
}

/// Where in the picture the ray of froxel cell `cell` passes: its centre,
/// within what the picture holds.
fn froxel_at(s: &ShaftUniforms, cell: [f32; 2]) -> [f32; 2] {
    [
        ((cell[0] + 0.5) * s.reach[3] * s.texel[0]).min(s.texel[2]),
        ((cell[1] + 0.5) * s.reach[3] * s.texel[1]).min(s.texel[3]),
    ]
}

/// Where along its ray froxel slice `k` starts and how deep it is: the
/// slices' bounds spread with the square of their count over the reach.
fn slice_span(s: &ShaftUniforms, k: f32) -> (f32, f32) {
    let (a, b) = (k / s.reach[2], (k + 1.0) / s.reach[2]);
    (s.reach[0] * a * a, s.reach[0] * (b * b - a * a))
}

/// The share of a step (or a slice) the march at texel `h` starts in: its
/// interleaved gradient noise, turned by the march's own share.
fn froxel_jitter(s: &ShaftUniforms, h: [f32; 2]) -> f32 {
    let noise = 52.982_918 * (0.067_110_56 * h[0] + 0.005_837_15 * h[1]).fract();
    (noise.fract() + s.params[3]).fract()
}

/// How thick the frame's fog is `t` along a ray, at height `y`: thinning
/// with height as it does, none before its start.
fn air_at(frame: &FrameUniforms, t: f32, y: f32) -> f32 {
    let (density, k) = (frame.fog[3], frame.light_color[3]);
    if t < frame.ambient[2] || density <= 0.0 {
        0.0
    } else if k > 0.0 {
        density * (-k * (y - frame.motion[1])).min(80.0).exp()
    } else {
        density
    }
}

/// The froxels' sum at clip-space `ndc` of their atlas: the light the air
/// scatters toward the eye from the eye to the far end of the texel's
/// froxel, each slice's (slot 5) dimmed by what the slices before it let
/// through, the frame's fog (as thick as at the point its slice was lit)
/// and the fog volumes; in alpha how much of what lies past it the volumes
/// let through.
pub fn shade_froxel_sum(
    frame: &FrameUniforms,
    s: &ShaftUniforms,
    ndc: [f32; 2],
    tex: &dyn SceneTextures,
) -> [f32; 4] {
    let uv = uv_of(ndc);
    let h = [(uv[0] / s.march[0]).floor(), (uv[1] / s.march[1]).floor()];
    let (cell, slice) = froxel_of(s, h);
    let dir = froxel_ray(frame, s, cell);
    let eye_y = frame.camera[1];
    let (mut light, mut left, mut through) = ([0.0f32; 3], 1.0f32, 1.0f32);
    for i in 0..s.reach[2] as i32 {
        let k = i as f32;
        if k > slice {
            continue;
        }
        let at = [cell[0], cell[1] + k * s.lights[3]];
        let l = tex.sample(
            5,
            [(at[0] + 0.5) * s.march[0], (at[1] + 0.5) * s.march[1]],
            [0.0; 2],
            [0.0; 2],
        );
        let (from, dt) = slice_span(s, k);
        let t = from + froxel_jitter(s, at) * dt;
        let air = air_at(frame, t, eye_y + dir[1] * t);
        for c in 0..3 {
            light[c] += left * l[c];
        }
        left *= (-air * dt).exp() * l[3];
        through *= l[3];
    }
    [light[0], light[1], light[2], through]
}

/// The way from the eye froxel cell `cell`'s ray goes.
fn froxel_ray(frame: &FrameUniforms, s: &ShaftUniforms, cell: [f32; 2]) -> [f32; 3] {
    let at = froxel_at(s, cell);
    let eye = [frame.camera[0], frame.camera[1], frame.camera[2]];
    let toward = sub(
        unproject(
            &s.inv_view_proj,
            [at[0] * 2.0 - 1.0, 1.0 - at[1] * 2.0],
            0.5,
        ),
        eye,
    );
    scale(toward, 1.0 / length(toward).max(1e-6))
}

/// One round of the smoke's integer hash.
#[inline]
fn smoke_mix(mut h: u32) -> u32 {
    h ^= h >> 16;
    h = h.wrapping_mul(2_146_121_005);
    h ^= h >> 15;
    h = h.wrapping_mul(2_221_713_035);
    h ^= h >> 16;
    h
}

/// The value at lattice point `x`, `y`, `z` (each taken modulo 256), in
/// `[0, 1)`.
#[inline]
fn smoke_lattice(x: i32, y: i32, z: i32) -> f32 {
    let at = |v: i32| ((v + 1_048_576) as u32) & 255;
    let h = smoke_mix(
        at(x).wrapping_mul(2_376_512_323)
            ^ at(y).wrapping_mul(3_625_334_849)
            ^ at(z).wrapping_mul(3_407_524_639),
    );
    (h & 65535) as f32 / 65536.0
}

/// Value noise at `q`, in lattice units, repeating every 256 of them:
/// the lattice's values interpolated with a smooth step.
fn smoke_noise(q: [f32; 3]) -> f32 {
    let i = q.map(f32::floor);
    let f: [f32; 3] = core::array::from_fn(|k| q[k] - i[k]);
    let w = f.map(|t| t * t * (3.0 - 2.0 * t));
    let (x, y, z) = (i[0] as i32, i[1] as i32, i[2] as i32);
    let lerp = |a: f32, b: f32, t: f32| a + (b - a) * t;
    let row = |dy: i32, dz: i32| {
        lerp(
            smoke_lattice(x, y + dy, z + dz),
            smoke_lattice(x + 1, y + dy, z + dz),
            w[0],
        )
    };
    lerp(
        lerp(row(0, 0), row(1, 0), w[1]),
        lerp(row(0, 1), row(1, 1), w[1]),
        w[2],
    )
}

/// How thick fog volume `k` of `s` is at `p`, per world unit: its density,
/// softened toward its box's faces over its edge, broken up by its noise
/// drifting with the wind.
fn volume_thickness(s: &ShaftUniforms, k: usize, p: [f32; 3]) -> f32 {
    let [cx, cy, cz, density] = s.volumes[k * 4];
    let [hx, hy, hz, edge] = s.volumes[k * 4 + 1];
    let d = [(p[0] - cx).abs(), (p[1] - cy).abs(), (p[2] - cz).abs()];
    if d[0] >= hx || d[1] >= hy || d[2] >= hz {
        return 0.0;
    }
    let soft = |d: f32, h: f32| {
        let band = (edge * h).max(1e-4);
        let t = ((h - d) / band).clamp(0.0, 1.0);
        t * t * (3.0 - 2.0 * t)
    };
    let mut thick = density * soft(d[0], hx) * soft(d[1], hy) * soft(d[2], hz);
    let noise = s.volumes[k * 4 + 2][3];
    if noise > 0.0 && thick > 0.0 {
        let [inv, ox, oy, oz] = s.volumes[k * 4 + 3];
        let q = [p[0] * inv + ox, p[1] * inv + oy, p[2] * inv + oz];
        let n = 0.65 * smoke_noise(q)
            + 0.35 * smoke_noise([q[0] * 2.0 + 17.3, q[1] * 2.0 + 17.3, q[2] * 2.0 + 17.3]);
        thick *= (1.0 - noise + noise * 2.0 * n).max(0.0);
    }
    thick
}

/// The Henyey-Greenstein phase of `g` at the cosine `cos` between the
/// view's ray and the way toward the light, `1` alike every way.
#[inline]
fn phase(g: f32, cos: f32) -> f32 {
    (1.0 - g * g) / (1.0 + g * g - 2.0 * g * cos).max(1e-4).powf(1.5)
}

/// The light shafts' march at clip-space `ndc` of a target half the
/// picture's size: the light the frame's air scatters toward the eye along
/// the ray to the surface the view's depth (slot 6) holds at the first
/// full-size pixel the texel covers, or `reach` through none; and in
/// alpha how much of what lies past it the fog volumes let through, or
/// without volumes, past white, the depth it marched to.
///
/// The ray is marched in `steps` even steps, each started a share of a
/// step in by the texel's interleaved gradient noise, turned by the
/// march's own share: at each the air is as thick as the frame's fog is
/// there (thinning with height as it does, none before its start) and its
/// fog volumes ([`volume_thickness`]) are; the light it scatters is the
/// light the air before it left times the share the step takes, in the
/// fog's white and the volumes' colors by how much of it each holds. The
/// sun reaches it as the shadow atlas holds ([`sun_reach`]), toward the
/// eye by the Henyey-Greenstein phase of the angle between the ray and
/// the sun; the point and spot lights its cluster lists (the light map,
/// slot 8) by their falloff and cone, a casting one through its shadow
/// view ([`light_reach`]), each by the phase toward it; and the
/// volumes take the sky from above. Exposed as the frame is; tone mapped
/// where the picture is.
pub fn shade_shaft_march(
    frame: &FrameUniforms,
    s: &ShaftUniforms,
    ndc: [f32; 2],
    tex: &dyn SceneTextures,
) -> [f32; 4] {
    let uv = uv_of(ndc);
    let h = [(uv[0] / s.march[0]).floor(), (uv[1] / s.march[1]).floor()];
    // A froxel: its slice of its cell's ray, marched in one step.
    let froxel = s.reach[2] > 0.0;
    let (cell, slice) = froxel_of(s, h);
    let at = if froxel {
        froxel_at(s, cell)
    } else {
        marched_at(s, h)
    };
    let density = frame.fog[3];
    let mut steps = s.params[2] as i32;
    let volumes = (s.lights[1] as usize).min(FOG_VOLUMES);
    let sun = frame.light_dir[3] > 0.0;
    let locals = s.lights[0] > 0.5 && frame.light_params[0] > 0.0;
    // A froxel's light is summed past white, then tone mapped where it
    // is drawn.
    let hdr = s.reach[1] > 0.5 || froxel;
    let z = if froxel { 0.0 } else { view_depth(tex, at) };
    // Without volumes nothing is hidden, and past white the march keeps
    // the depth it marched to instead, which the upsample weighs it by.
    let kept = if volumes == 0 && hdr && !froxel {
        z
    } else {
        1.0
    };
    if (density <= 0.0 && volumes == 0)
        || s.params[0] <= 0.0
        || steps < 1
        || !(sun || locals || volumes > 0)
    {
        return [0.0, 0.0, 0.0, kept];
    }
    let eye = [frame.camera[0], frame.camera[1], frame.camera[2]];
    let toward = sub(
        unproject(
            &s.inv_view_proj,
            [at[0] * 2.0 - 1.0, 1.0 - at[1] * 2.0],
            if z > 0.0 { z } else { 0.5 },
        ),
        eye,
    );
    let span = length(toward).max(1e-6);
    let dir = scale(toward, 1.0 / span);
    let dist = if z > 0.0 {
        span.min(s.reach[0])
    } else {
        s.reach[0]
    };
    let mut dt = dist / steps as f32;
    let jitter = froxel_jitter(s, h);
    let mut from = 0.0f32;
    if froxel {
        (from, dt) = slice_span(s, slice);
        steps = 1;
    }
    let (k, height, start) = (frame.light_color[3], frame.motion[1], frame.ambient[2]);
    let g = s.params[1].clamp(-0.99, 0.99);
    let l = [frame.light_dir[0], frame.light_dir[1], frame.light_dir[2]];
    let sun_phase = phase(g, dot(dir, l));
    // The sun alone through the frame's fog: its light gathered as one
    // share, colored and turned toward the eye once.
    if volumes == 0 && !locals {
        let (mut left, mut gathered) = (1.0f32, 0.0f32);
        for i in 0..steps {
            let t = from + (i as f32 + jitter) * dt;
            if t < start {
                continue;
            }
            let p = [
                eye[0] + dir[0] * t,
                eye[1] + dir[1] * t,
                eye[2] + dir[2] * t,
            ];
            let thick = if k > 0.0 {
                density * (-k * (p[1] - height)).min(80.0).exp()
            } else {
                density
            };
            let kept = (-thick * dt).exp();
            gathered += left * (1.0 - kept) * sun_reach(frame, p, tex, 0);
            left *= kept;
        }
        let a = gathered * sun_phase * s.params[0] * frame.light_dir[3] * frame.camera[3];
        let light = [
            frame.light_color[0] * a,
            frame.light_color[1] * a,
            frame.light_color[2] * a,
        ];
        let m = if hdr { light } else { tonemap(light) };
        return [m[0], m[1], m[2], kept];
    }
    let sh = &frame.sh;
    let sky: [f32; 3] = core::array::from_fn(|c| {
        (sh[0][c] + sh[1][c] - sh[6][c] - sh[8][c]).max(0.0) * frame.ambient[0]
    });
    let (mut left, mut through) = (1.0f32, 1.0f32);
    let mut light = [0.0f32; 3];
    for i in 0..steps {
        let t = from + (i as f32 + jitter) * dt;
        let p = [
            eye[0] + dir[0] * t,
            eye[1] + dir[1] * t,
            eye[2] + dir[2] * t,
        ];
        let fog = air_at(frame, t, p[1]);
        // The volumes here, and the color they scatter in, by thickness.
        let (mut thick, mut tint) = (0.0f32, [0.0f32; 3]);
        for v in 0..volumes {
            let tv = volume_thickness(s, v, p);
            if tv > 0.0 {
                thick += tv;
                for (c, out) in tint.iter_mut().enumerate() {
                    *out += tv * s.volumes[v * 4 + 2][c];
                }
            }
        }
        let all = fog + thick;
        if all <= 0.0 {
            continue;
        }
        let kept = (-all * dt).exp();
        let scattered = left * (1.0 - kept) / all;
        let mut reach = [0.0f32; 3];
        if sun {
            let shadow = sun_reach(frame, p, tex, 0) * sun_phase * frame.light_dir[3];
            for (c, r) in reach.iter_mut().enumerate() {
                *r += frame.light_color[c] * shadow;
            }
        }
        if locals {
            let (first, listed) = cluster_span(frame, cluster_of(frame, p), tex);
            for e in first..first + listed {
                let li = cluster_entry(frame, e, tex);
                let lp = light_texel(frame, li, 0, tex);
                let to = sub([lp[0], lp[1], lp[2]], p);
                let d2 = dot(to, to).max(0.0001);
                if d2 >= lp[3] * lp[3] {
                    continue;
                }
                let lc = light_texel(frame, li, 1, tex);
                let ll = scale(to, 1.0 / d2.sqrt());
                let q = d2 / (lp[3] * lp[3]);
                let window = (1.0 - q * q).clamp(0.0, 1.0);
                let mut lit = window * window / d2.max(0.01) * phase(g, dot(dir, ll));
                if lc[3] > -1.5 {
                    let ld = light_texel(frame, li, 2, tex);
                    let cone = ((0.0 - dot(ll, [ld[0], ld[1], ld[2]]) - lc[3])
                        / (ld[3] - lc[3]).max(0.0001))
                    .clamp(0.0, 1.0);
                    lit *= cone * cone;
                }
                if lp[3] < 0.0 && lit > 0.0 {
                    lit *= light_reach(frame, li, [lp[0], lp[1], lp[2]], p, tex, 0);
                }
                for (c, r) in reach.iter_mut().enumerate() {
                    *r += lc[c] * lit;
                }
            }
        }
        for c in 0..3 {
            light[c] += (fog + tint[c]) * scattered * reach[c] + tint[c] * scattered * sky[c];
        }
        left *= kept;
        through *= (-thick * dt).exp();
    }
    let a = s.params[0] * frame.camera[3];
    let light = light.map(|v| v * a);
    let m = if hdr { light } else { tonemap(light) };
    [m[0], m[1], m[2], if volumes == 0 { kept } else { through }]
}

/// How much of casting light `light`, at `at`, reaches point `p` (of the
/// air, of a pane), as its shadow view holds it (the shadow atlas, texture
/// slot `slot`): one texel's
/// comparison, the depth biased as a surface facing the light is, `1 -
/// strength` in full shadow; all of it outside its view.
pub(crate) fn light_reach(
    frame: &FrameUniforms,
    light: usize,
    at: [f32; 3],
    p: [f32; 3],
    tex: &dyn SceneTextures,
    slot: usize,
) -> f32 {
    let record = light_texel(frame, light, 3, tex);
    if record[0] < 0.5 {
        return 1.0;
    }
    let to = sub(p, at);
    let face = if record[1] > 1.5 { cube_face(to) } else { 0 };
    let v = (record[0] - 1.0) as usize + face;
    let params = shadow_view_texel(frame, v, 5, tex);
    let row = |k: usize| {
        let r = shadow_view_texel(frame, v, k, tex);
        r[0] * p[0] + r[1] * p[1] + r[2] * p[2] + r[3]
    };
    let w = row(3);
    if w <= 1e-4 {
        return 1.0;
    }
    let q = [row(0) / w, row(1) / w, row(2) / w];
    if q[0].abs().max(q[1].abs()) >= 1.0 || q[2] < 0.0 || q[2] > 1.0 {
        return 1.0;
    }
    let d = dot(to, to).sqrt().max(1e-4);
    let reference = 1.0 - q[2] - params[1] / d;
    let rect = shadow_view_texel(frame, v, 4, tex);
    let e = params[2];
    let texel = |c: f32| (((c / e).floor() + 0.5) * e).clamp(0.5 * e, 1.0 - 0.5 * e);
    let uv = [texel(q[0] * 0.5 + 0.5), texel(0.5 - q[1] * 0.5)];
    let held = unpack_depth(tex.sample(
        slot,
        [rect[0] + uv[0] * rect[2], rect[1] + uv[1] * rect[3]],
        [0.0; 2],
        [0.0; 2],
    ));
    if reference <= held {
        1.0
    } else {
        1.0 - params[3]
    }
}

/// The light shafts over the picture at clip-space `ndc`: the picture
/// (slot 7) and the march (slot 5) about the pixel, its four nearest
/// texels weighed bilinearly and each by how near the depth it marched to
/// (with volumes read again from the view's depth, slot 6, else past white
/// its alpha) is the pixel's, relative to it; the picture times what the
/// fog volumes let through, then the light added past white, screened over
/// a tone mapped picture. Through froxels, the sum (slot 5) where the
/// view's depth ends the pixel's ray instead: the four cells about it
/// weighed bilinearly, between the two slices' ends about that depth.
pub fn shade_shafts(
    frame: &FrameUniforms,
    s: &ShaftUniforms,
    ndc: [f32; 2],
    tex: &dyn SceneTextures,
) -> [f32; 4] {
    let uv = uv_of(ndc);
    let c = tap(tex, 7, uv, [s.texel[2], s.texel[3]]);
    let z = view_depth(tex, uv);
    if s.reach[2] > 0.0 {
        let l = froxels_at(frame, s, uv, z, tex);
        return shafted(s, c, l, true);
    }
    let f = [uv[0] / s.march[0] - 0.5, uv[1] / s.march[1] - 0.5];
    let base = [f[0].floor(), f[1].floor()];
    let fr = [f[0] - base[0], f[1] - base[1]];
    let volumes = s.lights[1] > 0.5;
    let (mut sum, mut weight) = ([0.0f32; 4], 0.0f32);
    for (x, y) in [(0.0, 0.0), (1.0, 0.0), (0.0, 1.0), (1.0, 1.0)] {
        let h = [
            (base[0] + x).clamp(0.0, s.march[2] - 1.0),
            (base[1] + y).clamp(0.0, s.march[3] - 1.0),
        ];
        let bilinear = (if x > 0.5 { fr[0] } else { 1.0 - fr[0] })
            * (if y > 0.5 { fr[1] } else { 1.0 - fr[1] });
        let l = tex.sample(
            5,
            [(h[0] + 0.5) * s.march[0], (h[1] + 0.5) * s.march[1]],
            [0.0; 2],
            [0.0; 2],
        );
        // With volumes the march holds what they let through, and the
        // depth it marched to is read again; without, past white, it holds
        // that depth.
        let w = if volumes {
            let marched = view_depth(tex, marched_at(s, h));
            bilinear / (0.02 + (marched - z).abs() / z.max(1e-6)) + 1e-6
        } else if s.reach[1] > 0.5 {
            bilinear / (0.02 + (l[3] - z).abs() / z.max(1e-6)) + 1e-6
        } else {
            bilinear + 1e-6
        };
        for i in 0..4 {
            sum[i] += l[i] * w;
        }
        weight += w;
    }
    let l = sum.map(|v| v / weight);
    shafted(s, c, l, volumes)
}

/// Picture texel `c` under light `l` (tone mapped where the picture is),
/// times what the volumes let through (`l`'s alpha) where `volumes`.
fn shafted(s: &ShaftUniforms, c: [f32; 4], l: [f32; 4], volumes: bool) -> [f32; 4] {
    let through = if volumes { l[3] } else { 1.0 };
    let kept: [f32; 3] = core::array::from_fn(|i| c[i] * through);
    let rgb: [f32; 3] = if s.reach[1] > 0.5 {
        core::array::from_fn(|i| kept[i] + l[i])
    } else {
        core::array::from_fn(|i| kept[i] + l[i] * (1.0 - kept[i]))
    };
    let alpha = c[3].max(rgb[0].max(rgb[1]).max(rgb[2]).min(1.0));
    [rgb[0], rgb[1], rgb[2], alpha]
}

/// The froxels' sum (slot 5) at picture coordinates `uv`, whose view's
/// depth is `z`: the light gathered to there and what the volumes let
/// through, tone mapped where the picture is.
fn froxels_at(
    frame: &FrameUniforms,
    s: &ShaftUniforms,
    uv: [f32; 2],
    z: f32,
    tex: &dyn SceneTextures,
) -> [f32; 4] {
    let eye = [frame.camera[0], frame.camera[1], frame.camera[2]];
    let ndc = [uv[0] * 2.0 - 1.0, 1.0 - uv[1] * 2.0];
    let dist = if z > 0.0 {
        length(sub(unproject(&s.inv_view_proj, ndc, z), eye)).min(s.reach[0])
    } else {
        s.reach[0]
    };
    // The slices' ends about it: the end of slice `k - 1` and of `k`.
    let slices = s.reach[2];
    let u = (dist / s.reach[0].max(1e-6)).max(0.0).sqrt() * slices;
    let k = u.floor().min(slices);
    let fr = u - k;
    let cells = [s.lights[2], s.lights[3]];
    let f = [
        uv[0] / (s.texel[0] * s.reach[3]) - 0.5,
        uv[1] / (s.texel[1] * s.reach[3]) - 0.5,
    ];
    let base = [f[0].floor(), f[1].floor()];
    let fc = [f[0] - base[0], f[1] - base[1]];
    let read = |cell: [f32; 2], k: f32| {
        if k < 0.0 {
            return [0.0, 0.0, 0.0, 1.0];
        }
        let k = k.min(slices - 1.0);
        tex.sample(
            5,
            [
                (cell[0] + 0.5) * s.march[0],
                (cell[1] + k * cells[1] + 0.5) * s.march[1],
            ],
            [0.0; 2],
            [0.0; 2],
        )
    };
    let mut l = [0.0f32; 4];
    for (x, y) in [(0.0, 0.0), (1.0, 0.0), (0.0, 1.0), (1.0, 1.0)] {
        let cell = [
            (base[0] + x).clamp(0.0, cells[0] - 1.0),
            (base[1] + y).clamp(0.0, cells[1] - 1.0),
        ];
        let w = (if x > 0.5 { fc[0] } else { 1.0 - fc[0] })
            * (if y > 0.5 { fc[1] } else { 1.0 - fc[1] });
        let (a, b) = (read(cell, k - 1.0), read(cell, k));
        for i in 0..4 {
            l[i] += (a[i] + (b[i] - a[i]) * fr) * w;
        }
    }
    if s.reach[1] < 0.5 {
        let m = tonemap([l[0], l[1], l[2]]);
        l = [m[0], m[1], m[2], l[3]];
    }
    l
}

/// How many directions the highlight's line looks out along, each at two
/// reaches.
pub const HIGHLIGHT_TAPS: usize = 8;

/// The clip depth the highlight mask (slot 4) holds at `uv`, `0` none.
fn mask_depth(tex: &dyn SceneTextures, uv: [f32; 2]) -> f32 {
    1.0 - unpack_depth(tex.sample(4, uv, [0.0; 2], [0.0; 2]))
}

/// `c` with the highlight's line over it where `uv` is outside what the
/// mask holds and within its reach of it: at the full opacity where the
/// nearest of what it reaches is in front of the view's depth there, at
/// the hidden share where it is behind.
fn highlight(o: &OutlineUniforms, uv: [f32; 2], tex: &dyn SceneTextures, c: [f32; 4]) -> [f32; 4] {
    let w = o.highlight[0];
    let r = o.highlight_rect;
    let inside = uv[0] >= r[0] && uv[1] >= r[1] && uv[0] <= r[2] && uv[1] <= r[3];
    if w <= 0.0 || !inside || mask_depth(tex, uv) > 0.0 {
        return c;
    }
    let b = [o.texel[2], o.texel[3]];
    let (mut near, mut at) = (0.0f32, uv);
    for k in 0..HIGHLIGHT_TAPS {
        let a = k as f32 * (core::f32::consts::TAU / HIGHLIGHT_TAPS as f32);
        let (s, cs) = a.sin_cos();
        for reach in [w, w * 0.5] {
            let p = [
                (uv[0] + cs * reach * o.texel[0]).clamp(0.0, b[0]),
                (uv[1] + s * reach * o.texel[1]).clamp(0.0, b[1]),
            ];
            let m = mask_depth(tex, p);
            if m > near {
                (near, at) = (m, p);
            }
        }
    }
    if near <= 0.0 {
        return c;
    }
    // Nearer is larger: behind the view's depth by more than a hair, hidden.
    let shown = if near >= view_depth(tex, at) * 0.999 {
        1.0
    } else {
        o.highlight[1]
    };
    let k = o.highlight_color;
    let a = k[3] * shown;
    [
        c[0] * (1.0 - a) + k[0] * shown,
        c[1] * (1.0 - a) + k[1] * shown,
        c[2] * (1.0 - a) + k[2] * shown,
        c[3] * (1.0 - a) + a,
    ]
}

/// The clip-space coordinate of target coordinate `uv`.
#[inline]
fn ndc_of(uv: [f32; 2]) -> [f32; 2] {
    [uv[0] * 2.0 - 1.0, 1.0 - uv[1] * 2.0]
}

/// How many taps each way across a tile the motion blur reads its streaks
/// at.
pub const MOTION_TILE_TAPS: usize = 8;

/// The most taps of the picture the motion blur gathers along a streak.
pub const MOTION_BLUR_TAPS: usize = 16;

/// How much farther, as a share of its depth, a surface must lie than
/// another to be wholly behind it for the motion blur.
const MOTION_SOFT_DEPTH: f32 = 0.05;

/// The half streak of the surface at `uv`, of clip depth `z`, in the
/// picture's texels: half how far it moved since the fill before, times
/// the shutter, by the motion target (texture slot 4) where that holds it,
/// else by the depth unprojected and reprojected through the view before
/// (none where it was behind the camera); at most the longest.
fn streak(m: &MotionBlurUniforms, uv: [f32; 2], z: f32, tex: &dyn SceneTextures) -> [f32; 2] {
    let moved = read_motion(tex.sample(4, uv, [0.0; 2], [0.0; 2]), m.params[2] > 0.5);
    let d = match moved {
        Some(d) => d,
        None => {
            let p = unproject(&m.inv_view_proj, ndc_of(uv), z.max(0.000001));
            let w = &m.prev_view_proj;
            let q: [f32; 4] = core::array::from_fn(|i| {
                w[i] * p[0] + w[4 + i] * p[1] + w[8 + i] * p[2] + w[12 + i]
            });
            if q[3] <= 0.000001 {
                return [0.0; 2];
            }
            let was = uv_of([q[0] / q[3], q[1] / q[3]]);
            [uv[0] - was[0], uv[1] - was[1]]
        }
    };
    let k = m.params[0] * 0.5;
    let v = [d[0] * k / m.texel[0], d[1] * k / m.texel[1]];
    let l = (v[0] * v[0] + v[1] * v[1]).sqrt();
    if l > m.params[1] {
        let s = m.params[1] / l;
        [v[0] * s, v[1] * s]
    } else {
        v
    }
}

/// A streak texel: half streak `v`, in the picture's texels, and clip depth
/// `z`; as they are in half floats (`half`), else `v` over the longest,
/// `reach`, in eight bits each way, its still exact, and `sqrt(z)` in
/// sixteen.
fn streak_texel(v: [f32; 2], z: f32, half: bool, reach: f32) -> [f32; 4] {
    if half {
        return [v[0], v[1], z, 1.0];
    }
    let code = |x: f32| ((x / reach).clamp(-1.0, 1.0) * 127.0 + 127.0 + 0.5).floor() / 255.0;
    let q = (z.clamp(0.0, 1.0).sqrt() * 65535.0 + 0.5).floor();
    let hi = (q / 256.0).floor();
    [code(v[0]), code(v[1]), hi / 255.0, (q - hi * 256.0) / 255.0]
}

/// The half streak and clip depth a [`streak_texel`] holds.
fn read_streak(t: [f32; 4], half: bool, reach: f32) -> ([f32; 2], f32) {
    if half {
        return ([t[0], t[1]], t[2]);
    }
    let b = |c: f32| (c * 255.0 + 0.5).floor();
    let v = |c: f32| (b(c) / 127.0 - 1.0) * reach;
    let s = (b(t[2]) * 256.0 + b(t[3])) / 65535.0;
    ([v(t[0]), v(t[1])], s * s)
}

/// The motion blur's streaks at clip-space `ndc`: the pixel's half streak
/// ([`streak`]) and the view's depth (slot 6) as a [`streak_texel`], read
/// once here for every tap past it.
pub fn shade_motion_streak(
    m: &MotionBlurUniforms,
    ndc: [f32; 2],
    tex: &dyn SceneTextures,
) -> [f32; 4] {
    let uv = uv_of(ndc);
    let z = view_depth(tex, uv);
    let v = streak(m, uv, z, tex);
    streak_texel(v, z, m.params[2] > 0.5, m.params[1])
}

/// The half streak and clip depth the streaks (texture slot 6) hold at
/// `uv`.
#[inline]
fn streak_at(m: &MotionBlurUniforms, uv: [f32; 2], tex: &dyn SceneTextures) -> ([f32; 2], f32) {
    let t = tex.sample(6, uv, [0.0; 2], [0.0; 2]);
    read_streak(t, m.params[2] > 0.5, m.params[1])
}

/// A motion blur tile at clip-space `ndc`: the longest half streak of
/// [`MOTION_TILE_TAPS`] squared pixel centres spread over the tile's pixels
/// of the streaks (texture slot 6), as a [`motion_texel`] in the picture's
/// coordinates.
pub fn shade_motion_tile(
    m: &MotionBlurUniforms,
    ndc: [f32; 2],
    tex: &dyn SceneTextures,
) -> [f32; 4] {
    let tuv = uv_of(ndc);
    let n = m.params[3];
    let origin = [
        (tuv[0] / m.tile[0]).floor() * n,
        (tuv[1] / m.tile[1]).floor() * n,
    ];
    let step = n / MOTION_TILE_TAPS as f32;
    let (mut best, mut longest) = ([0.0; 2], 0.0);
    for j in 0..MOTION_TILE_TAPS {
        for i in 0..MOTION_TILE_TAPS {
            let px = [
                origin[0] + ((i as f32 + 0.5) * step).floor() + 0.5,
                origin[1] + ((j as f32 + 0.5) * step).floor() + 0.5,
            ];
            let uv = [
                (px[0] * m.texel[0]).min(m.texel[2]),
                (px[1] * m.texel[1]).min(m.texel[3]),
            ];
            let (v, _) = streak_at(m, uv, tex);
            let l = v[0] * v[0] + v[1] * v[1];
            if l > longest {
                longest = l;
                best = v;
            }
        }
    }
    let half = m.params[2] > 0.5;
    motion_texel([best[0] * m.texel[0], best[1] * m.texel[1]], half)
}

/// A motion blur neighbourhood at clip-space `ndc`: the longest of the
/// tile's half streak and the eight about it (texture slot 7).
pub fn shade_motion_near(
    m: &MotionBlurUniforms,
    ndc: [f32; 2],
    tex: &dyn SceneTextures,
) -> [f32; 4] {
    let uv = uv_of(ndc);
    let half = m.params[2] > 0.5;
    let b = [m.tile[2], m.tile[3]];
    let (mut best, mut longest) = ([0.0; 2], -1.0);
    for y in [-1.0, 0.0, 1.0] {
        for x in [-1.0, 0.0, 1.0] {
            let at = [uv[0] + x * m.tile[0], uv[1] + y * m.tile[1]];
            let v = read_motion(tap(tex, 7, at, b), half).unwrap_or([0.0; 2]);
            let l = (v[0] / m.texel[0]).powi(2) + (v[1] / m.texel[1]).powi(2);
            if l > longest {
                longest = l;
                best = v;
            }
        }
    }
    motion_texel(best, half)
}

/// The motion blur at clip-space `ndc`: the picture (texture slot 7)
/// gathered along the longest half streak about its tile (slot 5), each
/// tap's own streak and depth from the streaks (slot 6), by
/// pairs of taps either side of the pixel a texel and a half apart, at most
/// [`MOTION_BLUR_TAPS`], each pair a little aside per pixel. A tap counts as far as its own streak reaches
/// the pixel where it is in front, as far as the pixel's streak reaches it
/// where it is behind; of a pair, a still one behind a moving one counts
/// as that one does, so a moving edge blurs into what is behind it on both
/// sides. What the taps leave of the whole is the pixel's own. A pixel
/// whose tiles hold no streak is the picture.
pub fn shade_motion_blur(
    m: &MotionBlurUniforms,
    ndc: [f32; 2],
    tex: &dyn SceneTextures,
) -> [f32; 4] {
    let uv = uv_of(ndc);
    let t = [m.texel[0], m.texel[1]];
    let b = [m.texel[2], m.texel[3]];
    let c = tap(tex, 7, uv, b);
    let n = m.params[3];
    let tu = [
        (((uv[0] / t[0] / n).floor() + 0.5) * m.tile[0]).min(m.tile[2]),
        (((uv[1] / t[1] / n).floor() + 0.5) * m.tile[1]).min(m.tile[3]),
    ];
    let near = tex.sample(5, tu, [0.0; 2], [0.0; 2]);
    let vn = read_motion(near, m.params[2] > 0.5).unwrap_or([0.0; 2]);
    let ln = ((vn[0] / t[0]).powi(2) + (vn[1] / t[1]).powi(2)).sqrt();
    if ln < 0.5 {
        return c;
    }
    let (vc, zc) = streak_at(m, uv, tex);
    let lc = (vc[0] * vc[0] + vc[1] * vc[1]).sqrt();
    // How far the tap lies in front of the pixel, and behind it, softly.
    let sides = |z: f32| {
        let k = (z - zc) / z.max(zc).max(0.000001) / MOTION_SOFT_DEPTH;
        ((0.5 + k).clamp(0.0, 1.0), (0.5 - k).clamp(0.0, 1.0))
    };
    let reach = |v: f32, d: f32| (1.0 + v - d).clamp(0.0, 1.0);
    let jitter = grain([(uv[0] / t[0]).floor(), (uv[1] / t[1]).floor()]) - 0.5;
    // A pair a texel and a half apart along the half streak, at most
    // all of them.
    let pairs = (ln / 1.5).ceil().clamp(1.0, (MOTION_BLUR_TAPS / 2) as f32);
    let (mut acc, mut total) = ([0.0; 4], 0.0);
    for k in 0..pairs as usize {
        let s = (k as f32 + 0.5 + jitter * 0.5) / pairs;
        let d = s * ln;
        // Each tap of the pair: its weight, depth, streak and color.
        let tap_at = |sign: f32| {
            let at = [
                (uv[0] + vn[0] * s * sign).clamp(0.0, b[0]),
                (uv[1] + vn[1] * s * sign).clamp(0.0, b[1]),
            ];
            let (v, z) = streak_at(m, at, tex);
            let l = (v[0] * v[0] + v[1] * v[1]).sqrt();
            let (front, back) = sides(z);
            let w = front * reach(l, d) + back * reach(lc, d);
            (w, z, l, tex.sample(7, at, [0.0; 2], [0.0; 2]))
        };
        let (mut w1, z1, l1, c1) = tap_at(1.0);
        let (mut w2, z2, l2, c2) = tap_at(-1.0);
        // Nearer is larger: the first behind the second, the second the
        // faster.
        let (behind, faster) = (z1 < z2, l2 > l1);
        if behind && faster {
            w1 = w2;
        } else if !behind && !faster {
            w2 = w1;
        }
        acc = mad(mad(acc, c1, w1), c2, w2);
        total += w1 + w2;
    }
    let n = pairs * 2.0;
    core::array::from_fn(|i| acc[i] / n + (1.0 - total / n) * c[i])
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A texture of one color.
    struct Flat([f32; 4]);

    impl SceneTextures for Flat {
        fn sample(&self, _: usize, _: [f32; 2], _: [f32; 2], _: [f32; 2]) -> [f32; 4] {
            self.0
        }
    }

    /// A white half-plane, `x` past its middle.
    struct Edge;

    impl SceneTextures for Edge {
        fn sample(&self, _: usize, uv: [f32; 2], _: [f32; 2], _: [f32; 2]) -> [f32; 4] {
            let v = if uv[0] + uv[1] * 0.3 > 0.65 { 1.0 } else { 0.0 };
            [v, v, v, 1.0]
        }
    }

    /// A picture in slot 7 (an edge, or one color), a history of one color
    /// in slot 5 and the view's depth at half way in slot 6.
    struct Frames {
        edge: bool,
        picture: [f32; 4],
        history: [f32; 4],
    }

    impl SceneTextures for Frames {
        fn sample(&self, slot: usize, uv: [f32; 2], dx: [f32; 2], dy: [f32; 2]) -> [f32; 4] {
            match slot {
                7 if self.edge => Edge.sample(slot, uv, dx, dy),
                7 => self.picture,
                5 => self.history,
                4 => [0.0; 4],
                _ => crate::scene::pack_depth(0.5),
            }
        }
    }

    fn taa(prev_x: f32) -> TaaUniforms {
        let mut identity = [0.0; 16];
        for i in 0..4 {
            identity[i * 5] = 1.0;
        }
        let mut prev = identity;
        prev[12] = prev_x;
        TaaUniforms {
            inv_view_proj: identity,
            prev_view_proj: prev,
            texel: [1.0 / 64.0, 1.0 / 64.0, 1.0, 1.0],
            params: [0.1, 0.0, 0.0, 0.0],
        }
    }

    #[test]
    fn the_resolve_keeps_the_history_within_the_neighbourhood_and_drops_it_off_screen() {
        // A still view over an edge: the history's gray lies within the
        // neighbourhood, so it is mostly kept.
        let edge = Frames {
            edge: true,
            picture: [0.0; 4],
            history: [0.5, 0.5, 0.5, 1.0],
        };
        let at = [0.0, 0.0];
        let c = Edge.sample(7, uv_of(at), [0.0; 2], [0.0; 2]);
        let out = shade_taa(&taa(0.0), at, &edge);
        assert!(
            (out[0] - (c[0] * 0.1 + 0.45)).abs() < 1e-5,
            "{out:?} of {c:?}"
        );
        // A flat field: a history unlike it is held to it.
        let flat = Frames {
            edge: false,
            picture: [0.2, 0.4, 0.6, 1.0],
            history: [1.0, 0.0, 1.0, 1.0],
        };
        let out = shade_taa(&taa(0.0), [0.0, 0.0], &flat);
        assert!(
            out.iter()
                .zip(flat.picture)
                .all(|(a, b)| (a - b).abs() < 1e-6)
        );
        // Where the surface was off screen a frame ago, this frame alone.
        let fresh = Frames {
            history: [0.3; 4],
            ..flat
        };
        let out = shade_taa(&taa(3.0), [0.0, 0.0], &fresh);
        assert_eq!(out, fresh.picture);
    }

    /// A checkered picture, a history bright left of the middle and dark
    /// right of it, the view's depth at half way and a motion target
    /// holding `motion` everywhere.
    struct Moving {
        motion: [f32; 4],
    }

    impl SceneTextures for Moving {
        fn sample(&self, slot: usize, uv: [f32; 2], _: [f32; 2], _: [f32; 2]) -> [f32; 4] {
            match slot {
                7 => {
                    let v = ((uv[0] * 64.0).floor() + (uv[1] * 64.0).floor()) % 2.0;
                    [v, v, v, 1.0]
                }
                5 if uv[0] < 0.5 => [0.8, 0.8, 0.8, 1.0],
                5 => [0.2, 0.2, 0.2, 1.0],
                4 => self.motion,
                _ => crate::scene::pack_depth(0.5),
            }
        }
    }

    #[test]
    fn the_resolve_reads_the_history_where_the_motion_target_says_it_was() {
        let mut u = taa(0.0);
        // Right of the middle on a white square, its neighbourhood black
        // and white, so any gray history is kept.
        let at = [0.1, 0.0];
        let red = |u: &TaaUniforms, t: &Moving| shade_taa(u, at, t)[0];
        let still = Moving { motion: [0.0; 4] };
        assert!((red(&u, &still) - (0.1 + 0.9 * 0.2)).abs() < 1e-5);
        // Moved a tenth of the target right since: read from the bright
        // half.
        let moved = Moving {
            motion: crate::scene::pack_motion([0.1, 0.0]),
        };
        assert!((red(&u, &moved) - (0.1 + 0.9 * 0.8)).abs() < 1e-5);
        u.params[2] = 1.0;
        let half = Moving {
            motion: [0.1, 0.0, 0.0, 1.0],
        };
        assert!((red(&u, &half) - (0.1 + 0.9 * 0.8)).abs() < 1e-5);
        // From off the target: this frame alone.
        let gone = Moving {
            motion: [1.0, 0.0, 0.0, 1.0],
        };
        assert_eq!(red(&u, &gone), 1.0);
    }

    fn post(params: [f32; 4]) -> PostUniforms {
        PostUniforms {
            texel: [1.0 / 64.0, 1.0 / 64.0, 1.0, 1.0],
            params,
            bound: [1.0, 1.0, 0.0, 0.0],
            grade: [1.0, 1.0, 1.0, 0.0],
            balance: [1.0, 1.0, 1.0, 0.0],
            screen: [0.0, 0.5, 0.0, 0.0],
            fade: [0.0; 4],
            lens: [1.0, 0.0, 0.0, 0.0],
            glow: [1.0, 1.0, 1.0, 0.0],
            bars: [0.0; 4],
        }
    }

    #[test]
    fn the_last_pass_zooms_and_moves_the_frame_and_tints_the_bloom() {
        // The edge's white starts at 0.65 along x + 0.3 y.
        let plain = post([0.0; 4]);
        let at = [-0.2, 0.0];
        assert_eq!(shade_post(&plain, at, &Edge)[0], 0.0);
        // Moved left by a fifth: the pixel looks a fifth further right.
        let moved = PostUniforms {
            lens: [1.0, 0.2, 0.0, 0.0],
            ..plain
        };
        assert_eq!(shade_post(&moved, at, &Edge)[0], 1.0);
        // Zoomed in about the centre too: a pixel at the left looks nearer
        // the centre.
        let zoomed = PostUniforms {
            lens: [4.0, 0.2, 0.0, 0.0],
            ..plain
        };
        assert_eq!(shade_post(&moved, [-0.9, 0.0], &Edge)[0], 0.0);
        assert_eq!(shade_post(&zoomed, [-0.9, 0.0], &Edge)[0], 1.0);
        // A bloom in red alone.
        let red = PostUniforms {
            glow: [1.0, 0.0, 0.0, 0.0],
            ..post([0.0, 0.0, 1.0, 0.0])
        };
        struct Bloom;
        impl SceneTextures for Bloom {
            fn sample(&self, slot: usize, _: [f32; 2], _: [f32; 2], _: [f32; 2]) -> [f32; 4] {
                if slot == 5 { [0.5; 4] } else { [0.0; 4] }
            }
        }
        let c = shade_post(&red, [0.0; 2], &Bloom);
        assert!(c[0] > 0.0 && c[1] == 0.0 && c[2] == 0.0, "{c:?}");
    }

    #[test]
    fn bars_black_out_the_top_and_bottom_alone() {
        let white = Flat([1.0; 4]);
        let barred = PostUniforms {
            bars: [0.1, 0.0, 0.0, 0.0],
            ..post([0.0; 4])
        };
        for (y, want) in [(0.95, 0.0), (-0.95, 0.0), (0.75, 1.0), (0.0, 1.0)] {
            let c = shade_post(&barred, [0.3, y], &white);
            assert_eq!(c, [want, want, want, 1.0], "{y}");
        }
    }

    #[test]
    fn a_downsample_of_one_color_is_that_color_and_the_threshold_cuts_the_dim() {
        let c = [0.4, 0.5, 0.6, 1.0];
        let down = shade_bloom_down(&post([0.0; 4]), [0.0; 2], &Flat(c));
        for i in 0..3 {
            assert!((down[i] - c[i]).abs() < 1e-6, "{down:?}");
        }
        let dim = shade_bloom_down(&post([0.8, 0.1, 1.0, 1.0]), [0.0; 2], &Flat(c));
        assert_eq!(&dim[..3], &[0.0; 3]);
        let bright = shade_bloom_down(&post([0.8, 0.1, 1.0, 1.0]), [0.0; 2], &Flat([1.0; 4]));
        assert!((bright[0] - 0.2).abs() < 1e-4, "{bright:?}");
    }

    #[test]
    fn an_upsample_mixes_the_wider_glow_in_by_the_scatter() {
        struct Levels;
        impl SceneTextures for Levels {
            fn sample(&self, slot: usize, _: [f32; 2], _: [f32; 2], _: [f32; 2]) -> [f32; 4] {
                if slot == 5 { [0.2; 4] } else { [1.0; 4] }
            }
        }
        for (k, want) in [(0.5, 0.6), (0.8, 0.84), (0.0, 0.2)] {
            let up = shade_bloom_up(&post([k, 0.0, 0.0, 0.0]), [0.0; 2], &Levels);
            assert!((up[0] - want).abs() < 1e-6, "{k}: {up:?}");
        }
    }

    #[test]
    fn the_first_downsample_holds_a_lone_blazing_texel_down() {
        // One texel at the 13 taps' centre a thousand times past white.
        struct Blaze(f32);
        impl SceneTextures for Blaze {
            fn sample(&self, _: usize, uv: [f32; 2], _: [f32; 2], _: [f32; 2]) -> [f32; 4] {
                let at = [uv[0] * 64.0, uv[1] * 64.0];
                let near = (at[0] - 32.5 - self.0).abs() < 0.5 && (at[1] - 32.5).abs() < 0.5;
                if near {
                    [1000.0, 1000.0, 1000.0, 1.0]
                } else {
                    [0.0, 0.0, 0.0, 1.0]
                }
            }
        }
        let u = PostUniforms {
            texel: [1.0 / 64.0, 1.0 / 64.0, 1.0, 1.0],
            ..post([0.0, 0.0, 1.0, 1.0])
        };
        let plain = PostUniforms {
            params: [0.0, 0.0, 1.0, 0.0],
            ..u
        };
        let ndc = [0.5 / 64.0 * 2.0, -0.5 / 64.0 * 2.0];
        // Weighed by its brightness the blaze adds a few times white, not
        // tens of times as a plain average of it does.
        let held = shade_bloom_down(&u, ndc, &Blaze(0.0))[0];
        let averaged = shade_bloom_down(&plain, ndc, &Blaze(0.0))[0];
        assert!(held < 5.0 && averaged > 40.0, "{held} {averaged}");
        // Moved two texels aside, into two of the outer blocks, it adds
        // about as much.
        let moved = shade_bloom_down(&u, ndc, &Blaze(2.0))[0];
        assert!((moved - held).abs() < held * 0.5 + 0.5, "{moved} {held}");
    }

    #[test]
    fn fxaa_softens_an_edge_and_leaves_a_flat_field() {
        let p = post([0.0, 0.0, 0.0, 1.0]);
        let flat = shade_post(&p, [0.0; 2], &Flat([0.3, 0.3, 0.3, 1.0]));
        assert_eq!(flat, [0.3, 0.3, 0.3, 1.0]);
        // On the edge, between black and white.
        let mut softened = 0;
        for k in 0..16 {
            let x = -0.2 + k as f32 * 0.025;
            let c = shade_post(&p, [x, 0.0], &Edge);
            if c[0] > 0.05 && c[0] < 0.95 {
                softened += 1;
            }
        }
        assert!(softened > 0, "some pixel on the edge is in between");
    }

    #[test]
    fn the_bloom_adds_light_its_alpha_covering_it() {
        let p = post([0.0, 0.0, 0.5, 0.0]);
        let c = shade_post(&p, [0.0; 2], &Flat([0.4, 0.4, 0.4, 0.0]));
        assert!((c[0] - 0.6).abs() < 1e-6, "{c:?}");
        assert!((c[3] - 0.6).abs() < 1e-6, "{c:?}");
    }

    /// A picture black left of the middle and white right of it, the
    /// left at distance `left` and the right at `right` from the camera
    /// at the origin, looking down `z` through [`lens`]'s view; as a
    /// downsample, each side's alpha its signed blur `blur`.
    struct Lens {
        left: f32,
        right: f32,
        blur: [f32; 2],
    }

    impl SceneTextures for Lens {
        fn sample(&self, slot: usize, uv: [f32; 2], _: [f32; 2], _: [f32; 2]) -> [f32; 4] {
            let right = uv[0] >= 0.5;
            let v = if right { 1.0 } else { 0.0 };
            match slot {
                7 => [v, v, v, self.blur[usize::from(right)]],
                _ => {
                    let d = if right { self.right } else { self.left };
                    crate::scene::pack_depth(1.0 - d / 100.0)
                }
            }
        }
    }

    /// A block over 64 texels, depth `z` a hundredth of the distance, the
    /// most blur `most` texels, the downsample in half floats.
    fn lens(distance: f32, range: f32, most: f32) -> DofUniforms {
        let mut m = [0.0; 16];
        m[0] = 1.0;
        m[5] = 1.0;
        m[10] = 100.0;
        m[15] = 1.0;
        DofUniforms {
            inv_view_proj: m,
            texel: [1.0 / 64.0, 1.0 / 64.0, 1.0, 1.0],
            params: [distance, range, most, 1.0],
            bound: [1.0, 1.0, 1.0 / 32.0, 1.0 / 32.0],
        }
    }

    #[test]
    fn the_downsample_holds_each_side_s_signed_blur_by_its_nearest_depth() {
        let frame = FrameUniforms::default();
        let sides = Lens {
            left: 10.0,
            right: 60.0,
            blur: [0.0; 2],
        };
        let u = lens(30.0, 5.0, 6.0);
        let (l, r) = ([-0.5, 0.0], [0.5, 0.0]);
        assert!((shade_dof_down(&frame, &u, l, &sides)[3] + 6.0).abs() < 1e-3);
        assert!((shade_dof_down(&frame, &u, r, &sides)[3] - 6.0).abs() < 1e-3);
        // In focus: none.
        let u = lens(60.0, 5.0, 6.0);
        assert!(shade_dof_down(&frame, &u, r, &sides)[3].abs() < 1e-6);
        // Packed into [0, 1] where the downsample is not half floats.
        let packed = DofUniforms {
            params: [30.0, 5.0, 6.0, 0.0],
            ..lens(30.0, 5.0, 6.0)
        };
        let a = shade_dof_down(&frame, &packed, l, &sides)[3];
        assert!(a.abs() < 1e-6, "{a}");
        assert!((signed_blur(&packed, a, 6.0) + 6.0).abs() < 1e-5);
    }

    #[test]
    fn the_gather_blurs_what_is_blurred_and_keeps_a_sharp_edge() {
        let u = lens(0.0, 1.0, 6.0);
        // Two texels either side of the edge.
        let (l, r) = ([-2.0 / 32.0 - 0.01, 0.0], [2.0 / 32.0 + 0.01, 0.0]);
        let sharp = Lens {
            left: 0.0,
            right: 0.0,
            blur: [0.0; 2],
        };
        assert_eq!(shade_dof_gather(&u, l, &sharp)[0], 0.0);
        assert_eq!(shade_dof_gather(&u, r, &sharp)[0], 1.0);
        let behind = Lens {
            blur: [6.0; 2],
            ..sharp
        };
        let (a, b) = (
            shade_dof_gather(&u, l, &behind)[0],
            shade_dof_gather(&u, r, &behind)[0],
        );
        assert!(a > 0.1 && a < 0.5 && b > 0.5 && b < 0.9, "{a} {b}");
        // Far from the edge a blur of one color is that color.
        let far = shade_dof_gather(&u, [0.8, 0.0], &behind);
        assert!(far[..3].iter().all(|v| (v - 1.0).abs() < 1e-5), "{far:?}");
        assert_eq!(far[3], 0.0, "nothing in front");
        // The white right sharp before a blurred left behind: its edge
        // stays.
        let back = Lens {
            blur: [6.0, 0.0],
            ..sharp
        };
        assert_eq!(shade_dof_gather(&u, r, &back)[0], 1.0);
        // A blurred black left in front of it: spreads over it, and says
        // how much.
        let front = Lens {
            blur: [-6.0, 0.0],
            ..sharp
        };
        let c = shade_dof_gather(&u, r, &front);
        assert!(c[0] < 0.9 && c[3] > 0.2, "{c:?}");
    }

    #[test]
    fn the_last_pass_keeps_the_sharp_and_takes_the_blur_where_out_of_focus() {
        let frame = FrameUniforms::default();
        // The picture white at distance `.0`, its blur grey `.1` covered by
        // what is in front, the downsample's blur none.
        struct Both(f32, f32);
        impl SceneTextures for Both {
            fn sample(&self, slot: usize, _: [f32; 2], _: [f32; 2], _: [f32; 2]) -> [f32; 4] {
                match slot {
                    7 => [1.0; 4],
                    5 => [0.5, 0.5, 0.5, self.1],
                    4 => [0.0; 4],
                    _ => crate::scene::pack_depth(1.0 - self.0 / 100.0),
                }
            }
        }
        let u = lens(30.0, 5.0, 6.0);
        assert_eq!(shade_dof(&frame, &u, [0.0; 2], &Both(30.0, 0.0)), [1.0; 4]);
        let out = shade_dof(&frame, &u, [0.0; 2], &Both(80.0, 0.0));
        assert!((out[0] - 0.5).abs() < 1e-6 && out[3] == 1.0, "{out:?}");
        let out = shade_dof(&frame, &u, [0.0; 2], &Both(30.0, 0.5));
        assert!((out[0] - 0.75).abs() < 1e-6, "{out:?}");
    }

    /// A view's depth in slot 6 of a floor at `floor` with a box at `near`
    /// over the middle third across, its edges `step` texels of 64 apart;
    /// the picture grey.
    struct Stage {
        floor: f32,
        near: f32,
        tilt: f32,
    }

    impl SceneTextures for Stage {
        fn sample(&self, slot: usize, uv: [f32; 2], _: [f32; 2], _: [f32; 2]) -> [f32; 4] {
            match slot {
                7 => [0.5, 0.5, 0.5, 1.0],
                _ => {
                    let on_box = (1.0 / 3.0..2.0 / 3.0).contains(&uv[0]);
                    let z = if on_box {
                        self.near
                    } else {
                        // A turned plane: affine across the target.
                        self.floor + self.tilt * (uv[0] + 2.0 * uv[1])
                    };
                    crate::scene::pack_depth(1.0 - z)
                }
            }
        }
    }

    fn lines(width: f32, crease: f32) -> OutlineUniforms {
        OutlineUniforms {
            texel: [1.0 / 64.0, 1.0 / 64.0, 1.0, 1.0],
            params: [width, 0.05, crease, 0.0],
            color: [0.0, 0.0, 0.0, 1.0],
            ..OutlineUniforms::default()
        }
    }

    /// A highlighted box over `x` in `[0.4, 0.6)` at clip depth 0.4 in the
    /// mask (slot 4); the view's depth (slot 6) the box's, or a nearer
    /// cover's (0.6) over `y` past 0.5 when `covered`; the picture gray.
    struct Masked {
        covered: bool,
    }

    impl SceneTextures for Masked {
        fn sample(&self, slot: usize, uv: [f32; 2], _: [f32; 2], _: [f32; 2]) -> [f32; 4] {
            let on = (0.4..0.6).contains(&uv[0]);
            let z = match slot {
                7 => return [0.5, 0.5, 0.5, 1.0],
                4 if on => 0.4,
                4 => 0.0,
                _ if self.covered && uv[1] > 0.5 => 0.6,
                _ if on => 0.4,
                _ => 0.0,
            };
            crate::scene::pack_depth(1.0 - z)
        }
    }

    #[test]
    fn a_highlight_rings_its_mask_from_outside_faintly_where_covered() {
        let u = OutlineUniforms {
            texel: [1.0 / 64.0, 1.0 / 64.0, 1.0, 1.0],
            highlight: [2.0, 0.25, 0.0, 0.0],
            highlight_color: [1.0, 0.0, 0.0, 1.0],
            highlight_rect: [0.0, 0.0, 1.0, 1.0],
            ..OutlineUniforms::default()
        };
        let x = |px: f32| (px + 0.5) / 64.0 * 2.0 - 1.0;
        let seen = Masked { covered: false };
        // The box spans texels 25.6 to 38.4: just outside it, red; inside
        // it and far from it, the picture.
        assert_eq!(
            shade_outline(&u, [x(24.0), 0.5], &seen),
            [1.0, 0.0, 0.0, 1.0]
        );
        assert_eq!(
            shade_outline(&u, [x(39.0), 0.5], &seen),
            [1.0, 0.0, 0.0, 1.0]
        );
        assert_eq!(shade_outline(&u, [x(30.0), 0.5], &seen)[1], 0.5);
        assert_eq!(shade_outline(&u, [x(10.0), 0.5], &seen)[1], 0.5);
        // Covered, a quarter of the line.
        let covered = Masked { covered: true };
        let c = shade_outline(&u, [x(24.0), -0.5], &covered);
        assert!((c[0] - (0.5 * 0.75 + 0.25)).abs() < 1e-6, "{c:?}");
        // Outside its box, nothing.
        let boxed = OutlineUniforms {
            highlight_rect: [0.45, 0.0, 1.0, 1.0],
            ..u
        };
        assert_eq!(shade_outline(&boxed, [x(24.0), 0.5], &seen)[0], 0.5);
        // Off, nothing.
        let off = OutlineUniforms {
            highlight: [0.0; 4],
            ..u
        };
        assert_eq!(shade_outline(&off, [x(24.0), 0.5], &seen)[0], 0.5);
    }

    #[test]
    fn an_outline_lies_on_the_near_side_of_a_silhouette_and_never_on_a_plane() {
        let stage = Stage {
            floor: 0.1,
            near: 0.4,
            tilt: 0.05,
        };
        let u = lines(1.5, 0.02);
        let x = |px: f32| (px + 0.5) / 64.0 * 2.0 - 1.0;
        // Just inside the box's left edge (texel 21.3): black.
        assert_eq!(shade_outline(&u, [x(22.0), 0.0], &stage)[0], 0.0);
        // Just outside it, on the farther floor: none.
        assert_eq!(shade_outline(&u, [x(20.0), 0.0], &stage)[0], 0.5);
        // The middle of the box, and the turned floor away from it: none.
        assert_eq!(shade_outline(&u, [x(32.0), 0.0], &stage)[0], 0.5);
        assert_eq!(shade_outline(&u, [x(8.0), 0.3], &stage)[0], 0.5);
        // Where nothing was drawn, none.
        let sky = Stage {
            floor: 0.0,
            near: 0.0,
            tilt: 0.0,
        };
        assert_eq!(shade_outline(&u, [x(22.0), 0.0], &sky)[0], 0.5);
    }

    #[test]
    fn a_crease_outlines_where_the_depth_bends() {
        // A ridge: the depth rising to the middle and falling past it.
        struct Ridge;
        impl SceneTextures for Ridge {
            fn sample(&self, slot: usize, uv: [f32; 2], _: [f32; 2], _: [f32; 2]) -> [f32; 4] {
                match slot {
                    7 => [1.0; 4],
                    _ => crate::scene::pack_depth(1.0 - (0.5 - (uv[0] - 0.5).abs() * 0.6)),
                }
            }
        }
        let ridge = [0.5 / 64.0 * 2.0, 0.0];
        assert_eq!(shade_outline(&lines(1.0, 0.0), ridge, &Ridge)[0], 1.0);
        assert!(shade_outline(&lines(1.0, 0.01), ridge, &Ridge)[0] < 0.1);
        assert_eq!(shade_outline(&lines(1.0, 0.01), [0.5, 0.0], &Ridge)[0], 1.0);
    }

    /// A white bar across `x` in `[0.45, 0.55)` on black, nearer than the
    /// floor behind it (clip depth 0.4 against 0.2); the motion target
    /// holds a half float displacement `bar` on the bar, none elsewhere,
    /// and the tiles (slot 5) hold `tiles`.
    struct Bar {
        bar: [f32; 2],
        tiles: [f32; 2],
    }

    impl Bar {
        fn on(uv: [f32; 2]) -> bool {
            (0.45..0.55).contains(&uv[0])
        }
    }

    impl SceneTextures for Bar {
        fn sample(&self, slot: usize, uv: [f32; 2], _: [f32; 2], _: [f32; 2]) -> [f32; 4] {
            let on = Bar::on(uv);
            match slot {
                7 if on => [1.0; 4],
                7 => [0.0, 0.0, 0.0, 1.0],
                4 if on => [self.bar[0], self.bar[1], 0.0, 1.0],
                4 => [0.0; 4],
                5 => [self.tiles[0], self.tiles[1], 0.0, 1.0],
                _ => crate::scene::pack_depth(1.0 - if on { 0.4 } else { 0.2 }),
            }
        }
    }

    /// The streaks the pre-pass draws over `inner` (slot 6), the rest of
    /// it as it is.
    struct Streaks<'a, T> {
        m: &'a MotionBlurUniforms,
        inner: &'a T,
    }

    impl<T: SceneTextures> SceneTextures for Streaks<'_, T> {
        fn sample(&self, slot: usize, uv: [f32; 2], dx: [f32; 2], dy: [f32; 2]) -> [f32; 4] {
            match slot {
                6 => shade_motion_streak(self.m, ndc_of(uv), self.inner),
                _ => self.inner.sample(slot, uv, dx, dy),
            }
        }
    }

    #[test]
    fn a_packed_streak_holds_its_streak_and_depth() {
        for (v, z) in [
            ([0.0, 0.0], 0.0),
            ([3.0, -12.0], 0.4),
            ([-16.0, 16.0], 0.002),
        ] {
            let (w, y) = read_streak(streak_texel(v, z, false, 16.0), false, 16.0);
            assert!((w[0] - v[0]).abs() <= 16.0 / 127.0 && (w[1] - v[1]).abs() <= 16.0 / 127.0);
            assert!((y - z).abs() <= z * 0.001 + 1e-9, "{y} of {z}");
        }
        assert_eq!(
            read_streak(streak_texel([0.0; 2], 0.3, false, 9.0), false, 9.0).0,
            [0.0; 2]
        );
        assert_eq!(
            read_streak(streak_texel([1.5, 2.0], 0.3, true, 9.0), true, 9.0),
            ([1.5, 2.0], 0.3)
        );
    }

    /// The blur's block over a 64-texel square picture in tiles of 8, a
    /// whole fill's motion a streak, the frame before `prev_x` aside.
    fn blurring(prev_x: f32) -> MotionBlurUniforms {
        let mut identity = [0.0; 16];
        for i in 0..4 {
            identity[i * 5] = 1.0;
        }
        let mut prev = identity;
        prev[12] = prev_x;
        MotionBlurUniforms {
            inv_view_proj: identity,
            prev_view_proj: prev,
            texel: [1.0 / 64.0, 1.0 / 64.0, 63.5 / 64.0, 63.5 / 64.0],
            params: [1.0, 16.0, 1.0, 8.0],
            tile: [1.0 / 8.0, 1.0 / 8.0, 7.5 / 8.0, 7.5 / 8.0],
        }
    }

    #[test]
    fn a_tile_holds_its_longest_streak_and_its_neighbourhood_the_longest_about_it() {
        let u = blurring(0.0);
        // The bar moved eight texels right: a half streak of four.
        let bar = Bar {
            bar: [8.0 / 64.0, 0.0],
            tiles: [0.0; 2],
        };
        let x = |tile: f32| (tile + 0.5) / 8.0 * 2.0 - 1.0;
        let on = shade_motion_tile(&u, [x(3.0), 0.0], &Streaks { m: &u, inner: &bar });
        assert!((on[0] - 4.0 / 64.0).abs() < 1e-6 && on[1] == 0.0, "{on:?}");
        let off = shade_motion_tile(&u, [x(0.0), 0.0], &Streaks { m: &u, inner: &bar });
        assert_eq!(off, [0.0, 0.0, 0.0, 1.0]);
        // The view panned: the floor streaks too, at most sixteen texels.
        let panning = blurring(-1.0);
        let pan = shade_motion_tile(
            &panning,
            [x(0.0), 0.0],
            &Streaks {
                m: &panning,
                inner: &bar,
            },
        );
        assert!((pan[0] - 16.0 / 64.0).abs() < 1e-6, "{pan:?}");
        // A neighbourhood takes the longest of the tiles about it.
        struct Tiles;
        impl SceneTextures for Tiles {
            fn sample(&self, _: usize, uv: [f32; 2], _: [f32; 2], _: [f32; 2]) -> [f32; 4] {
                let v = if (0.25..0.375).contains(&uv[0]) {
                    0.1
                } else {
                    0.01
                };
                [v, -v, 0.0, 1.0]
            }
        }
        let near = shade_motion_near(&u, [x(3.0), 0.0], &Tiles);
        assert_eq!(near, [0.1, -0.1, 0.0, 1.0]);
        let far = shade_motion_near(&u, [x(5.0), 0.0], &Tiles);
        assert_eq!(far, [0.01, -0.01, 0.0, 1.0]);
    }

    #[test]
    fn a_moving_bar_streaks_over_what_is_behind_it_and_stills_stay_sharp() {
        let u = blurring(0.0);
        let x = |px: f32| (px + 0.5) / 64.0 * 2.0 - 1.0;
        // No streak in the tiles: the picture as it is.
        let still = Bar {
            bar: [0.0; 2],
            tiles: [0.0; 2],
        };
        assert_eq!(
            shade_motion_blur(
                &u,
                [x(26.0), 0.0],
                &Streaks {
                    m: &u,
                    inner: &still
                }
            )[0],
            0.0
        );
        assert_eq!(
            shade_motion_blur(
                &u,
                [x(30.0), 0.0],
                &Streaks {
                    m: &u,
                    inner: &still
                }
            )[0],
            1.0
        );
        // The bar (texels 28.8 to 35.2) moved twelve texels right: its
        // light spreads onto the still floor beside it, less the farther,
        // and its own middle grays as the floor shows through its streak.
        let moving = Bar {
            bar: [12.0 / 64.0, 0.0],
            tiles: [6.0 / 64.0, 0.0],
        };
        let beside = shade_motion_blur(
            &u,
            [x(26.0), 0.0],
            &Streaks {
                m: &u,
                inner: &moving,
            },
        )[0];
        let farther = shade_motion_blur(
            &u,
            [x(24.0), 0.0],
            &Streaks {
                m: &u,
                inner: &moving,
            },
        )[0];
        let middle = shade_motion_blur(
            &u,
            [x(32.0), 0.0],
            &Streaks {
                m: &u,
                inner: &moving,
            },
        )[0];
        assert!(beside > 0.1 && farther < beside, "{beside} {farther}");
        assert!(middle < 0.95 && middle > 0.4, "{middle}");
        // Past the streak's reach, the floor as it is.
        assert_eq!(
            shade_motion_blur(
                &u,
                [x(16.0), 0.0],
                &Streaks {
                    m: &u,
                    inner: &moving
                }
            )[0],
            0.0
        );
        // A moving floor behind a still bar never streaks over the bar.
        let floor = Bar {
            bar: [0.0; 2],
            tiles: [6.0 / 64.0, 0.0],
        };
        let mut panned = blurring(-12.0 / 32.0);
        panned.params[1] = 6.0;
        // The bar's streak in the view before: none, the motion target
        // holds its texels as still.
        let on_bar = shade_motion_blur(
            &panned,
            [x(32.0), 0.0],
            &Streaks {
                m: &panned,
                inner: &floor,
            },
        )[0];
        assert!(on_bar > 0.99, "{on_bar}");
    }
}
