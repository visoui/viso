//! The scene's screen programs as the CPU raster runs them: each covers
//! the target with one triangle and computes these expressions per
//! fragment, as every backend's program does, in the same order.

use super::{
    AoUniforms, FrameUniforms, SceneTextures, SkyUniforms, SsrUniforms, add, cross, dot, length,
    normalize, pack_depth, scale, sub, tonemap, unpack_depth,
};

/// The night sky's color at the horizon and overhead, linear RGB.
const NIGHT_HORIZON: [f32; 3] = [0.0035, 0.0055, 0.011];
const NIGHT_ZENITH: [f32; 3] = [0.001, 0.0018, 0.0045];
/// The twilight's color across the sky and in its glow around the set sun.
const DUSK_SKY: [f32; 3] = [0.01, 0.018, 0.045];
const DUSK_GLOW: [f32; 3] = [0.1, 0.032, 0.006];

#[inline]
fn smoothstep(e0: f32, e1: f32, x: f32) -> f32 {
    let t = ((x - e0) / (e1 - e0)).clamp(0.0, 1.0);
    t * t * (3.0 - 2.0 * t)
}

/// The unit direction a fragment at clip-space `ndc` looks along: from the
/// point it covers on the near plane toward the one twice as far in depth,
/// unprojected by `inv_view_proj`, so a perspective and an orthographic
/// camera alike.
pub fn view_ray(inv_view_proj: &[f32; 16], ndc: [f32; 2]) -> [f32; 3] {
    let m = inv_view_proj;
    let at = |z: f32| {
        let p: [f32; 4] =
            core::array::from_fn(|i| m[i] * ndc[0] + m[4 + i] * ndc[1] + m[8 + i] * z + m[12 + i]);
        [p[0] / p[3], p[1] / p[3], p[2] / p[3]]
    };
    normalize(sub(at(0.5), at(1.0)))
}

/// The radiance, linear RGB, of the sky `sky` describes toward unit
/// direction `d` (`y` up): the Preetham model's day sky, faded toward a dark
/// night dome as the sun sets, with a twilight glow around where it went
/// down, and — when `disc` — the sun's disc, its rim smoothed.
pub fn sky_radiance(sky: &SkyUniforms, d: [f32; 3], disc: bool) -> [f32; 3] {
    let altitude = d[1];
    let cos_theta = altitude.max(0.01);
    let model = [sky.sun_model[0], sky.sun_model[1], sky.sun_model[2]];
    let cos_gamma = dot(d, model).clamp(-1.0, 1.0);
    let gamma = cos_gamma.acos();
    let perez = |c: [f32; 4], e: f32| {
        (1.0 + c[0] * (c[1] / cos_theta).exp())
            * (1.0 + c[2] * (c[3] * gamma).exp() + e * cos_gamma * cos_gamma)
    };
    let big_y = sky.zenith[0] * perez(sky.perez_y, sky.perez_e[0]) * sky.perez_e[3];
    let cx = sky.zenith[1] * perez(sky.perez_x, sky.perez_e[1]);
    let cy = (sky.zenith[2] * perez(sky.perez_yc, sky.perez_e[2])).max(0.0001);
    let below = (-altitude * 3.0).clamp(0.0, 1.0);
    // xyY to XYZ to linear sRGB.
    let big_x = cx * (big_y / cy);
    let big_z = (1.0 - cx - cy) * (big_y / cy);
    let day_weight = (1.0 - below * sky.zenith[3]) * sky.blend[0];
    let day = [
        (3.2406 * big_x - 1.5372 * big_y - 0.4986 * big_z).max(0.0) * day_weight,
        (-0.9689 * big_x + 1.8758 * big_y + 0.0415 * big_z).max(0.0) * day_weight,
        (0.0557 * big_x - 0.204 * big_y + 1.057 * big_z).max(0.0) * day_weight,
    ];
    let height = altitude.max(0.0).sqrt();
    let night_weight = (1.0 - sky.blend[0]) * (1.0 - 0.55 * below);
    let sun = [sky.sun[0], sky.sun[1], sky.sun[2]];
    let facing = dot(d, sun);
    let sun_gamma = facing.clamp(-1.0, 1.0).acos();
    let glow = (-altitude.abs() * 7.0).exp() * (-sun_gamma * 3.5).exp();
    let mut c: [f32; 3] = core::array::from_fn(|i| {
        let night = NIGHT_HORIZON[i] + (NIGHT_ZENITH[i] - NIGHT_HORIZON[i]) * height;
        let dusk = (DUSK_SKY[i] * (0.35 + 0.65 * height) + DUSK_GLOW[i] * glow) * sky.blend[1];
        day[i] + night * night_weight + dusk
    });
    if disc && sky.sun[3] > 0.0 && facing > 0.0 {
        // The angle from the sun's centre, exact at the small angles of
        // its disc where an arc cosine is not.
        let angle = length(cross(d, sun));
        let r = sky.sun[3];
        let inside = 1.0 - smoothstep(r * 0.85, r * 1.15, angle);
        for (ci, s) in c.iter_mut().zip(sky.sun_radiance) {
            *ci += s * inside;
        }
    }
    c
}

/// A star's light over the area of the cell it lies in, by the cell.
const STAR_LIGHT: f32 = 0.1;

/// The stars of `sky` toward unit direction `d`, a pixel's view rays `foot`
/// radians apart: each cell of a cube's face about the eye, by its hash,
/// holds one star or none, somewhere within it, its brightness a high
/// power of the hash, from bluish to orange; drawn as a round spot no
/// smaller than the pixel, its light the same however large. Where a pixel
/// spans more than a quarter of a cell, cells twice as large each way, as
/// often holding a star four times as bright, until it does not.
pub fn stars(sky: &SkyUniforms, d: [f32; 3], foot: f32) -> [f32; 3] {
    let st = sky.stars;
    let night = (1.0 - sky.blend[0]) * ((d[1] + 0.02) * 20.0).clamp(0.0, 1.0);
    if st[0] <= 0.0 || night <= 0.0 {
        return [0.0; 3];
    }
    let (ct, sn) = (st[3].cos(), st[3].sin());
    let r = [d[0] * ct - d[2] * sn, d[1], d[0] * sn + d[2] * ct];
    let a = r.map(f32::abs);
    let (face, uv, major) = if a[0] >= a[1] && a[0] >= a[2] {
        (
            if r[0] > 0.0 { 0 } else { 1 },
            [r[2] / a[0], r[1] / a[0]],
            a[0],
        )
    } else if a[1] >= a[2] {
        (
            if r[1] > 0.0 { 2 } else { 3 },
            [r[0] / a[1], r[2] / a[1]],
            a[1],
        )
    } else {
        (
            if r[2] > 0.0 { 4 } else { 5 },
            [r[0] / a[2], r[1] / a[2]],
            a[2],
        )
    };
    // Where a pixel holds more than a quarter of a cell, coarser cells,
    // each holding the light of the four below it.
    let fine = (foot * st[1] * 0.5 / (major * major)).max(0.0001);
    let lod = (fine / 0.25).log2().ceil().max(0.0);
    let cells = st[1] * (-lod).exp2();
    let per_pixel = fine * (-lod).exp2();
    let g = uv.map(|u| (u * 0.5 + 0.5) * cells);
    let cell = g.map(f32::floor);
    let h = star_hash(cell[0] as i32, cell[1] as i32 + face * 8192);
    if (h & 1023) as f32 / 1024.0 >= st[2] {
        return [0.0; 3];
    }
    let h2 = star_rehash(h);
    let at = [
        cell[0] + 0.25 + (h2 & 1023) as f32 / 1024.0 * 0.5,
        cell[1] + 0.25 + ((h2 >> 10) & 1023) as f32 / 1024.0 * 0.5,
    ];
    let m = ((h2 >> 20) & 1023) as f32 / 1024.0;
    let bright = m.powi(6);
    let rad = (per_pixel * 0.8).clamp(0.03, 0.2);
    let off = [g[0] - at[0], g[1] - at[1]];
    let e = (-(off[0] * off[0] + off[1] * off[1]) / (rad * rad)).exp();
    let warm = (h2 >> 30) as f32 / 3.0;
    let k = st[0] * bright * e * night * STAR_LIGHT / (rad * rad);
    [(0.75 + 0.25 * warm) * k, 0.85 * k, (1.0 - 0.35 * warm) * k]
}

#[inline]
fn star_hash(x: i32, y: i32) -> u32 {
    let mut h = (x.wrapping_add(1_048_576) as u32).wrapping_mul(2_376_512_323)
        ^ (y.wrapping_add(1_048_576) as u32).wrapping_mul(3_625_334_849);
    h ^= h >> 16;
    h = h.wrapping_mul(2_146_121_005);
    h ^= h >> 15;
    h = h.wrapping_mul(2_221_713_035);
    h ^= h >> 16;
    h
}

#[inline]
fn star_rehash(h: u32) -> u32 {
    let mut h = h.wrapping_mul(747_796_405).wrapping_add(2_891_336_453);
    h ^= h >> 16;
    h = h.wrapping_mul(2_246_822_519);
    h ^= h >> 13;
    h
}

/// The color of the sky fragment at clip-space `ndc`: the sky along its
/// view ray, sun and stars included — or the dome of the environment, its
/// full map (slot 0) or its prefiltered atlas (slot 5) — exposed by the
/// frame's exposure and tone mapped, opaque.
pub fn shade_sky(
    frame: &FrameUniforms,
    sky: &SkyUniforms,
    ndc: [f32; 2],
    tex: &dyn SceneTextures,
) -> [f32; 4] {
    let d = view_ray(&frame.inv_view_proj, ndc);
    let dome = sky.dome;
    let r = if dome[0] > 0.0 {
        let uv = super::shade::env_direction_uv(d);
        let c = if dome[1] < 0.5 {
            tex.sample(0, uv, [0.0; 2], [0.0; 2])
        } else {
            let k0 = dome[2].floor();
            let k1 = (k0 + 1.0).min((super::ENV_LEVELS - 1) as f32);
            let e0 = tex.sample(5, super::shade::env_atlas_uv(uv, k0), [0.0; 2], [0.0; 2]);
            let e1 = tex.sample(5, super::shade::env_atlas_uv(uv, k1), [0.0; 2], [0.0; 2]);
            core::array::from_fn(|i| e0[i] + (e1[i] - e0[i]) * (dome[2] - k0))
        };
        [c[0] * dome[0], c[1] * dome[0], c[2] * dome[0]]
    } else {
        let mut r = sky_radiance(sky, d, true);
        if sky.stars[0] > 0.0 {
            let ray = |o: [f32; 2]| view_ray(&frame.inv_view_proj, [ndc[0] + o[0], ndc[1] + o[1]]);
            let dx = length(sub(ray([2.0 * frame.occlusion[1], 0.0]), d));
            let dy = length(sub(ray([0.0, 2.0 * frame.occlusion[2]]), d));
            r = add(r, stars(sky, d, dx.max(dy)));
        }
        r
    };
    // Under the water, below its surface the view meets only its depths.
    if frame.water[1][2] > 0.5 && d[1] <= 0.0 {
        return [frame.fog[0], frame.fog[1], frame.fog[2], 1.0];
    }
    let m = r.map(|v| v * frame.camera[3]);
    let fog = sky_fog(frame, d);
    let fogged = |c: [f32; 3], top: f32| -> [f32; 4] {
        let v: [f32; 3] =
            core::array::from_fn(|i| (c[i] + (frame.fog[i] - c[i]) * fog).clamp(0.0, top));
        [v[0], v[1], v[2], 1.0]
    };
    if frame.past_white() {
        let top = super::shade::PAST_WHITE;
        return fogged(m.map(|v| v.clamp(0.0, top)), top);
    }
    fogged(tonemap(m).map(|v| v.clamp(0.0, 1.0)), 1.0)
}

/// How fast the air over the sky thins per unit up where the fog is as
/// thick at every height: the sky is seen through as much fog as a fog
/// thinning this fast from the eye's height would hold.
pub const SKY_AIR_FALLOFF: f32 = 1.0 / 120.0;

/// How much of the sky along unit direction `d` the fog takes: the fog's
/// depth from its start out along the ray, its density thinning with height
/// as the frame's fog does, or by [`SKY_AIR_FALLOFF`] from the eye's height
/// where that is as thick everywhere. The horizon is fogged as wholly as
/// the far ground, the sky overhead the least. Under the water the fog is
/// the water's, and the sky is seen through it up to its surface.
pub fn sky_fog(frame: &FrameUniforms, d: [f32; 3]) -> f32 {
    let density = frame.fog[3];
    if density <= 0.0 {
        return 0.0;
    }
    if frame.water[1][2] > 0.5 {
        let deep = (frame.water[0][3] - frame.camera[1]).max(0.0);
        return 1.0 - (-density * deep / d[1].max(1e-4)).exp();
    }
    let eye_y = frame.camera[1];
    let (k, base) = if frame.light_color[3] > 0.0 {
        (frame.light_color[3], frame.motion[1])
    } else {
        (SKY_AIR_FALLOFF, eye_y)
    };
    let y0 = eye_y + frame.ambient[2] * d[1];
    let depth = density * (-k * (y0 - base)).min(80.0).exp() / (k * d[1].max(1e-4));
    1.0 - (-depth).exp()
}

/// How many hemisphere taps an occlusion texel takes.
const AO_TAPS: u32 = 12;

/// The target coordinate of clip-space `ndc`, `y` down.
#[inline]
fn uv_of(ndc: [f32; 2]) -> [f32; 2] {
    [ndc[0] * 0.5 + 0.5, 0.5 - ndc[1] * 0.5]
}

/// The clip-space point of target coordinate `uv`.
#[inline]
fn ndc_of(uv: [f32; 2]) -> [f32; 2] {
    [uv[0] * 2.0 - 1.0, 1.0 - uv[1] * 2.0]
}

/// The world point at clip-space `ndc` and depth `z`.
pub(super) fn unproject(m: &[f32; 16], ndc: [f32; 2], z: f32) -> [f32; 3] {
    let p: [f32; 4] =
        core::array::from_fn(|i| m[i] * ndc[0] + m[4 + i] * ndc[1] + m[8 + i] * z + m[12 + i]);
    [p[0] / p[3], p[1] / p[3], p[2] / p[3]]
}

/// The view's clip depth at target coordinate `uv`, from its packed
/// `1 - z` in texture slot 6; `0.0` where nothing was drawn.
pub(super) fn view_depth(tex: &dyn SceneTextures, uv: [f32; 2]) -> f32 {
    1.0 - unpack_depth(tex.sample(6, uv, [0.0; 2], [0.0; 2]))
}

/// Occlusion `ao` with distance `d` from the camera packed into a texel:
/// the occlusion in red, `log2(1 + d) / 16` in sixteen bits of green and
/// blue. `d` of `0.0` is no surface.
fn pack_occlusion(ao: f32, d: f32) -> [f32; 4] {
    let e = ((1.0 + d).log2() / 16.0).clamp(0.0, 1.0);
    let v = (e * 65535.0).floor();
    let hi = (v / 256.0).floor();
    let lo = v - hi * 256.0;
    [ao, hi / 255.0, lo / 255.0, 1.0]
}

/// The distance from the camera an occlusion texel holds; `0.0` for none.
fn occlusion_distance(t: [f32; 4]) -> f32 {
    let v = (t[1] * 255.0 + 0.5).floor() * 256.0 + (t[2] * 255.0 + 0.5).floor();
    (v / 65535.0 * 16.0).exp2() - 1.0
}

/// The most texels a horizon search reaches across the occlusion's target:
/// past it a near surface's radius is held. Its far taps read the view's
/// depth's coarser levels, so they stay in the cache.
pub const AO_REACH: f32 = 256.0;

/// The coarser levels of the view's depth the occlusion's far taps read,
/// each half the one before.
pub const AO_LEVELS: usize = 3;

/// The texture slots of an [`Ao`](super::SceneProgram::Ao) draw holding
/// the view's depth's coarser levels, finest first; slot 6 holds the view's
/// depth itself. They read through sampler slot 0, the nearest sampler.
pub const AO_LEVEL_SLOTS: [usize; AO_LEVELS] = [1, 2, 3];

/// The level of the view's depth a horizon tap `r` texels out reads: one a
/// texel of which spans about a tenth of `r`, so a tap's place errs as far
/// at every reach, and the taps of a texel's far search fall into a few
/// texels of a small level rather than across a large one.
#[inline]
fn ao_level(r: f32) -> usize {
    (r.log2() - 3.3).floor().clamp(0.0, AO_LEVELS as f32) as usize
}

/// Where a tap at `uv` reads level `level` of a view's depth `size` texels
/// large (`0` the depth itself): the centre of the level's texel there,
/// where the depth it holds lies (on a coarser level its texel's average,
/// exactly so for a plane), so a tap placed off it does not lift a surface
/// beside a point into a horizon.
#[inline]
fn level_point(level: usize, uv: [f32; 2], size: [f32; 2]) -> [f32; 2] {
    let scale = (level as f32).exp2();
    core::array::from_fn(|k| {
        let n = (size[k] / scale).ceil();
        ((uv[k] * n).floor().clamp(0.0, n - 1.0) + 0.5) / n
    })
}

/// The view's clip depth at `uv` in its level `level` (`0` the view's
/// depth itself).
#[inline]
fn level_depth(tex: &dyn SceneTextures, level: usize, uv: [f32; 2]) -> f32 {
    match level {
        0 => view_depth(tex, uv),
        k => 1.0 - unpack_depth(tex.sample(AO_LEVEL_SLOTS[k - 1], uv, [0.0; 2], [0.0; 2])),
    }
}

/// A texel of a coarser level of the view's depth at clip-space `ndc`, its
/// `1 - z` packed: of the four points of the finer level (texture slot 6)
/// at its quarters, the farthest surface's depth averaged with those
/// within the occlusion's falloff of it in front, as far again weighing
/// less, so a near surface a texel wide does not grow at coarser levels
/// into an occluder of what stands behind it. Nothing where no surface
/// was drawn. `ao.texel` is the level's own.
pub fn shade_ao_depth_down(
    frame: &FrameUniforms,
    ao: &AoUniforms,
    ndc: [f32; 2],
    tex: &dyn SceneTextures,
) -> [f32; 4] {
    let inv = &ao.inv_view_proj;
    let eye = [frame.camera[0], frame.camera[1], frame.camera[2]];
    let uv = uv_of(ndc);
    let (hx, hy) = (ao.texel[0] * 0.25, ao.texel[1] * 0.25);
    let mut z = [0.0f32; 4];
    let mut d = [0.0f32; 4];
    for k in 0..4 {
        let at = [
            uv[0] + if k & 1 == 0 { -hx } else { hx },
            uv[1] + if k & 2 == 0 { -hy } else { hy },
        ];
        z[k] = view_depth(tex, at);
        if z[k] > 0.0 {
            d[k] = length(sub(unproject(inv, ndc_of(at), z[k]), eye));
        }
    }
    let far = d.iter().copied().fold(0.0f32, f32::max);
    if far <= 0.0 {
        return pack_depth(1.0);
    }
    let reach = ao.params[0] * 0.75;
    let from = reach * 0.4;
    let mut sum = 0.0f32;
    let mut weight = 0.0f32;
    for k in 0..4 {
        if d[k] > 0.0 {
            let w = (1.0 - (far - d[k] - from) / (reach - from)).clamp(0.0, 1.0);
            sum += w * z[k];
            weight += w;
        }
    }
    pack_depth(1.0 - sum / weight)
}

/// The ambient occlusion of the view's texel at clip-space `ndc`, packed
/// with its distance from the camera (red the share of the cosine-weighted
/// hemisphere's light that reaches it, `1.0` unoccluded).
///
/// The surface there is unprojected from the view's depth; its normal comes
/// from the neighbouring texels' points, each axis from the side nearer in
/// depth so a silhouette lends it no false slope. The hemisphere is cut
/// into slices through the view direction (`params[3]` of them, turned per
/// texel by a fixed noise); along each slice the view's depth is searched
/// both ways (`gi[3]` steps a side, denser near the point, out to the
/// radius on screen, the farther taps in the depth's coarser levels in
/// slots 1 to 3) for the highest horizon, which falls back to the
/// tangent plane over the last part of the radius so a far surface does
/// not occlude; the light between the two horizons is integrated about the
/// normal projected into the slice, exactly. Horizons are measured from the
/// point lifted off its surface by the bias, so surfaces closer together
/// than that never occlude each other.
pub fn shade_ao(
    frame: &FrameUniforms,
    ao: &AoUniforms,
    ndc: [f32; 2],
    tex: &dyn SceneTextures,
) -> [f32; 4] {
    use core::f32::consts::{FRAC_PI_2, PI};
    let inv = &ao.inv_view_proj;
    let eye = [frame.camera[0], frame.camera[1], frame.camera[2]];
    let uv = uv_of(ndc);
    let z = view_depth(tex, uv);
    if z <= 0.0 {
        return pack_occlusion(1.0, 0.0);
    }
    let p = unproject(inv, ndc, z);
    let d = length(sub(p, eye));
    let n = surface_normal(inv, eye, p, uv, ao.texel, tex);
    let v = normalize(sub(eye, p));
    let radius = ao.params[0];
    let bias = ao.params[1] + d * ao.params[2];
    let lifted = add(p, scale(n, bias));
    let slices = (ao.params[3] as u32).max(1);
    let steps = (ao.gi[3] as u32).max(1);
    // The radius on screen, in texels: by the world one texel spans here.
    let across = unproject(inv, [ndc[0] + 2.0 * ao.texel[0], ndc[1]], z);
    let texel_world = length(sub(across, p)).max(1e-9);
    let reach = (radius / texel_world).min(AO_REACH);
    if reach < 1.0 {
        return pack_occlusion(1.0, d);
    }
    // Interleaved gradient noise of the texel turns the slices and moves
    // the steps: fixed, so it never crawls.
    let px = (uv[0] * ao.texel[2]).floor();
    let py = (uv[1] * ao.texel[3]).floor();
    let ign = |x: f32, y: f32| {
        let inner = 0.06711056 * x + 0.00583715 * y;
        let outer = 52.982_92 * (inner - inner.floor());
        outer - outer.floor()
    };
    let turn = ign(px, py);
    let shift = ign(px + 5.588_238, py + 5.588_238);
    // The horizon falls back to the tangent plane over the radius's last
    // part.
    let from = radius * 0.4;
    let fall = |dist: f32| (1.0 - (dist - from) / (radius - from)).clamp(0.0, 1.0);
    let mut seen = 0.0f32;
    for i in 0..slices {
        let phi = (i as f32 + turn) / slices as f32 * PI;
        let (sy, sx) = phi.sin_cos();
        let dir = [sx * ao.texel[0], sy * ao.texel[1]];
        // The slice's direction in the world, square to the view.
        let ahead = unproject(inv, ndc_of([uv[0] + dir[0], uv[1] + dir[1]]), z);
        let t = sub(ahead, p);
        let ortho = normalize(sub(t, scale(v, dot(t, v))));
        let axis = normalize(cross(ortho, v));
        let projected = sub(n, scale(axis, dot(n, axis)));
        let len = length(projected);
        if len < 1e-6 {
            continue;
        }
        let cos_n = (dot(projected, v) / len).clamp(0.0, 1.0);
        let sign = if dot(ortho, projected) < 0.0 {
            -1.0
        } else {
            1.0
        };
        let gamma = sign * cos_n.acos();
        let low = [(gamma + FRAC_PI_2).cos(), (gamma - FRAC_PI_2).cos()];
        let mut high = low;
        for j in 0..steps {
            let s = (j as f32 + shift) / steps as f32;
            let r = (s * s * reach).max(1.0);
            let level = ao_level(r);
            for (side, sgn) in [(0usize, 1.0f32), (1, -1.0)] {
                let at = [uv[0] + sgn * dir[0] * r, uv[1] + sgn * dir[1] * r];
                if at[0] < 0.0 || at[1] < 0.0 || at[0] > 1.0 || at[1] > 1.0 {
                    continue;
                }
                let at = level_point(level, at, [ao.texel[2], ao.texel[3]]);
                let sz = level_depth(tex, level, at);
                if sz <= 0.0 {
                    continue;
                }
                let q = unproject(inv, ndc_of(at), sz);
                let delta = sub(q, lifted);
                let dist = length(delta).max(1e-9);
                let c = dot(delta, v) / dist;
                let c = low[side] + (c - low[side]) * fall(dist);
                high[side] = high[side].max(c);
            }
        }
        let h1 = high[0].clamp(-1.0, 1.0).acos();
        let h0 = -high[1].clamp(-1.0, 1.0).acos();
        let h0 = gamma + (h0 - gamma).clamp(-FRAC_PI_2, FRAC_PI_2);
        let h1 = gamma + (h1 - gamma).clamp(-FRAC_PI_2, FRAC_PI_2);
        let arc = |h: f32| (cos_n + 2.0 * h * gamma.sin() - (2.0 * h - gamma).cos()) / 4.0;
        seen += len * (arc(h0) + arc(h1));
    }
    pack_occlusion((seen / slices as f32).clamp(0.0, 1.0), d)
}

/// One axis of the occlusion blur at clip-space `ndc`: nine taps of the
/// occlusion in texture slot 6 along the step, Gaussian over the texels
/// and over the difference in distance (relative to the distance), so it
/// never averages across a silhouette or a step; its distance kept.
///
/// The last pass of the blur (`step[2]` set) keeps the bounced light in
/// texture slot 0 instead: the occlusion in red, the light in the rest.
pub fn shade_ao_blur(ao: &AoUniforms, ndc: [f32; 2], tex: &dyn SceneTextures) -> [f32; 4] {
    let uv = uv_of(ndc);
    let c = tex.sample(6, uv, [0.0; 2], [0.0; 2]);
    let out = |occlusion: f32| {
        if ao.step[2] > 0.5 {
            let g = tex.sample(0, uv, [0.0; 2], [0.0; 2]);
            [occlusion, g[0], g[1], g[2]]
        } else {
            [occlusion, c[1], c[2], 1.0]
        }
    };
    let d = occlusion_distance(c);
    if d <= 0.0 {
        return out(c[0]);
    }
    let sigma = 0.03 * d + 0.02;
    let mut sum = 0.0f32;
    let mut weight = 0.0f32;
    for k in -4..=4 {
        let kf = k as f32;
        let at = [uv[0] + ao.step[0] * kf, uv[1] + ao.step[1] * kf];
        let s = tex.sample(6, at, [0.0; 2], [0.0; 2]);
        let sd = occlusion_distance(s);
        let dz = (sd - d) / sigma;
        let w = if sd > 0.0 {
            (-kf * kf * 0.1033).exp() * (-dz * dz).exp()
        } else {
            0.0
        };
        sum += s[0] * w;
        weight += w;
    }
    out(sum / weight.max(0.0001))
}

/// The light bounced once onto the view's texel at clip-space `ndc` from
/// the surfaces about it, as the fill before drew them (texture slot 0),
/// clamped to `[0, 1]`.
///
/// The surface and its normal are found as [`shade_ao`] finds them. Twelve
/// taps spiral over the hemisphere about the normal, out to `gi[0]`; each
/// lands on the surface its texel shows, which is looked up where the fill
/// before drew it (through `prev_view_proj`, inside `gi[1]`, `gi[2]` of
/// the picture) and weighs by how squarely it faces the point and how near
/// it stands.
pub fn shade_gi(
    frame: &FrameUniforms,
    ao: &AoUniforms,
    ndc: [f32; 2],
    tex: &dyn SceneTextures,
) -> [f32; 4] {
    let inv = &ao.inv_view_proj;
    let eye = [frame.camera[0], frame.camera[1], frame.camera[2]];
    let uv = uv_of(ndc);
    let z = view_depth(tex, uv);
    if z <= 0.0 {
        return [0.0, 0.0, 0.0, 1.0];
    }
    let p = unproject(inv, ndc, z);
    let n = surface_normal(inv, eye, p, uv, ao.texel, tex);
    let up = if n[1].abs() > 0.9 {
        [1.0, 0.0, 0.0]
    } else {
        [0.0, 1.0, 0.0]
    };
    let t = normalize(cross(up, n));
    let b = cross(n, t);
    let radius = ao.gi[0];
    let m = &ao.prev_view_proj;
    let mut sum = [0.0f32; 3];
    for k in 0..AO_TAPS {
        let kf = k as f32;
        let fi = (kf + 0.5) / AO_TAPS as f32;
        let ang = kf * 2.3999632;
        let zt = 0.1 + 0.8 * fi;
        let r = (1.0 - zt * zt).max(0.0).sqrt();
        let reach = (0.15 + 0.85 * fi) * radius;
        let dir = add(
            add(scale(t, ang.cos() * r), scale(b, ang.sin() * r)),
            scale(n, zt),
        );
        let s = add(p, scale(dir, reach));
        let c = frame.clip(s);
        if c[3] <= 0.0 {
            continue;
        }
        let su = [c[0] / c[3] * 0.5 + 0.5, 0.5 - c[1] / c[3] * 0.5];
        if !(su[0] > 0.0 && su[0] < 1.0 && su[1] > 0.0 && su[1] < 1.0) {
            continue;
        }
        let sz = view_depth(tex, su);
        if sz <= 0.0 {
            continue;
        }
        let q = unproject(inv, ndc_of(su), sz);
        let to = sub(q, p);
        let l = length(to);
        if l < 0.0001 || l > radius {
            continue;
        }
        let facing = dot(n, scale(to, 1.0 / l));
        if facing <= 0.0 {
            continue;
        }
        let pc: [f32; 4] =
            core::array::from_fn(|i| m[i] * q[0] + m[4 + i] * q[1] + m[8 + i] * q[2] + m[12 + i]);
        if pc[3] <= 0.0 {
            continue;
        }
        let pu = [pc[0] / pc[3] * 0.5 + 0.5, 0.5 - pc[1] / pc[3] * 0.5];
        if !(pu[0] > 0.0 && pu[0] < ao.gi[1] && pu[1] > 0.0 && pu[1] < ao.gi[2]) {
            continue;
        }
        let light = tex.sample(0, pu, [0.0; 2], [0.0; 2]);
        let near = 1.0 - (l / radius) * (l / radius);
        for i in 0..3 {
            sum[i] += light[i] * facing * near;
        }
    }
    let k = 2.0 / AO_TAPS as f32;
    [
        (sum[0] * k).clamp(0.0, 1.0),
        (sum[1] * k).clamp(0.0, 1.0),
        (sum[2] * k).clamp(0.0, 1.0),
        1.0,
    ]
}

/// The times a reflection's ray halves the step it met a surface in.
pub const SSR_REFINES: usize = 4;

/// The coarser levels of the view's depth a reflection's ray skips empty
/// space by, each half the one below; each texel the nearest of the four
/// under it.
pub const SSR_LEVELS: usize = 4;

/// The texture slots of [`SSR_LEVELS`], finest first; the view's depth
/// itself is slot 6.
pub const SSR_LEVEL_SLOTS: [usize; SSR_LEVELS] = [1, 2, 3, 4];

/// A texel of a coarser level of the view's depth at clip-space `ndc`, its
/// `1 - z` packed: the nearest of the four points of the level below
/// (texture slot 6) at its quarters, nothing where none is a surface.
/// `ao.texel` is the level's own.
pub fn shade_ssr_depth_down(ao: &AoUniforms, ndc: [f32; 2], tex: &dyn SceneTextures) -> [f32; 4] {
    let uv = uv_of(ndc);
    let (hx, hy) = (ao.texel[0] * 0.25, ao.texel[1] * 0.25);
    let mut z = 0.0f32;
    for k in 0..4 {
        let at = [
            uv[0] + if k & 1 == 0 { -hx } else { hx },
            uv[1] + if k & 2 == 0 { -hy } else { hy },
        ];
        z = z.max(view_depth(tex, at));
    }
    pack_depth(1.0 - z)
}

/// The nearest depth level `k` of the view's depth holds at `uv`: the
/// view's own at `0`.
fn nearest_depth(tex: &dyn SceneTextures, k: usize, uv: [f32; 2]) -> f32 {
    match k {
        0 => view_depth(tex, uv),
        k => 1.0 - unpack_depth(tex.sample(SSR_LEVEL_SLOTS[k - 1], uv, [0.0; 2], [0.0; 2])),
    }
}

/// The screen's reflection at the view's texel at clip-space `ndc`: the
/// light the fill before drew (texture slot 0) where the texel's mirror
/// ray meets the view's depth (slot 6), and in alpha how far to trust it.
///
/// The surface and its normal are found as [`shade_ao`] finds them; the
/// ray leaves a hundredth of the distance off it, out to `reach` or the
/// near plane, and is marched on the view, where its depth runs straight,
/// from a texel and a half off its own plus the fill's turn of a texel,
/// in at most `steps` steps through the view's depth and its
/// [`SSR_LEVELS`] coarser levels (slots [`SSR_LEVEL_SLOTS`]): over a cell
/// whose nearest surface it stays in front of it steps to the cell's edge
/// and a level coarser, else a level finer, as far as it stays in front;
/// at the finest it meets the surface where it lies behind it by no more
/// than `thickness` and the texel's length along it, the texel it met it
/// in halved [`SSR_REFINES`] times, and else passes behind. Where it
/// leaves the view or meets nothing, it is not trusted; where it meets a
/// surface it fades out over the outer tenth of the view and the last
/// fifth of its reach. What it met is looked up through `prev_view_proj`
/// where the fill before drew it, inside `bound`.
pub fn shade_ssr(
    frame: &FrameUniforms,
    s: &SsrUniforms,
    ndc: [f32; 2],
    tex: &dyn SceneTextures,
) -> [f32; 4] {
    let inv = &s.inv_view_proj;
    let eye = [frame.camera[0], frame.camera[1], frame.camera[2]];
    let uv = uv_of(ndc);
    let z = view_depth(tex, uv);
    let steps = s.params[2] as i32;
    if z <= 0.0 || steps < 1 {
        return [0.0; 4];
    }
    let p = unproject(inv, ndc, z);
    let n = surface_normal(inv, eye, p, uv, s.texel, tex);
    let d = length(sub(p, eye));
    let v = scale(sub(p, eye), 1.0 / d.max(1e-6));
    let r = sub(v, scale(n, 2.0 * dot(v, n)));
    let from = add(p, scale(n, 0.01 * d));
    let reach = s.params[0];
    let px = [(uv[0] * s.texel[2]).floor(), (uv[1] * s.texel[3]).floor()];
    let noise = 52.982_918 * (0.067_110_56 * px[0] + 0.005_837_15 * px[1]).fract();
    let jitter = (noise.fract() + s.params[3]).fract();
    // The ray on the view, out to its reach or the near plane: where it
    // starts and how it runs, its depth `z / w` straight along it.
    let c0 = frame.clip(from);
    if c0[3] <= SSR_NEAR_W {
        return [0.0; 4];
    }
    let mut c1 = frame.clip(add(from, scale(r, reach)));
    let mut span = 1.0f32;
    if c1[3] < SSR_NEAR_W {
        span = (c0[3] - SSR_NEAR_W) / (c0[3] - c1[3]);
        c1 = core::array::from_fn(|i| c0[i] + (c1[i] - c0[i]) * span);
    }
    let on_view = |c: [f32; 4]| {
        [
            c[0] / c[3] * 0.5 + 0.5,
            0.5 - c[1] / c[3] * 0.5,
            c[2] / c[3],
        ]
    };
    let s0 = on_view(c0);
    let run = sub(on_view(c1), s0);
    let size = [s.texel[2], s.texel[3]];
    let long = ((run[0] * size[0]).powi(2) + (run[1] * size[1]).powi(2)).sqrt();
    if long < 1e-3 {
        return [0.0; 4];
    }
    // As far as it stays on the view.
    let mut end = 1.0f32;
    for a in 0..2 {
        if run[a] > 1e-9 {
            end = end.min((1.0 - s0[a]) / run[a]);
        } else if run[a] < -1e-9 {
            end = end.min(-s0[a] / run[a]);
        }
    }
    let at = |t: f32| [s0[0] + run[0] * t, s0[1] + run[1] * t, s0[2] + run[2] * t];
    // How far along the ray, in the world, share `t` of it on the view is.
    let world = |t: f32| span * reach * t * c0[3] / (t * c0[3] + (1.0 - t) * c1[3]);
    let mut t = (1.5 + jitter) / long;
    let mut level = 0usize;
    let mut met = None;
    for _ in 0..steps {
        if met.is_some() || t >= end {
            break;
        }
        let q = at(t);
        let scale_k = (1u32 << level) as f32;
        let cells = [(size[0] / scale_k).ceil(), (size[1] / scale_k).ceil()];
        let cell = [(q[0] * cells[0]).floor(), (q[1] * cells[1]).floor()];
        // Where it leaves the cell, a hundredth of a texel past its edge.
        let mut out = end;
        for a in 0..2 {
            if run[a] > 1e-9 {
                out = out.min(((cell[a] + 1.0) / cells[a] - s0[a]) / run[a]);
            } else if run[a] < -1e-9 {
                out = out.min((cell[a] / cells[a] - s0[a]) / run[a]);
            }
        }
        let out = out.max(t) + 0.01 / long;
        let centre = [(cell[0] + 0.5) / cells[0], (cell[1] + 0.5) / cells[1]];
        let nearest = nearest_depth(tex, level, centre);
        // Nearer is larger.
        let ray = (s0[2] + run[2] * t).min(s0[2] + run[2] * out);
        if nearest <= 0.0 || ray > nearest {
            t = out;
            level = (level + 1).min(SSR_LEVELS);
        } else if level > 0 {
            if run[2] < 0.0 {
                t = t.max(((nearest - s0[2]) / run[2]).min(out));
            }
            level -= 1;
        } else {
            let sq = unproject(inv, ndc_of(centre), nearest);
            let rq = add(from, scale(r, world(out.min(1.0))));
            let behind = length(sub(rq, eye)) - length(sub(sq, eye));
            if behind <= s.params[1] + (world(out.min(1.0)) - world(t)) {
                met = Some((t, out.min(1.0)));
            } else {
                t = out;
            }
        }
    }
    let Some((mut lo, mut hi)) = met else {
        return [0.0; 4];
    };
    for _ in 0..SSR_REFINES {
        let mid = 0.5 * (lo + hi);
        let q = at(mid);
        let sz = view_depth(tex, [q[0], q[1]]);
        if sz > 0.0 && q[2] < sz {
            hi = mid;
        } else {
            lo = mid;
        }
    }
    let hit = at(hi);
    let su = [hit[0], hit[1]];
    let sz = view_depth(tex, su);
    if sz <= 0.0 {
        return [0.0; 4];
    }
    let q = unproject(inv, ndc_of(su), sz);
    let m = &s.prev_view_proj;
    let pc: [f32; 4] =
        core::array::from_fn(|i| m[i] * q[0] + m[4 + i] * q[1] + m[8 + i] * q[2] + m[12 + i]);
    if pc[3] <= 1e-6 {
        return [0.0; 4];
    }
    let pu = [pc[0] / pc[3] * 0.5 + 0.5, 0.5 - pc[1] / pc[3] * 0.5];
    if !(pu[0] > 0.0 && pu[0] < s.bound[0] && pu[1] > 0.0 && pu[1] < s.bound[1]) {
        return [0.0; 4];
    }
    let edge = su[0].min(1.0 - su[0]).min(su[1]).min(1.0 - su[1]);
    let far = world(hi) / reach.max(1e-6);
    let trust = smoothstep(0.0, 0.1, edge) * (1.0 - smoothstep(0.8, 1.0, far));
    let c = tex.sample(0, pu, [0.0; 2], [0.0; 2]);
    [c[0], c[1], c[2], trust]
}

/// The least clip `w` a reflection's ray is marched to: the near plane's
/// side of the eye.
const SSR_NEAR_W: f32 = 1e-4;

/// The normal of the surface at `p`, the view's texel at `uv`: from the
/// neighbouring texels' points, each axis from the side nearer in depth,
/// facing the eye.
fn surface_normal(
    inv: &[f32; 16],
    eye: [f32; 3],
    p: [f32; 3],
    uv: [f32; 2],
    texel: [f32; 4],
    tex: &dyn SceneTextures,
) -> [f32; 3] {
    let d = length(sub(p, eye));
    let near = |du: f32, dv: f32| {
        let at = [uv[0] + du, uv[1] + dv];
        let z = view_depth(tex, at);
        if z <= 0.0 {
            ([0.0; 3], 0.0)
        } else {
            let q = unproject(inv, ndc_of(at), z);
            (q, length(sub(q, eye)))
        }
    };
    let (tx, ty) = (texel[0], texel[1]);
    let (pl, dl) = near(-tx, 0.0);
    let (pr, dr) = near(tx, 0.0);
    let (pu, du) = near(0.0, -ty);
    let (pd, dd) = near(0.0, ty);
    let ddx = if dr <= 0.0 || (dl > 0.0 && (dl - d).abs() < (dr - d).abs()) {
        sub(p, pl)
    } else {
        sub(pr, p)
    };
    let ddy = if dd <= 0.0 || (du > 0.0 && (du - d).abs() < (dd - d).abs()) {
        sub(p, pu)
    } else {
        sub(pd, p)
    };
    let to_eye = sub(eye, p);
    let mut n = cross(ddx, ddy);
    if length(n) < 1e-12 {
        n = to_eye;
    }
    n = normalize(n);
    if dot(n, to_eye) < 0.0 {
        n = scale(n, -1.0);
    }
    n
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn an_occlusion_texel_keeps_its_distance() {
        for d in [0.05f32, 1.0, 7.5, 120.0, 3000.0] {
            let t = pack_occlusion(0.5, d);
            let back = occlusion_distance(t.map(|v| (v * 255.0).round() / 255.0));
            assert!((back - d).abs() <= d * 0.002 + 1e-3, "{d}: {back}");
        }
        assert_eq!(occlusion_distance(pack_occlusion(1.0, 0.0)), 0.0);
    }

    /// A unit sphere resting on the ground (`y = -1`) five ahead of a
    /// camera at the origin looking down `-z`, its view's depth cast
    /// exactly for each coordinate; a projection of reversed depth with
    /// its near plane at `NEAR`.
    struct Resting;

    const NEAR: f32 = 0.1;
    const FOCAL: f32 = 1.0;

    impl Resting {
        fn ray(ndc: [f32; 2]) -> [f32; 3] {
            normalize([ndc[0] / FOCAL, ndc[1] / FOCAL, -1.0])
        }

        /// What the ray from the eye along `d` meets first, if anything.
        fn hit(o: [f32; 3], d: [f32; 3]) -> Option<f32> {
            let c = [0.0, 0.0, -5.0];
            let oc = sub(o, c);
            let b = dot(oc, d);
            let disc = b * b - (dot(oc, oc) - 1.0);
            let mut t = f32::MAX;
            if disc >= 0.0 {
                let near = -b - disc.sqrt();
                if near > 1e-4 {
                    t = near;
                }
            }
            if d[1] < 0.0 {
                let g = (-1.0 - o[1]) / d[1];
                if g > 1e-4 {
                    t = t.min(g);
                }
            }
            (t < f32::MAX).then_some(t)
        }

        fn inv() -> [f32; 16] {
            let mut m = [0.0; 16];
            m[0] = 1.0 / FOCAL;
            m[5] = 1.0 / FOCAL;
            m[11] = 1.0 / NEAR;
            m[14] = -1.0;
            m
        }
    }

    impl SceneTextures for Resting {
        fn sample(&self, _: usize, uv: [f32; 2], _: [f32; 2], _: [f32; 2]) -> [f32; 4] {
            let d = Resting::ray(ndc_of(uv));
            match Resting::hit([0.0; 3], d) {
                Some(t) => crate::scene::pack_depth(1.0 - NEAR / (t * -d[2])),
                None => crate::scene::pack_depth(1.0),
            }
        }
    }

    /// The share of the cosine-weighted hemisphere over the ground at `p`
    /// the sphere leaves open, by rays.
    fn open_over(p: [f32; 3]) -> f32 {
        let (mut open, n) = (0.0, 64);
        for i in 0..n {
            for j in 0..n {
                let (u, w) = ((i as f32 + 0.5) / n as f32, (j as f32 + 0.5) / n as f32);
                let (r, a) = (u.sqrt(), w * core::f32::consts::TAU);
                let d = [r * a.cos(), (1.0 - u).sqrt(), r * a.sin()];
                if Resting::hit(p, d).is_none_or(|t| t > 4.0) {
                    open += 1.0;
                }
            }
        }
        open / (n * n) as f32
    }

    #[test]
    fn the_horizons_occlude_as_rays_do() {
        let frame = FrameUniforms::default();
        let size = 512.0;
        let search = |slices: f32, steps: f32| AoUniforms {
            inv_view_proj: Resting::inv(),
            params: [4.0, 0.0, 0.0, slices],
            texel: [1.0 / size, 1.0 / size, size, size],
            gi: [0.0, 0.0, 0.0, steps],
            ..AoUniforms::default()
        };
        // At the centre of the texel there, as a fragment is.
        let at = |ao: &AoUniforms, p: [f32; 3]| {
            let c = [p[0] / -p[2] * FOCAL, p[1] / -p[2] * FOCAL];
            let c = ndc_of(level_point(0, uv_of(c), [size, size]));
            shade_ao(&frame, ao, c, &Resting)[0]
        };
        // In front of the sphere and beside it, within the radius: about
        // as open as rays find it, nearer the finer the search, within the
        // texels its taps read; a horizon takes the sphere beside a point
        // as deep as its silhouette, so a little darker there.
        let fine = search(16.0, 32.0);
        for (p, within) in [
            ([0.0, -1.0, -3.9], 0.05),
            ([0.0, -1.0, -3.0], 0.04),
            ([1.1, -1.0, -5.0], 0.09),
        ] {
            let (got, rays) = (at(&fine, p), open_over(p));
            assert!((got - rays).abs() <= within, "{p:?}: {got} against {rays}");
        }
        let medium = search(2.0, 4.0);
        let p = [0.0, -1.0, -3.9];
        let (got, rays) = (at(&medium, p), open_over(p));
        assert!((got - rays).abs() <= 0.11, "{got} against {rays}");
        // Beyond the radius, open.
        assert_eq!(at(&medium, [3.5, -1.0, -4.0]), 1.0);
    }

    /// Texels sampled nearest, clamped to the edge.
    struct Grid {
        size: [usize; 2],
        texels: Vec<[f32; 4]>,
    }

    impl Grid {
        /// `size` texels of `f` at each one's centre.
        fn of(size: [usize; 2], f: impl Fn([f32; 2]) -> [f32; 4]) -> Grid {
            let mut texels = Vec::with_capacity(size[0] * size[1]);
            for y in 0..size[1] {
                for x in 0..size[0] {
                    let uv = [
                        (x as f32 + 0.5) / size[0] as f32,
                        (y as f32 + 0.5) / size[1] as f32,
                    ];
                    texels.push(f(uv));
                }
            }
            Grid { size, texels }
        }

        fn at(&self, uv: [f32; 2]) -> [f32; 4] {
            let texel = |t: f32, n: usize| ((t * n as f32).floor().max(0.0) as usize).min(n - 1);
            self.texels[texel(uv[1], self.size[1]) * self.size[0] + texel(uv[0], self.size[0])]
        }
    }

    /// The view's depth in slot 6 and its coarser levels in their slots.
    struct Pyramid(Vec<Grid>);

    impl SceneTextures for Pyramid {
        fn sample(&self, slot: usize, uv: [f32; 2], _: [f32; 2], _: [f32; 2]) -> [f32; 4] {
            let level = match slot {
                6 => 0,
                s => {
                    1 + AO_LEVEL_SLOTS
                        .iter()
                        .position(|&l| l == s)
                        .expect("a level")
                }
            };
            self.0[level].at(uv)
        }
    }

    /// `ao`'s view of [`Resting`], `size` texels square, with each coarser
    /// level made from the one before by [`shade_ao_depth_down`].
    fn pyramid(frame: &FrameUniforms, ao: &AoUniforms, size: usize) -> Pyramid {
        let mut levels = vec![Grid::of([size; 2], |uv| {
            Resting.sample(6, uv, [0.0; 2], [0.0; 2])
        })];
        let mut n = size;
        for _ in 0..AO_LEVELS {
            n = n.div_ceil(2);
            let finer = Pyramid(vec![levels.pop().expect("a level")]);
            let block = AoUniforms {
                texel: [1.0 / n as f32, 1.0 / n as f32, n as f32, n as f32],
                ..*ao
            };
            let level = Grid::of([n; 2], |uv| {
                shade_ao_depth_down(frame, &block, ndc_of(uv), &finer)
            });
            levels.extend(finer.0);
            levels.push(level);
        }
        Pyramid(levels)
    }

    #[test]
    fn far_taps_on_the_coarser_levels_occlude_as_rays_do() {
        let frame = FrameUniforms::default();
        let size = 512;
        let n = size as f32;
        let ao = AoUniforms {
            inv_view_proj: Resting::inv(),
            params: [4.0, 0.0, 0.0, 16.0],
            texel: [1.0 / n, 1.0 / n, n, n],
            gi: [0.0, 0.0, 0.0, 32.0],
            ..AoUniforms::default()
        };
        let levels = pyramid(&frame, &ao, size);
        // The radius spans more texels than the finest level is read for.
        let p = [0.0f32, -1.0, -3.0];
        let c = [p[0] / -p[2] * FOCAL, p[1] / -p[2] * FOCAL];
        let across = unproject(&ao.inv_view_proj, [c[0] + 2.0 / n, c[1]], NEAR / 3.0);
        let reach = 4.0 / length(sub(across, p));
        assert!(ao_level(reach.min(AO_REACH)) == AO_LEVELS, "{reach}");
        // Each level read where its texels' depths lie.
        let ideal = Pyramid(
            [512usize, 256, 128, 64]
                .map(|n| Grid::of([n; 2], |uv| Resting.sample(6, uv, [0.0; 2], [0.0; 2])))
                .into_iter()
                .collect(),
        );
        // About as open as rays find it, and as levels holding the depth at
        // their texels' centres find it.
        for (p, within) in [
            ([0.0, -1.0, -3.9], 0.05),
            ([0.0, -1.0, -3.0], 0.04),
            ([1.1, -1.0, -5.0], 0.09),
        ] {
            // The centre of the texel there, as a fragment is.
            let c = [p[0] / -p[2] * FOCAL, p[1] / -p[2] * FOCAL];
            let c = ndc_of(level_point(0, uv_of(c), [n, n]));
            let got = shade_ao(&frame, &ao, c, &levels)[0];
            let rays = open_over(p);
            assert!((got - rays).abs() <= within, "{p:?}: {got} against {rays}");
            let exact = shade_ao(&frame, &ao, c, &ideal)[0];
            assert!((got - exact).abs() <= 0.005, "{p:?}: {got} against {exact}");
        }
    }

    #[test]
    fn a_coarser_level_keeps_the_far_surface_over_a_near_speck() {
        let frame = FrameUniforms::default();
        let ao = AoUniforms {
            inv_view_proj: Resting::inv(),
            params: [0.5, 0.0, 0.0, 2.0],
            texel: [1.0, 1.0, 1.0, 1.0],
            ..AoUniforms::default()
        };
        // Clip depth of a surface `t` ahead.
        let z = |t: f32| NEAR / t;
        let depth_of = |t: Option<f32>| pack_depth(1.0 - t.map_or(0.0, z));
        let level = |near: [Option<f32>; 4]| {
            let finer = Pyramid(vec![Grid {
                size: [2, 2],
                texels: near.map(depth_of).to_vec(),
            }]);
            // A level of one texel over the finer one's four.
            1.0 - unpack_depth(shade_ao_depth_down(&frame, &ao, ndc_of([0.5, 0.5]), &finer))
        };
        let wall = Some(10.0);
        // A speck far in front of a wall: the wall.
        let got = level([Some(2.0), wall, wall, wall]);
        assert!((got - z(10.0)).abs() < 1e-5, "{got}");
        // Surfaces within the falloff of each other: about their mean.
        let got = level([Some(9.9), wall, wall, wall]);
        assert!(got > z(10.0) && got < z(9.9), "{got}");
        // The sky through some: the surfaces; through all: none.
        assert!((level([None, wall, None, wall]) - z(10.0)).abs() < 1e-5);
        assert_eq!(level([None; 4]), 0.0);
    }
}
