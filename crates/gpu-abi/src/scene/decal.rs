//! Decals as every backend's decal program draws them: a box whose back
//! faces find the opaque surfaces inside it through the view's depth and
//! lay a picture over them, projected down the box, lit as they are. Every
//! backend computes these expressions, in the same order.

use core::f32::consts::PI;

use super::particles::depth_along;
use super::post::sun_reach;
use super::shade::{fog_amount, ggx, sh_irradiance, smith, tonemap};
use super::{
    FrameUniforms, MATERIAL_NORMAL_MAP, MATERIAL_UNMAPPED, MaterialUniforms, MeshFragment,
    SceneTextures, add, cross, dot, length, normalize, scale, sub,
};
use crate::scene::shade::PAST_WHITE;

/// How far from the box's top and bottom faces a decal fades out, a share
/// of its half height.
const DEPTH_FADE: f32 = 0.2;

/// The inverse of the affine `rows` (three rows of a linear part and a
/// translation): world points into its space. A degenerate one maps every
/// point outside the box.
pub fn affine_inverse(rows: &[[f32; 4]; 3]) -> [[f32; 4]; 3] {
    let [a, b, c] = rows.map(|r| [r[0], r[1], r[2]]);
    let t = [rows[0][3], rows[1][3], rows[2][3]];
    // The cofactors' transpose over the determinant.
    let c0 = cross(b, c);
    let c1 = cross(c, a);
    let c2 = cross(a, b);
    let det = dot(a, c0);
    if det.abs() < 1e-12 {
        return [[0.0, 0.0, 0.0, 2.0]; 3];
    }
    let k = 1.0 / det;
    let inv = [
        [c0[0] * k, c1[0] * k, c2[0] * k],
        [c0[1] * k, c1[1] * k, c2[1] * k],
        [c0[2] * k, c1[2] * k, c2[2] * k],
    ];
    inv.map(|r| [r[0], r[1], r[2], -dot(r, t)])
}

#[inline]
fn apply(m: &[[f32; 4]; 3], p: [f32; 3]) -> [f32; 3] {
    m.map(|r| r[0] * p[0] + r[1] * p[1] + r[2] * p[2] + r[3])
}

/// Where along the ray from the eye `dir` (a unit vector) through the
/// texel holding `here` the view's depth lies; `None` where nothing does.
fn scene_point(
    frame: &FrameUniforms,
    tex: &dyn SceneTextures,
    here: [f32; 2],
    texel: [f32; 2],
    eye: [f32; 3],
    dir: [f32; 3],
) -> Option<[f32; 3]> {
    depth_along(frame, tex, here, texel, eye, scale(dir, -1.0)).map(|t| add(eye, scale(dir, t)))
}

/// The color of decal fragment `f` in `material` (its picture, slot 0, and
/// normal map, slot 2), premultiplied; `inverse` the box's world-to-box
/// affine ([`affine_inverse`] of its instance). `None` where nothing lies
/// in the box there.
///
/// The view's depth at the pixel (slot 9) gives the opaque surface behind
/// the box's back face; within the box, it takes the picture at its `x`
/// and `z`, faded toward the box's top and bottom and where the surface
/// turns from the box's `y` between `layers[0]` and `layers[1]` (cosines).
/// The surface's normal is its change across the pixel to its right and
/// below, turned by the normal map in the box's `x` and `z`; lit by the
/// sun (one tap of the shadow atlas, slot 6) with a GGX highlight of the
/// material's roughness, and the sky, exposed, tone mapped and fogged as a
/// mesh is.
pub fn shade_decal(
    frame: &FrameUniforms,
    material: &MaterialUniforms,
    f: &MeshFragment,
    inverse: &[[f32; 4]; 3],
    tex: &dyn SceneTextures,
) -> Option<[f32; 4]> {
    let texel = [frame.occlusion[1], frame.occlusion[2]];
    let here = [f.pixel[0] * texel[0], f.pixel[1] * texel[1]];
    let eye = [frame.camera[0], frame.camera[1], frame.camera[2]];
    let ray = |w: [f32; 3]| normalize(sub(w, eye));
    let p = scene_point(frame, tex, here, texel, eye, ray(f.world))?;
    let local = apply(inverse, p);
    if local.iter().any(|v| v.abs() > 1.0) {
        return None;
    }
    // The surface and the picture at the pixels to the right and below.
    let beside = |dw: [f32; 3], dp: [f32; 2]| {
        scene_point(
            frame,
            tex,
            [here[0] + dp[0], here[1] + dp[1]],
            texel,
            eye,
            ray(add(f.world, dw)),
        )
        .unwrap_or(p)
    };
    let p_dx = sub(beside(f.world_dx, [texel[0], 0.0]), p);
    let p_dy = sub(beside(f.world_dy, [0.0, texel[1]]), p);
    let uv_of = |l: [f32; 3]| [l[0] * 0.5 + 0.5, 0.5 - l[2] * 0.5];
    let uv = uv_of(local);
    let at = |d: [f32; 3]| {
        let l = apply(inverse, add(p, d));
        let u = uv_of(l);
        [u[0] - uv[0], u[1] - uv[1]]
    };
    let (uv_dx, uv_dy) = (at(p_dx), at(p_dy));
    let bits = material.flags();
    let sample = |slot: usize| {
        if bits & (MATERIAL_UNMAPPED << slot) != 0 {
            return [1.0; 4];
        }
        tex.sample(slot, uv, uv_dx, uv_dy)
    };
    let tint_a = f.color[3];
    if tint_a <= 0.0 {
        return None;
    }
    let picture = sample(0);
    let base: [f32; 4] = core::array::from_fn(|i| {
        let tint = if i < 3 { f.color[i] / tint_a } else { tint_a };
        picture[i] * material.base_color[i] * tint
    });
    // The surface's normal, toward the eye; how far it turns from the
    // box's up.
    let to_eye = scale(ray(p), -1.0);
    let mut n_s = cross(p_dx, p_dy);
    if length(n_s) < 1e-12 {
        n_s = to_eye;
    }
    n_s = normalize(n_s);
    if dot(n_s, to_eye) < 0.0 {
        n_s = scale(n_s, -1.0);
    }
    // The ways the box's x and y grow in the world.
    let r = |k: usize| [inverse[k][0], inverse[k][1], inverse[k][2]];
    let up = normalize(r(1));
    let [from, to, _, _] = material.layers;
    let facing = ((dot(n_s, up) - from) / (to - from).max(1e-4)).clamp(0.0, 1.0);
    let edge = ((1.0 - local[1].abs()) / DEPTH_FADE).clamp(0.0, 1.0);
    let alpha = base[3] * facing * edge;
    if alpha <= 0.0 {
        return None;
    }
    // Its normal map, across the box's x and z on the surface.
    let mut n = n_s;
    if bits & MATERIAL_NORMAL_MAP != 0 {
        let m = sample(2);
        let k = material.params[2];
        let tn = [
            (m[0] * 2.0 - 1.0) * k,
            (m[1] * 2.0 - 1.0) * k,
            m[2] * 2.0 - 1.0,
        ];
        let across = r(0);
        let t = sub(across, scale(n_s, dot(n_s, across)));
        if length(t) > 1e-6 {
            let t = normalize(t);
            let b = cross(n_s, t);
            n = normalize(add(
                add(scale(t, tn[0]), scale(b, tn[1])),
                scale(n_s, tn[2]),
            ));
        }
    }
    // Lit as the surface is.
    let albedo = [base[0], base[1], base[2]];
    let roughness = material.params[1].clamp(0.045, 1.0);
    let a2 = roughness.powi(4);
    let l = [frame.light_dir[0], frame.light_dir[1], frame.light_dir[2]];
    let sun = frame.light_dir[3];
    let nl = dot(n, l).max(0.0);
    let nv = dot(n, to_eye).max(1e-4);
    let mut c = [0.0f32; 3];
    if sun > 0.0 && nl > 0.0 {
        let shadow = sun_reach(frame, p, tex, 6);
        let h = normalize(add(l, to_eye));
        let nh = dot(n, h).max(0.0);
        let vh = dot(to_eye, h).max(0.0);
        let fresnel = 0.04 + 0.96 * (1.0 - vh).powf(5.0);
        let spec = ggx(nh, a2) * smith(nv, nl, a2) * PI;
        let e = sun * nl * shadow;
        for (i, v) in c.iter_mut().enumerate() {
            *v = (fresnel * spec + (1.0 - fresnel) * albedo[i]) * frame.light_color[i] * e;
        }
    }
    let sky = sh_irradiance(&frame.sh, n);
    for (i, v) in c.iter_mut().enumerate() {
        *v += albedo[i] * sky[i] * frame.ambient[0];
    }
    let hdr = frame.past_white();
    let mut c = c.map(|v| v * frame.camera[3]);
    if !hdr {
        c = tonemap(c);
    }
    let fog = fog_amount(frame, length(sub(p, eye)), eye[1], p[1]);
    for (i, v) in c.iter_mut().enumerate() {
        *v += (frame.fog[i] - *v) * fog;
    }
    let c = c.map(|v| v.clamp(0.0, if hdr { PAST_WHITE } else { 1.0 }));
    Some([c[0] * alpha, c[1] * alpha, c[2] * alpha, alpha])
}
