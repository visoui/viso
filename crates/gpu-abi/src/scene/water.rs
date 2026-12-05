//! The water as the CPU raster draws it: the swell moving its ring mesh;
//! a half-size march of its reflections; then two passes over the picture,
//! the share of each color the water lets through multiplied in and its
//! own light added. Every backend's programs compute these expressions, in
//! the same order.

use core::f32::consts::{PI, TAU};

use super::post::sun_reach;
use super::screen::{unproject, view_depth};
use super::shade::{fog_amount, ggx, smith};
use super::{
    FrameUniforms, MeshFragment, SceneTextures, WATER_SWELLS, WATER_WAVES, WaterUniforms, add, dot,
    env_atlas_uv, env_direction_uv, length, normalize, scale, sh_irradiance, sub, tonemap,
    untonemap,
};

/// How deep the water is, in world units, where its shore stops foaming.
const SHORE_FOAM: f32 = 0.6;

/// How many times the step a reflection march met a surface in is halved.
const TRACE_REFINES: usize = 4;

/// The roughness squared squared of a calm water's surface.
const CALM_A2: f32 = 0.0004;

#[inline]
fn smoothstep(e0: f32, e1: f32, x: f32) -> f32 {
    let t = ((x - e0) / (e1 - e0)).clamp(0.0, 1.0);
    t * t * (3.0 - 2.0 * t)
}

/// How much of a wave of wavenumber `k` stands where a cycle must span
/// `cell` world units to be held: all of it at twice that, none at it.
#[inline]
fn wave_fade(k: f32, cell: f32) -> f32 {
    (TAU / (k * cell.max(1e-6)) - 1.0).clamp(0.0, 1.0)
}

/// The swell's move of the water's undisplaced point `base` (world `x`
/// and `z`): across, in `x` and `z`, and up from its level; each of its
/// Gerstner waves faded out where vertices `spacing` apart cannot hold it.
pub fn water_swell(w: &WaterUniforms, base: [f32; 2], spacing: f32) -> ([f32; 2], f32) {
    let mut across = [0.0f32; 2];
    let mut up = 0.0f32;
    for i in 0..WATER_SWELLS {
        let [dx, dz, k, a] = w.waves[i];
        if k <= 0.0 {
            continue;
        }
        let fade = wave_fade(k, spacing * 4.0);
        let (s, c) = (k * (dx * base[0] + dz * base[1]) - w.motion[i][1]).sin_cos();
        let m = w.motion[i][0] * fade * c;
        across[0] += dx * m;
        across[1] += dz * m;
        up += a * fade * s;
    }
    (across, up)
}

/// A vertex of the water's ring mesh at `local` (`x` and `z` in the
/// mesh's units about its centre) in the world, and the undisplaced point
/// it moved from: the mesh's vertices are farther apart away from its
/// centre, so the waves too short for them there fade.
pub fn water_vertex(w: &WaterUniforms, local: [f32; 3]) -> ([f32; 3], [f32; 2]) {
    let unit = w.place[3];
    let base = [w.place[0] + local[0] * unit, w.place[1] + local[2] * unit];
    let r = (local[0] * local[0] + local[2] * local[2]).sqrt() * unit;
    let spacing = (r * w.mesh[0]).max(w.mesh[1]);
    let (across, up) = water_swell(w, base, spacing);
    (
        [base[0] + across[0], w.place[2] + up, base[1] + across[1]],
        base,
    )
}

/// The water's unit normal at undisplaced point `base`, each wave faded
/// out where a pixel `foot` world units across cannot hold it; how far
/// the swell folds the surface there (`0.0` flat); and the slopes' variance
/// the faded waves leave unseen, which roughens the surface in their place.
pub fn water_normal(w: &WaterUniforms, base: [f32; 2], foot: f32) -> ([f32; 3], f32, f32) {
    let (mut nx, mut ny, mut nz) = (0.0f32, 1.0f32, 0.0f32);
    let (mut fold, mut lost) = (0.0f32, 0.0f32);
    for i in 0..WATER_WAVES {
        let [dx, dz, k, a] = w.waves[i];
        if k <= 0.0 {
            continue;
        }
        let fade = wave_fade(k, foot * 2.0);
        let slope = k * a;
        lost += (1.0 - fade) * slope * slope * 0.5;
        let (s, c) = (k * (dx * base[0] + dz * base[1]) - w.motion[i][1]).sin_cos();
        let ka = slope * fade * c;
        nx -= dx * ka;
        nz -= dz * ka;
        let q = w.motion[i][2] * fade * s;
        ny -= q;
        fold += q;
    }
    (normalize([nx, ny, nz]), fold, lost)
}

/// The foam's pattern at undisplaced point `b` at time `t`, in `[0, 1]`.
fn foam_pattern(b: [f32; 2], t: f32) -> f32 {
    let a = (b[0] * 1.7 + (b[1] * 1.3 + t * 0.6).sin() * 1.5).sin();
    let c = (b[1] * 2.1 - (b[0] * 1.1 - t * 0.5).sin() * 1.5).sin();
    let d = ((b[0] + b[1]) * 3.3 + t * 0.9).sin();
    smoothstep(0.35, 0.75, 0.5 + 0.3 * a + 0.3 * c + 0.15 * d)
}

/// The view's clip depth of the opaque surface under target coordinate
/// `uv`: the four nearest of its texels' interpolated, as a plane's depth
/// is across the screen; the nearest texel's where they hold no plane or
/// one holds nothing.
fn under_depth(w: &WaterUniforms, uv: [f32; 2], tex: &dyn SceneTextures) -> f32 {
    let f = [uv[0] * w.texel[2] - 0.5, uv[1] * w.texel[3] - 0.5];
    let base = [f[0].floor(), f[1].floor()];
    let fr = [f[0] - base[0], f[1] - base[1]];
    let tap = |ox: f32, oy: f32| {
        view_depth(
            tex,
            [
                (base[0] + ox + 0.5) * w.texel[0],
                (base[1] + oy + 0.5) * w.texel[1],
            ],
        )
    };
    let (z00, z10, z01, z11) = (tap(0.0, 0.0), tap(1.0, 0.0), tap(0.0, 1.0), tap(1.0, 1.0));
    // A plane's depths at a square's corners sum alike across both
    // diagonals.
    let lo = z00.min(z10).min(z01.min(z11));
    let hi = z00.max(z10).max(z01.max(z11));
    if lo <= 0.0 || (z00 + z11 - z10 - z01).abs() > 0.02 * hi {
        return view_depth(tex, uv);
    }
    let top = z00 + (z10 - z00) * fr[0];
    let bottom = z01 + (z11 - z01) * fr[0];
    top + (bottom - top) * fr[1]
}

/// What both passes see of a fragment of the water.
struct Seen {
    /// Its normal, facing the eye.
    n: [f32; 3],
    /// Toward the eye.
    v: [f32; 3],
    nv: f32,
    fresnel: f32,
    /// The share of each color the water between it and what lies under it
    /// lets through.
    through: [f32; 3],
    foam: f32,
    fog: f32,
    lost: f32,
}

/// The surface a water fragment shows: its normal facing the eye, toward
/// the eye, `nv`, how far the swell folds it, the slopes' variance lost,
/// and the distance to the eye.
struct Facing {
    n: [f32; 3],
    v: [f32; 3],
    nv: f32,
    fold: f32,
    lost: f32,
    dist: f32,
}

fn facing(frame: &FrameUniforms, w: &WaterUniforms, f: &MeshFragment) -> Facing {
    let eye = [frame.camera[0], frame.camera[1], frame.camera[2]];
    let to_eye = sub(eye, f.world);
    let dist = length(to_eye).max(1e-6);
    let v = scale(to_eye, 1.0 / dist);
    let len2 = |d: [f32; 2]| (d[0] * d[0] + d[1] * d[1]).sqrt();
    let foot = len2(f.uv_dx).max(len2(f.uv_dy));
    let (n0, fold, lost) = water_normal(w, f.uv, foot);
    // Seen from under the water, its underside.
    let n0 = if frame.water[1][2] > 0.5 {
        scale(n0, -1.0)
    } else {
        n0
    };
    // A wave's back seen past its crest turned to face the eye.
    let nv0 = dot(n0, v);
    let n = if nv0 < 0.05 {
        normalize(add(n0, scale(v, 0.05 - nv0)))
    } else {
        n0
    };
    Facing {
        n,
        v,
        nv: dot(n, v).max(1e-4),
        fold,
        lost,
        dist,
    }
}

fn seen(
    frame: &FrameUniforms,
    w: &WaterUniforms,
    f: &MeshFragment,
    tex: &dyn SceneTextures,
) -> Seen {
    let eye = [frame.camera[0], frame.camera[1], frame.camera[2]];
    let p = f.world;
    let Facing {
        n,
        v,
        nv,
        fold,
        lost,
        dist,
    } = facing(frame, w, f);
    let under = frame.water[1][2] > 0.5;
    let mut fresnel = 0.02 + 0.98 * (1.0 - nv).powi(5);
    if under {
        // From under it, the light from above bends into Snell's window:
        // past its edge the surface mirrors all of it back.
        let sin_t = 1.333 * (1.0 - nv * nv).max(0.0).sqrt();
        fresnel = if sin_t < 1.0 {
            0.02 + 0.98 * (1.0 - (1.0 - sin_t * sin_t).sqrt()).powi(5)
        } else {
            1.0
        };
    }
    // The opaque surface under the water at the pixel: how far the view
    // goes through the water to it, and how deep the water stands over it.
    let uv = [
        f.pixel[0] * frame.occlusion[1],
        f.pixel[1] * frame.occlusion[2],
    ];
    let z = under_depth(w, uv, tex);
    let (mut path, mut below) = (1.0e30f32, 1.0e30f32);
    if z > 0.0 {
        let q = unproject(&w.inv_view_proj, [uv[0] * 2.0 - 1.0, 1.0 - uv[1] * 2.0], z);
        path = (length(sub(q, eye)) - dist).max(0.0);
        below = (p[1] - q[1]).max(0.0);
    }
    // From under it, past it is the air.
    if under {
        (path, below) = (0.0, 1.0e30);
    }
    let through = core::array::from_fn(|c| (-w.absorb[c] * path).exp());
    let shore = 1.0 - smoothstep(0.0, SHORE_FOAM, below);
    let crest = smoothstep(0.25, 0.6, fold);
    // The pattern read only where the water foams at all.
    let whipped = w.scatter[3] * shore.max(crest);
    let foam = if whipped > 0.0 {
        (whipped * foam_pattern(f.uv, w.mesh[2])).clamp(0.0, 1.0)
    } else {
        0.0
    };
    Seen {
        n,
        v,
        nv,
        fresnel,
        through,
        foam,
        fog: fog_amount(frame, dist, eye[1], p[1]),
        lost,
    }
}

/// The share of each color of what lies under water fragment `f` that
/// reaches the view, to multiply the picture by: what the surface does not
/// reflect, the water's absorption over the view's path through it to the
/// opaque surface the view's depth (texture slot 6) holds at its pixel,
/// none under the foam or the fog; alpha kept.
pub fn shade_water_filter(
    frame: &FrameUniforms,
    w: &WaterUniforms,
    f: &MeshFragment,
    tex: &dyn SceneTextures,
) -> [f32; 4] {
    let s = seen(frame, w, f, tex);
    let keep = (1.0 - s.fresnel) * (1.0 - s.foam) * (1.0 - s.fog);
    [
        s.through[0] * keep,
        s.through[1] * keep,
        s.through[2] * keep,
        1.0,
    ]
}

/// The light water fragment `f` adds over what [`shade_water_filter`] let
/// through, premultiplied with no coverage of its own: the Fresnel share of
/// the sky it mirrors (the environment, slot 5), replaced by
/// [`shade_water_trace`]'s march (slot 0, read at its pixel as the ambient
/// occlusion is) as far as it is trusted; the sun's glint, roughened by the waves too
/// short to draw and shadowed by one tap of the atlas (slot 8); the light
/// the water scatters back of the sun and the sky that reach it, as much
/// as it does not let through; and its foam, lit as white. Exposed, tone
/// mapped as a mesh is, and fogged.
pub fn shade_water(
    frame: &FrameUniforms,
    w: &WaterUniforms,
    f: &MeshFragment,
    tex: &dyn SceneTextures,
) -> [f32; 4] {
    let s = seen(frame, w, f, tex);
    let (n, v, nv) = (s.n, s.v, s.nv);
    let p = f.world;
    let ambient = frame.ambient;
    let hdr = ambient[3] > 0.5;
    let exposure = frame.camera[3];
    let fog = [frame.fog[0], frame.fog[1], frame.fog[2]];
    let finish = |c: [f32; 3]| {
        let c = core::array::from_fn::<f32, 3, _>(|k| {
            let fogged = c[k] + (fog[k] - c[k]) * s.fog;
            if hdr {
                fogged.clamp(0.0, 60000.0)
            } else {
                fogged.clamp(0.0, 1.0)
            }
        });
        [c[0], c[1], c[2], 0.0]
    };
    if frame.water[1][2] > 0.5 {
        // From under it: the water's depths it mirrors, which the fog
        // holds, and its foam, lit through.
        let l = frame.light_dir;
        let sky = sh_irradiance(&frame.sh, [0.0, 1.0, 0.0]);
        let mut lit: [f32; 3] = core::array::from_fn(|k| {
            (frame.light_color[k] * l[3] * l[1].max(0.0) + sky[k] * ambient[0]) * 0.5 * exposure
        });
        if !hdr {
            lit = tonemap(lit);
        }
        return finish(core::array::from_fn(|k| {
            fog[k] * s.fresnel * (1.0 - s.foam) + lit[k] * s.foam
        }));
    }
    // The mirrored ray, kept above the horizon: below it, it meets the
    // water again.
    let r0 = sub(scale(n, 2.0 * nv), v);
    let r = normalize([r0[0], r0[1].abs(), r0[2]]);
    let mut mirrored = [0.0f32; 3];
    if ambient[1] > 0.0 {
        let d = env_direction_uv(r);
        let e0 = tex.sample(5, env_atlas_uv(d, 0.0), [0.0; 2], [0.0; 2]);
        let e1 = tex.sample(5, env_atlas_uv(d, 1.0), [0.0; 2], [0.0; 2]);
        mirrored = core::array::from_fn(|c| (e0[c] + (e1[c] - e0[c]) * 0.25) * ambient[1]);
    }
    if w.bound[3] > 0.5 {
        let uv = [
            f.pixel[0] * frame.occlusion[1],
            f.pixel[1] * frame.occlusion[2],
        ];
        let ms = tex.sample(0, uv, [0.0; 2], [0.0; 2]);
        let held = [ms[0], ms[1], ms[2]];
        let m = if hdr { held } else { untonemap(held) };
        for (k, out) in mirrored.iter_mut().enumerate() {
            let lit = m[k] / exposure.max(1e-6);
            *out += (lit - *out) * ms[3];
        }
    }
    // The sun: its glint, and what of it reaches the water.
    let l = [frame.light_dir[0], frame.light_dir[1], frame.light_dir[2]];
    let sun = frame.light_dir[3];
    let light = [
        frame.light_color[0],
        frame.light_color[1],
        frame.light_color[2],
    ];
    let shadow = if sun > 0.0 {
        sun_reach(frame, p, tex, 8)
    } else {
        0.0
    };
    let nl = dot(n, l);
    let mut glint = 0.0f32;
    if nl > 0.0 && sun > 0.0 {
        let a2 = (CALM_A2 + 2.0 * s.lost).min(1.0);
        let h = normalize(add(l, v));
        let nh = dot(n, h).max(0.0);
        let vh = dot(v, h).max(0.0);
        let fr = 0.02 + 0.98 * (1.0 - vh).powi(5);
        glint = ggx(nh, a2) * smith(nv, nl, a2) * PI * nl * fr * sun * shadow;
    }
    let sky = sh_irradiance(&frame.sh, [0.0, 1.0, 0.0]);
    let reaching: [f32; 3] =
        core::array::from_fn(|c| light[c] * (sun * l[1].max(0.0) * shadow) + sky[c] * ambient[0]);
    let mut c: [f32; 3] = core::array::from_fn(|k| {
        let scattered = (1.0 - s.through[k]) * w.scatter[k] * reaching[k] * (1.0 - s.foam);
        (s.fresnel * mirrored[k]
            + light[k] * glint
            + (1.0 - s.fresnel) * scattered
            + s.foam * reaching[k])
            * exposure
    });
    if !hdr {
        c = tonemap(c);
    }
    finish(c)
}

/// What water fragment `f` of a target the view's depth's size mirrors of
/// what stands over it, and how far that is trusted in alpha: a march
/// along its mirrored ray through the view's depth (slot 6), as the
/// screen's reflections march, what it meets looked up where the fill
/// before drew it (slot 0). Nothing where the ray turns down, the march
/// takes no step, or the view's depth holds something nearer over the
/// water at its texel and at each texel about it.
pub fn shade_water_trace(
    frame: &FrameUniforms,
    w: &WaterUniforms,
    f: &MeshFragment,
    tex: &dyn SceneTextures,
) -> [f32; 4] {
    let c = frame.clip(f.world);
    let wz = c[2] / c[3];
    let px = [
        (f.pixel[0] * w.texel[0] * w.texel[2]).floor(),
        (f.pixel[1] * w.texel[1] * w.texel[3]).floor(),
    ];
    let hidden = (0..9).all(|j| {
        let o = [(j % 3) as f32 - 1.0, (j / 3) as f32 - 1.0];
        let at = [
            (px[0] + o[0] + 0.5) * w.texel[0],
            (px[1] + o[1] + 0.5) * w.texel[1],
        ];
        view_depth(tex, at) > wz
    });
    if hidden {
        return [0.0; 4];
    }
    let Facing { n, v, nv, .. } = facing(frame, w, f);
    let r = sub(scale(n, 2.0 * nv), v);
    if r[1] <= 0.0 || w.absorb[3] < 1.0 {
        return [0.0; 4];
    }
    let uv = [f.pixel[0] * w.texel[0], f.pixel[1] * w.texel[1]];
    match trace(frame, w, f.world, r, uv, tex) {
        Some((c, trust)) => [c[0], c[1], c[2], trust],
        None => [0.0; 4],
    }
}

/// What a march from water point `p` along mirrored ray `r` meets, its
/// texel at `uv`: steps each farther than the one before through the
/// view's depth (slot 6) until the ray lies behind it, that step halved,
/// what it met looked up where the fill before drew it (slot 0), and how
/// far that is trusted, as the screen's reflections are.
fn trace(
    frame: &FrameUniforms,
    w: &WaterUniforms,
    p: [f32; 3],
    r: [f32; 3],
    uv: [f32; 2],
    tex: &dyn SceneTextures,
) -> Option<([f32; 4], f32)> {
    let inv = &w.inv_view_proj;
    let eye = [frame.camera[0], frame.camera[1], frame.camera[2]];
    let steps = w.absorb[3] as i32;
    let reach = w.mesh[3];
    let px = [(uv[0] * w.texel[2]).floor(), (uv[1] * w.texel[3]).floor()];
    let noise = 52.982_918 * (0.067_110_56 * px[0] + 0.005_837_15 * px[1]).fract();
    let jitter = (noise.fract() + w.bound[2]).fract();
    let at = |t: f32| {
        let c = frame.clip(add(p, scale(r, t)));
        if c[3] <= 1e-6 {
            return None;
        }
        Some((
            [c[0] / c[3] * 0.5 + 0.5, 0.5 - c[1] / c[3] * 0.5],
            c[2] / c[3],
        ))
    };
    let mut met = None;
    let mut before = 0.0f32;
    for i in 0..steps {
        let fs = (i as f32 + jitter) / steps as f32;
        let t = reach * fs * fs;
        let (su, rz) = at(t)?;
        if !(su[0] >= 0.0 && su[0] <= 1.0 && su[1] >= 0.0 && su[1] <= 1.0) {
            break;
        }
        let sz = view_depth(tex, su);
        let moved = [(su[0] - uv[0]) * w.texel[2], (su[1] - uv[1]) * w.texel[3]];
        if moved[0] * moved[0] + moved[1] * moved[1] >= 2.25 && sz > 0.0 && rz < sz {
            let q = unproject(inv, [su[0] * 2.0 - 1.0, 1.0 - su[1] * 2.0], sz);
            let behind = length(sub(add(p, scale(r, t)), eye)) - length(sub(q, eye));
            if behind <= 0.25 + (t - before) {
                met = Some((before, t));
                break;
            }
        }
        before = t;
    }
    let (mut lo, mut hi) = met?;
    for _ in 0..TRACE_REFINES {
        let mid = 0.5 * (lo + hi);
        match at(mid) {
            Some((su, rz)) if view_depth(tex, su) > 0.0 && rz < view_depth(tex, su) => hi = mid,
            _ => lo = mid,
        }
    }
    let (su, _) = at(hi)?;
    let sz = view_depth(tex, su);
    if sz <= 0.0 {
        return None;
    }
    let q = unproject(inv, [su[0] * 2.0 - 1.0, 1.0 - su[1] * 2.0], sz);
    let m = &w.prev_view_proj;
    let pc: [f32; 4] =
        core::array::from_fn(|i| m[i] * q[0] + m[4 + i] * q[1] + m[8 + i] * q[2] + m[12 + i]);
    if pc[3] <= 1e-6 {
        return None;
    }
    let pu = [pc[0] / pc[3] * 0.5 + 0.5, 0.5 - pc[1] / pc[3] * 0.5];
    if !(pu[0] > 0.0 && pu[0] < w.bound[0] && pu[1] > 0.0 && pu[1] < w.bound[1]) {
        return None;
    }
    let edge = su[0].min(1.0 - su[0]).min(su[1]).min(1.0 - su[1]);
    let trust = smoothstep(0.0, 0.1, edge) * (1.0 - smoothstep(0.8, 1.0, hi / reach.max(1e-6)));
    Some((tex.sample(0, pu, [0.0; 2], [0.0; 2]), trust))
}

#[cfg(test)]
mod tests {
    use super::super::shade::pack_depth;
    use super::*;

    fn swell() -> WaterUniforms {
        let mut w = WaterUniforms::default();
        w.waves[0] = [1.0, 0.0, TAU / 8.0, 0.4];
        w.motion[0] = [0.5 / (TAU / 8.0 * 4.0), 0.3, 0.5 / 4.0, 0.0];
        w.place = [0.0, 0.0, 2.0, 100.0];
        w.mesh = [0.05, 0.1, 0.0, 0.0];
        w
    }

    #[test]
    fn a_wave_moves_the_surface_and_fades_where_the_mesh_cannot_hold_it() {
        let w = swell();
        let (_, up) = water_swell(&w, [1.0, 0.0], 0.1);
        let k = TAU / 8.0;
        assert!((up - 0.4 * (k - 0.3).sin()).abs() < 1e-5);
        // Vertices a wavelength apart hold none of it.
        assert_eq!(water_swell(&w, [1.0, 0.0], 8.0).1, 0.0);
        // The centre's vertex sits at the level plus the wave.
        let (p, base) = water_vertex(&w, [0.0; 3]);
        assert_eq!(base, [0.0, 0.0]);
        assert!((p[1] - (2.0 + 0.4 * (-0.3f32).sin())).abs() < 1e-5);
    }

    #[test]
    fn a_normal_leans_down_the_slope_and_flattens_past_the_pixel() {
        let w = swell();
        // Where the wave rises along +x its normal leans toward -x.
        let k = TAU / 8.0;
        let rising = (0.3 / k, 0.0);
        let (n, _, lost) = water_normal(&w, [rising.0, rising.1], 0.01);
        assert!(n[0] < -0.2 && n[1] > 0.8, "{n:?}");
        assert_eq!(lost, 0.0);
        // A pixel as wide as the wave holds none of it: flat, its slope's
        // variance left to roughen it.
        let (n, _, lost) = water_normal(&w, [rising.0, rising.1], 8.0);
        assert_eq!(n, [0.0, 1.0, 0.0]);
        assert!((lost - (k * 0.4).powi(2) * 0.5).abs() < 1e-6);
    }

    /// A view's depth nearer than the water but at texel `open`, if any;
    /// how often it was read.
    struct Over {
        open: Option<[f32; 2]>,
        reads: core::cell::Cell<u32>,
    }

    impl SceneTextures for Over {
        fn sample(&self, slot: usize, uv: [f32; 2], _: [f32; 2], _: [f32; 2]) -> [f32; 4] {
            if slot != 6 {
                return [0.0; 4];
            }
            self.reads.set(self.reads.get() + 1);
            let texel = uv.map(|c| (c * 64.0).floor());
            match self.open {
                Some(open) if open == texel => pack_depth(1.0),
                _ => pack_depth(1.0 - 0.9),
            }
        }
    }

    #[test]
    fn water_the_view_hides_about_its_texel_marches_nothing() {
        let frame = FrameUniforms {
            view_proj: [
                1.0, 0.0, 0.0, 0.0, 0.0, 1.0, 0.0, 0.0, 0.0, 0.0, 1.0, 0.0, 0.0, 0.0, 0.0, 1.0,
            ],
            camera: [0.0, 1.0, 2.0, 1.0],
            ..FrameUniforms::default()
        };
        let mut w = WaterUniforms::default();
        w.absorb[3] = 8.0;
        w.mesh[3] = 4.0;
        w.texel = [1.0 / 64.0, 1.0 / 64.0, 64.0, 64.0];
        // The water at depth 0.5, at texel (10, 10).
        let f = MeshFragment {
            world: [0.0, 0.0, 0.5],
            pixel: [10.5, 10.5],
            ..MeshFragment::default()
        };
        let read = |open| {
            let tex = Over {
                open,
                reads: core::cell::Cell::new(0),
            };
            let c = shade_water_trace(&frame, &w, &f, &tex);
            (c, tex.reads.get())
        };
        // Hidden at its texel and every one about: nine reads, nothing.
        assert_eq!(read(None), ([0.0; 4], 9));
        // Open at a corner about it, whose light the filtered read takes
        // in: it marches.
        assert!(read(Some([11.0, 11.0])).1 > 9);
        // Open past them: hidden still.
        assert_eq!(read(Some([12.0, 10.0])), ([0.0; 4], 9));
    }
}
