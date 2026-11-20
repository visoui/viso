//! Glass as the CPU raster draws it: over a copy of the picture under it,
//! which it refracts by its index and thickness, blurs by its roughness and
//! tints by its base color along the path through it; with the sun's and
//! the point and spot lights' highlights and the environment's reflection
//! over it by Fresnel. Every backend's programs compute these expressions,
//! in the same order.

use core::f32::consts::PI;

use super::post::{light_reach, sun_reach};
use super::shade::{
    cluster_entry, cluster_span, env_atlas_uv, env_brdf, env_direction_uv, faces_away, fog_amount,
    ggx, light_texel, rect_lit, sh_irradiance, smith, tonemap, unpack_depth, untonemap,
};
use super::{
    ENV_LEVELS, FrameUniforms, MATERIAL_DOUBLE_SIDED, MATERIAL_FLOW, MATERIAL_NORMAL_MAP,
    MATERIAL_UNMAPPED, MaterialUniforms, MeshFragment, SceneTextures, add, cluster_of, cross, dot,
    length, normalize, scale, sub,
};
use crate::scene::shade::PAST_WHITE;

/// The texture slot of the picture under the glass.
const BEHIND_SLOT: usize = 7;

/// The texture slot of the view's depth the glass reads.
const DEPTH_SLOT: usize = 9;

/// How many taps a rough pane's blur takes at the finer of the two levels
/// it reads, on a golden-angle spiral (half as many at the coarser).
const BLUR_TAPS: usize = 8;

/// How wide the blur of a fully rough pane is, in pixels.
const BLUR_PIXELS: f32 = 32.0;

/// The texture slot of the blurred levels of the picture under the glass
/// ([`blur_atlas_size`]): the occlusion map's, which glass does not read.
const BLUR_SLOT: usize = 3;

/// The levels of the picture under the glass its blur reads past the
/// picture itself: a half, a quarter, an eighth and a sixteenth of its size.
pub const BLUR_LEVELS: usize = 4;

/// How shallow flowing water foams, in world units.
const FOAM_DEPTH: f32 = 0.35;

/// The steps the march for the screen's reflection on glass takes.
const REFLECT_STEPS: usize = 16;

/// How far a view through water is taken at most, in world units: where
/// nothing lies under it.
const WATER_REACH: f32 = 1000.0;

/// The picture under the glass at clip-space `ndc`, as it is (slot 7).
pub fn shade_behind(ndc: [f32; 2], tex: &dyn SceneTextures) -> [f32; 4] {
    let uv = [ndc[0] * 0.5 + 0.5, 0.5 - ndc[1] * 0.5];
    tex.sample(BEHIND_SLOT, uv, [0.0; 2], [0.0; 2])
}

/// Whether glass of `roughness` (its material's, before its map) blurs
/// what lies under it at all, so reads the blurred levels.
pub fn glass_blurs(roughness: f32) -> bool {
    roughness * roughness * BLUR_PIXELS >= 0.75
}

/// The texels across and down of the atlas of the blurred levels of a
/// picture `size` texels across and down: the half-size level, the others
/// side by side under it.
pub fn blur_atlas_size(size: [u32; 2]) -> [u32; 2] {
    [size[0].div_ceil(2), (size[1] * 3).div_ceil(4)]
}

/// Where level `k` (1 to [`BLUR_LEVELS`]) of a picture `size` texels
/// across and down (as floats) lies in the blur atlas, in its texels: its
/// corner and its extent.
fn blur_rect(k: usize, size: [f32; 2]) -> ([f32; 2], [f32; 2]) {
    let (w, h) = (size[0], size[1]);
    match k {
        1 => ([0.0, 0.0], [w * 0.5, h * 0.5]),
        2 => ([0.0, h * 0.5], [w * 0.25, h * 0.25]),
        3 => ([w * 0.25, h * 0.5], [w * 0.125, h * 0.125]),
        _ => ([w * 0.375, h * 0.5], [w * 0.0625, h * 0.0625]),
    }
}

/// The blur atlas's coordinates of picture coordinates `p` at level `k`,
/// within its texels there, for a picture of texel `texel`.
fn blur_uv(p: [f32; 2], k: usize, texel: [f32; 2]) -> [f32; 2] {
    let size = [1.0 / texel[0], 1.0 / texel[1]];
    let atlas = [(size[0] * 0.5).ceil(), (size[1] * 0.75).ceil()];
    let (corner, extent) = blur_rect(k, size);
    core::array::from_fn(|i| {
        let lo = (corner[i] + 0.5) / atlas[i];
        let hi = (corner[i] + extent[i] - 0.5).max(corner[i] + 0.5) / atlas[i];
        (corner[i] / atlas[i] + p[i] * (extent[i] / atlas[i])).clamp(lo, hi)
    })
}

/// The blur atlas at clip-space `ndc` of it: each level's place holding
/// that level, brought down from the half-size level in slot 7 (drawn
/// beforehand from the picture under the glass) by a box of its texels,
/// one, four or sixteen bilinear taps of two by two; nothing outside the
/// levels. The frame's texel is the picture's.
pub fn shade_behind_blur(
    frame: &FrameUniforms,
    ndc: [f32; 2],
    tex: &dyn SceneTextures,
) -> [f32; 4] {
    let texel = [frame.occlusion[1], frame.occlusion[2]];
    let size = [1.0 / texel[0], 1.0 / texel[1]];
    let atlas = [(size[0] * 0.5).ceil(), (size[1] * 0.75).ceil()];
    let uv = [ndc[0] * 0.5 + 0.5, 0.5 - ndc[1] * 0.5];
    let a = [uv[0] * atlas[0], uv[1] * atlas[1]];
    let k = if a[1] < size[1] * 0.5 {
        1
    } else if a[0] < size[0] * 0.25 {
        2
    } else if a[0] < size[0] * 0.375 {
        3
    } else {
        4
    };
    let (corner, extent) = blur_rect(k, size);
    let p = [
        (a[0] - corner[0]) / extent[0],
        (a[1] - corner[1]) / extent[1],
    ];
    if p[0] > 1.0 || p[1] > 1.0 {
        return [0.0; 4];
    }
    // The half-size level's texel, and the taps across a side.
    let half = [
        1.0 / (size[0] * 0.5).floor().max(1.0),
        1.0 / (size[1] * 0.5).floor().max(1.0),
    ];
    let n = [1usize, 1, 2, 4][k - 1];
    let mut sum = [0.0f32; 4];
    for j in 0..n {
        for i in 0..n {
            let o = [
                (2 * i) as f32 - (n - 1) as f32,
                (2 * j) as f32 - (n - 1) as f32,
            ];
            let c = tex.sample(
                BEHIND_SLOT,
                [p[0] + o[0] * half[0], p[1] + o[1] * half[1]],
                [0.0; 2],
                [0.0; 2],
            );
            for (s, c) in sum.iter_mut().zip(c) {
                *s += c;
            }
        }
    }
    let w = 1.0 / (n * n) as f32;
    sum.map(|s| s * w)
}

/// What lies under the glass about picture coordinates `uv` blurred on a
/// disc `radius` pixels wide, at level `k` of the blur (`0` the picture
/// itself, slot 7; past it the blur atlas, slot 3), in `taps` taps on a
/// golden-angle spiral turned by `turn`.
fn blurred_at(
    tex: &dyn SceneTextures,
    uv: [f32; 2],
    radius: f32,
    (k, taps, turn): (usize, usize, f32),
    texel: [f32; 2],
) -> [f32; 3] {
    let mut seen = [0.0f32; 3];
    for i in 0..taps {
        let r = ((i as f32 + 0.5) / taps as f32).sqrt() * radius;
        let a = i as f32 * 2.399_963 + turn;
        let at = [
            uv[0] + a.cos() * r * texel[0],
            uv[1] + a.sin() * r * texel[1],
        ];
        let c = if k == 0 {
            tex.sample(BEHIND_SLOT, at, [0.0; 2], [0.0; 2])
        } else {
            tex.sample(BLUR_SLOT, blur_uv(at, k, texel), [0.0; 2], [0.0; 2])
        };
        for (s, c) in seen.iter_mut().zip(c) {
            *s += c / taps as f32;
        }
    }
    seen
}

#[inline]
fn scale2(a: [f32; 2], k: f32) -> [f32; 2] {
    [a[0] * k, a[1] * k]
}

/// The view's depth (`z`, reversed) at the texel holding `uv`, its texel
/// `texel` across and down.
#[inline]
pub(super) fn depth_at(tex: &dyn SceneTextures, uv: [f32; 2], texel: [f32; 2]) -> f32 {
    let at = [
        ((uv[0] / texel[0]).floor() + 0.5) * texel[0],
        ((uv[1] / texel[1]).floor() + 0.5) * texel[1],
    ];
    1.0 - unpack_depth(tex.sample(DEPTH_SLOT, at, [0.0; 2], [0.0; 2]))
}

/// The color of glass fragment `f` in `material`, opaque over the copy of
/// the picture under it; `None` where the view's depth holds something
/// nearer.
///
/// The ray from the eye bends into the glass by its index of refraction and
/// leaves it `thickness` along the bent way; the picture is read where that
/// point lies on screen, or straight behind where something nearer than the
/// glass lies there, in taps on a disc as wide as the roughness squared
/// asks. It is tinted by the base color once per unit of the path through
/// a pane of the glass's normal and passes as much as the glass transmits
/// less what Fresnel reflects. Over it: the sun's highlight (one tap of the
/// shadow atlas, slot 6), the environment's reflection prefiltered for the
/// roughness, and the light the untransmitted share diffuses; exposed and
/// fogged, while what lies behind is fogged already.
///
/// Flowing water ([`MATERIAL_FLOW`]) takes its normal from its ripples'
/// map slid along the flow, is tinted once per world unit of water the
/// view passes through to what lies under it (from the view's depth there)
/// rather than along a pane's slant, bends no farther than it is deep,
/// scatters its deep color where it does not let the light through, and
/// foams where it is shallow.
pub fn shade_glass(
    frame: &FrameUniforms,
    material: &MaterialUniforms,
    f: &MeshFragment,
    tex: &dyn SceneTextures,
) -> Option<[f32; 4]> {
    let texel = [frame.occlusion[1], frame.occlusion[2]];
    let here = [f.pixel[0] * texel[0], f.pixel[1] * texel[1]];
    let clip = frame.clip(f.world);
    let z = clip[2] / clip[3].max(1e-9);
    if depth_at(tex, here, texel) > z + 1e-7 {
        return None;
    }
    let eye = [frame.camera[0], frame.camera[1], frame.camera[2]];
    let bits = material.flags();
    // A skinned mesh's fragment on the back of its triangle, one-sided.
    if f.face_test && bits & MATERIAL_DOUBLE_SIDED == 0 && faces_away(f, eye) {
        return None;
    }
    let to_eye = sub(eye, f.world);
    let dist = length(to_eye).max(1e-6);
    let v = scale(to_eye, 1.0 / dist);
    let n_geom = normalize(f.normal);
    let side = if bits & MATERIAL_DOUBLE_SIDED != 0 && dot(n_geom, v) < 0.0 {
        -1.0
    } else {
        1.0
    };
    let mut n = scale(n_geom, side);
    let sample = |slot: usize| {
        if bits & (MATERIAL_UNMAPPED << slot) != 0 {
            return [1.0; 4];
        }
        let (uv, dx, dy) = f.uv_of(material, slot);
        tex.sample(slot, uv, dx, dy)
    };
    let tint_a = f.color[3];
    if tint_a <= 0.0 {
        return None;
    }
    let texel0 = sample(0);
    let base: [f32; 3] = core::array::from_fn(|i| {
        texel0[i] * material.base_color[i] * f.vertex_color[i] * (f.color[i] / tint_a)
    });
    let params = material.params;
    let flowing = bits & MATERIAL_FLOW != 0;
    // Flowing water: how far the view goes through it to what lies under
    // it, from the view's depth there along the ray from the eye.
    let mut under = 0.0f32;
    if flowing {
        let held = depth_at(tex, here, texel);
        let ce = frame.clip(eye);
        let ahead = frame.clip(sub(eye, v));
        let vd: [f32; 4] = core::array::from_fn(|i| ahead[i] - ce[i]);
        let den = vd[2] - held * vd[3];
        // Nothing there (the far plane, reversed): as far as water reaches.
        let t = if held > 1e-7 && den.abs() > 1e-12 {
            (held * ce[3] - ce[2]) / den
        } else {
            WATER_REACH
        };
        under = (t - dist).clamp(0.0, WATER_REACH);
    }
    // Its normal: the material's map, or flowing water's ripples, each
    // read where the flow has slid it, half a cycle apart, the one about
    // to restart faded out; their height the foam's grain.
    let mut tn = None;
    let mut grain = 0.0;
    if flowing {
        let [fw, fx] = material.flow;
        let flow = if bits & (MATERIAL_UNMAPPED << 4) != 0 {
            [1.0, 0.0]
        } else {
            let m = tex.sample(4, f.uv, f.uv_dx, f.uv_dy);
            [m[0] * 2.0 - 1.0, m[1] * 2.0 - 1.0]
        };
        let t0 = frame.wind[1][2];
        let t1 = (t0 + 0.5).fract();
        let w0 = 1.0 - (2.0 * t0 - 1.0).abs();
        let ru = [f.uv[0] * fx[0], f.uv[1] * fx[0]];
        let (dx, dy) = (scale2(f.uv_dx, fx[0]), scale2(f.uv_dy, fx[0]));
        let read = |t: f32| {
            let o = (t - 0.5) * fw[3] * fx[0];
            tex.sample(2, [ru[0] - flow[0] * o, ru[1] - flow[1] * o], dx, dy)
        };
        let (m0, m1) = (read(t0), read(t1));
        let m: [f32; 4] = core::array::from_fn(|i| m0[i] * w0 + m1[i] * (1.0 - w0));
        tn = Some([
            (m[0] * 2.0 - 1.0) * params[2],
            (m[1] * 2.0 - 1.0) * params[2],
            m[2] * 2.0 - 1.0,
        ]);
        grain = m[3];
    } else if bits & MATERIAL_NORMAL_MAP != 0 {
        let m = sample(2);
        tn = Some([
            (m[0] * 2.0 - 1.0) * params[2],
            (m[1] * 2.0 - 1.0) * params[2],
            m[2] * 2.0 - 1.0,
        ]);
    }
    if let Some(tn) = tn {
        let t = scale([f.tangent[0], f.tangent[1], f.tangent[2]], side);
        let t = sub(t, scale(n, dot(n, t)));
        let tl = length(t);
        if tl > 1e-6 {
            let t = scale(t, 1.0 / tl);
            let b = scale(cross(n, t), f.tangent[3] * side);
            n = normalize(add(add(scale(t, tn[0]), scale(b, tn[1])), scale(n, tn[2])));
        }
    }
    let mr = sample(1);
    let roughness = (params[1] * mr[1]).clamp(0.045, 1.0);
    let [transmission, ior, thickness, _] = material.glass;
    let transmission = transmission.clamp(0.0, 1.0);
    let ior = ior.max(1.0);
    let r0 = (ior - 1.0) / (ior + 1.0);
    let f0 = r0 * r0;
    let nv = dot(n, v).max(1e-4);

    // The way the ray bends into the glass, and where it leaves it.
    let eta = 1.0 / ior;
    let k = (1.0 - eta * eta * (1.0 - nv * nv)).max(0.0);
    let bent = add(scale(v, -eta), scale(n, eta * nv - k.sqrt()));
    let through_cos = (-dot(bent, n)).max(0.2);
    let mut uv = here;
    // Water bends what lies under it no farther than it is deep.
    let thickness = if flowing {
        thickness.min(under)
    } else {
        thickness
    };
    if thickness > 0.0 {
        let q = frame.clip(add(f.world, scale(bent, thickness)));
        if q[3] > 1e-6 {
            let bent_uv = [q[0] / q[3] * 0.5 + 0.5, 0.5 - q[1] / q[3] * 0.5];
            // Only what lies behind the glass shows through it.
            if depth_at(tex, bent_uv, texel) <= z {
                uv = bent_uv;
            }
        }
    }
    // What lies there, blurred on a disc by the roughness.
    let radius = roughness * roughness * BLUR_PIXELS;
    let mut seen = if radius < 0.75 {
        let c = tex.sample(BEHIND_SLOT, uv, [0.0; 2], [0.0; 2]);
        [c[0], c[1], c[2]]
    } else {
        // The level whose texels the disc spans two of, and the next,
        // mixed between.
        let level = (radius * 0.5).max(1.0).log2().min(BLUR_LEVELS as f32);
        let k = level.floor() as usize;
        let lo = blurred_at(tex, uv, radius, (k, BLUR_TAPS, 0.0), texel);
        let w = level - k as f32;
        if k < BLUR_LEVELS && w > 0.0 {
            // The next level, its texels twice as wide, takes half the
            // taps.
            let hi = blurred_at(tex, uv, radius, (k + 1, BLUR_TAPS / 2, 1.2), texel);
            core::array::from_fn(|i| lo[i] + (hi[i] - lo[i]) * w)
        } else {
            lo
        }
    };
    let hdr = frame.past_white();
    if !hdr {
        seen = untonemap(seen);
    }
    let fresnel_v = f0 + (1.0 - f0) * (1.0 - nv).powf(5.0);
    // A pane's tint along its slant; water's per unit of it the view
    // passes through.
    let path = if flowing { under } else { 1.0 / through_cos };
    let through: [f32; 3] = core::array::from_fn(|i| base[i].max(1e-4).powf(path));
    let foam = if flowing {
        let shallow = (1.0 - under / FOAM_DEPTH).clamp(0.0, 1.0);
        ((shallow + grain - 1.0) * 2.0 * material.flow[1][1]).clamp(0.0, 1.0)
    } else {
        0.0
    };
    let passed: [f32; 3] = core::array::from_fn(|i| {
        seen[i] * through[i] * (transmission * (1.0 - fresnel_v) * (1.0 - foam))
    });

    // Its own light: the sun's highlight and what the rest diffuses, the
    // environment's reflection and diffuse light.
    let albedo = scale(base, 1.0 - transmission);
    let alpha = roughness * roughness;
    let a2 = alpha * alpha;
    let l = [frame.light_dir[0], frame.light_dir[1], frame.light_dir[2]];
    let mut own = [0.0f32; 3];
    let nl = dot(n, l).max(0.0);
    let shadow = if frame.light_dir[3] > 0.0 && (nl > 0.0 || flowing) {
        sun_reach(frame, f.world, tex, 6)
    } else {
        0.0
    };
    if frame.light_dir[3] > 0.0 && nl > 0.0 {
        let h = normalize(add(l, v));
        let nh = dot(n, h).max(0.0);
        let vh = dot(v, h).max(0.0);
        let fresnel = f0 + (1.0 - f0) * (1.0 - vh).powf(5.0);
        let spec = ggx(nh, a2) * smith(nv, nl, a2) * PI;
        let e = frame.light_dir[3] * nl * shadow;
        for i in 0..3 {
            own[i] = (fresnel * spec + (1.0 - fresnel) * albedo[i]) * frame.light_color[i] * e;
        }
    }
    // The point, spot and rectangle lights the cluster it is in lists, as
    // the sun is: each falling off to nothing at its range, a spot's across
    // its cone's edge, a rectangle's as a mesh takes it; a casting light's
    // shadow one texel of its view.
    let (first, listed) = if frame.light_params[0] > 0.0 {
        cluster_span(frame, cluster_of(frame, f.world), tex)
    } else {
        (0, 0)
    };
    for e in first..first + listed {
        let light = cluster_entry(frame, e, tex);
        let lp = light_texel(frame, light, 0, tex);
        let to = sub([lp[0], lp[1], lp[2]], f.world);
        let d2 = dot(to, to).max(0.0001);
        if d2 >= lp[3] * lp[3] || dot(n, to) <= 0.0 {
            continue;
        }
        let lc = light_texel(frame, light, 1, tex);
        if lc[3] < -2.5 {
            let ea = light_texel(frame, light, 2, tex);
            let eb = light_texel(frame, light, 3, tex);
            let lit = rect_lit(
                (f.world, n, v),
                (
                    [lp[0], lp[1], lp[2]],
                    lp[3],
                    [ea[0], ea[1], ea[2]],
                    [eb[0], eb[1], eb[2]],
                ),
                ([f0; 3], 1.0, albedo, a2, nv),
            );
            for i in 0..3 {
                own[i] += lit[i] * lc[i];
            }
            continue;
        }
        let ld = if lc[3] > -1.5 {
            light_texel(frame, light, 2, tex)
        } else {
            [0.0; 4]
        };
        let ll = scale(to, 1.0 / d2.sqrt());
        let q = d2 / (lp[3] * lp[3]);
        let window = (1.0 - q * q).clamp(0.0, 1.0);
        let falloff = window * window / d2.max(0.01);
        let mut cone = 1.0;
        if lc[3] > -1.5 {
            let t = ((0.0 - dot(ll, [ld[0], ld[1], ld[2]]) - lc[3]) / (ld[3] - lc[3]).max(0.0001))
                .clamp(0.0, 1.0);
            cone = t * t;
        }
        let lnl = dot(n, ll).max(0.0);
        // A casting light through its shadow view: one texel's comparison.
        let falloff = if lp[3] < 0.0 && falloff * cone > 0.0 && lnl > 0.0 {
            falloff * light_reach(frame, light, [lp[0], lp[1], lp[2]], f.world, tex, 6)
        } else {
            falloff
        };
        if falloff * cone > 0.0 && lnl > 0.0 {
            let h = normalize(add(ll, v));
            let nh = dot(n, h).max(0.0);
            let vh = dot(v, h).max(0.0);
            let fresnel = f0 + (1.0 - f0) * (1.0 - vh).powf(5.0);
            let spec = ggx(nh, a2) * smith(nv, lnl, a2) * PI;
            let e = lnl * falloff * cone;
            for i in 0..3 {
                own[i] += (fresnel * spec + (1.0 - fresnel) * albedo[i]) * lc[i] * e;
            }
        }
    }
    let ambient = frame.ambient;
    let r = sub(scale(n, 2.0 * dot(n, v)), v);
    let ab = env_brdf(roughness, nv);
    let weight = f0 * ab[0] + ab[1];
    let mut reflected = [0.0f32; 3];
    if ambient[1] > 0.0 {
        let lod = roughness * (ENV_LEVELS - 1) as f32;
        let dir = env_direction_uv(r);
        let k0 = lod.floor();
        let k1 = (k0 + 1.0).min((ENV_LEVELS - 1) as f32);
        let e0 = tex.sample(5, env_atlas_uv(dir, k0), [0.0; 2], [0.0; 2]);
        let e1 = tex.sample(5, env_atlas_uv(dir, k1), [0.0; 2], [0.0; 2]);
        for i in 0..3 {
            reflected[i] = (e0[i] + (e1[i] - e0[i]) * (lod - k0)) * weight * ambient[1];
        }
    }
    // The screen's reflection: a march along the mirrored ray through the
    // view's depth, what it crosses taken from the picture behind the
    // glass (its exposure and curve undone), in place of the environment's
    // as far as it is trusted, faded into it as the glass roughens.
    let rf = frame.reflect;
    if rf[0] > 0.0 && rf[3] > 0.0 && roughness < rf[2] {
        // Steps growing with the square of their count: fine near the
        // glass, where what it mirrors is sharpest.
        let reach = rf[3];
        let jitter = {
            let a = 0.067_110_56 * f.pixel[0] + 0.005_837_15 * f.pixel[1];
            let b = 52.982_918 * (a - a.floor());
            b - b.floor()
        };
        let (mut prev, mut trust, mut found) = (z, 0.0f32, [0.0f32; 3]);
        for k in 0..REFLECT_STEPS {
            let along = (k as f32 + jitter) / REFLECT_STEPS as f32;
            let sp = add(f.world, scale(r, reach * along * along));
            let sq = frame.clip(sp);
            if sq[3] <= 1e-6 {
                break;
            }
            let suv = [sq[0] / sq[3] * 0.5 + 0.5, 0.5 - sq[1] / sq[3] * 0.5];
            if suv[0] < 0.0 || suv[1] < 0.0 || suv[0] > 1.0 || suv[1] > 1.0 {
                break;
            }
            let sz = sq[2] / sq[3];
            let held = depth_at(tex, suv, texel);
            if sz < held && held - sz <= 2.0 * (prev - sz) + 1e-7 {
                let edge = suv[0].min(1.0 - suv[0]).min(suv[1].min(1.0 - suv[1]));
                trust = (edge * 10.0).clamp(0.0, 1.0) * (1.0 - along * along);
                let c = tex.sample(BEHIND_SLOT, suv, [0.0; 2], [0.0; 2]);
                let c = [c[0], c[1], c[2]];
                let lit = if ambient[3] > 0.5 { c } else { untonemap(c) };
                found = lit.map(|v| v / frame.camera[3].max(1e-6));
                break;
            }
            prev = sz;
        }
        let fade = 1.0 - ((roughness - rf[1]) / (rf[2] - rf[1]).max(1e-4)).clamp(0.0, 1.0);
        let k = (trust * rf[0] * fade).clamp(0.0, 1.0);
        for i in 0..3 {
            reflected[i] += (found[i] * weight - reflected[i]) * k;
        }
    }
    for i in 0..3 {
        own[i] += reflected[i];
    }
    let irradiance = sh_irradiance(&frame.sh, n);
    for i in 0..3 {
        own[i] += albedo[i] * irradiance[i] * ambient[0] * (1.0 - fresnel_v);
    }
    // What deep water scatters back of the light falling into it, where
    // it does not let what lies under it through; and its foam, lit.
    if flowing {
        let deep = material.flow[0];
        let up = frame.light_dir[3] * l[1].max(0.0) * shadow;
        for i in 0..3 {
            let light = irradiance[i] * ambient[0] + frame.light_color[i] * up;
            own[i] += (deep[i] * (1.0 - through[i]) * (1.0 - fresnel_v) * (1.0 - foam)
                + 0.8 * foam)
                * light;
        }
    }
    // Its own light fogged as far as it is; what lies behind is already.
    let exposure = frame.camera[3];
    let fog = fog_amount(frame, dist, eye[1], f.world[1]);
    let veil = 1.0 - transmission * (1.0 - fresnel_v);
    let mut c: [f32; 3] = core::array::from_fn(|i| {
        passed[i] + own[i] * exposure * (1.0 - fog) + frame.fog[i] * (fog * veil)
    });
    if !hdr {
        c = tonemap(c);
    }
    let c = c.map(|v| v.clamp(0.0, if hdr { PAST_WHITE } else { 1.0 }));
    Some([c[0], c[1], c[2], 1.0])
}
