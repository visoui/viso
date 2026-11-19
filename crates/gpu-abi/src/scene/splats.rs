//! Gaussian splats as every backend's splat program draws them: each a
//! three-dimensional Gaussian (a centre, a covariance, a color and an
//! opacity) projected to the ellipse it covers in the target, drawn as a
//! quad over it, its alpha falling off as the Gaussian does, blended back
//! to front.
//!
//! A splat is an instance of the program ([`splat_instance`]), a cloud's
//! splats a buffer of them in the order they are drawn, placed in the
//! world by the cloud's affine ([`SplatUniforms`]). Every backend computes
//! these expressions, in the same order.

use super::shade::untonemap;
use super::{FrameUniforms, MeshFragment, SceneInstance, dot};

/// How far out a splat's quad reaches, in its standard deviations.
pub const SPLAT_REACH: f32 = 3.0;

/// What a splat's footprint is widened by, in pixels squared along each
/// axis of the target: so none is thinner than a pixel and drops out
/// between them.
pub const SPLAT_DILATION: f32 = 0.3;

/// The longest a splat's quad reaches from its centre, in pixels.
pub const SPLAT_MAX_RADIUS: f32 = 1024.0;

/// The least alpha a splat's fragment is drawn with: past where its alpha
/// falls below this, it covers nothing.
pub const SPLAT_LEAST_ALPHA: f32 = 1.0 / 255.0;

/// The least alpha a casting splat's fragment is kept with: the lowest
/// of the 4 × 4 thresholds [`shade_splat_depth`] keeps it by. A caster's
/// quad reaches no farther than where its alpha falls below this.
pub const SPLAT_LEAST_CAST: f32 = 1.0 / 32.0;

/// The nearest a splat's centre is drawn to the eye, in clip space's `w`.
const SPLAT_NEAR: f32 = 1e-4;

/// A splat cloud's uniform block, uniform slot 1 of a
/// [`SceneProgram::Splats`](super::SceneProgram::Splats) draw. 64 bytes.
#[derive(Debug, Clone, Copy, PartialEq, Default)]
#[repr(C)]
pub struct SplatUniforms {
    /// The cloud's affine, its three rows: its splats' points to the
    /// world's.
    pub rows: [[f32; 4]; 3],
    /// What its splats' colors and opacities are multiplied by, linear and
    /// straight.
    pub tint: [f32; 4],
}

/// One instance of the splat program: a splat at `position`, its standard
/// deviations `scale` along its axes turned by the quaternion `rotation`
/// (`x`, `y`, `z`, `w`), in `color`, linear, its alpha the opacity. Its
/// first row holds its centre and opacity, the next two its covariance's
/// upper triangle (`xx xy xz yy`, `yz zz`), its color its color.
pub fn splat_instance(
    position: [f32; 3],
    scale: [f32; 3],
    rotation: [f32; 4],
    color: [f32; 4],
) -> SceneInstance {
    let len = (rotation[0] * rotation[0]
        + rotation[1] * rotation[1]
        + rotation[2] * rotation[2]
        + rotation[3] * rotation[3])
        .sqrt();
    let [x, y, z, w] = if len > 0.0 {
        rotation.map(|c| c / len)
    } else {
        [0.0, 0.0, 0.0, 1.0]
    };
    let turn = [
        [
            1.0 - 2.0 * (y * y + z * z),
            2.0 * (x * y - w * z),
            2.0 * (x * z + w * y),
        ],
        [
            2.0 * (x * y + w * z),
            1.0 - 2.0 * (x * x + z * z),
            2.0 * (y * z - w * x),
        ],
        [
            2.0 * (x * z - w * y),
            2.0 * (y * z + w * x),
            1.0 - 2.0 * (x * x + y * y),
        ],
    ];
    // The turn by the scales: its covariance is it by its transpose.
    let m: [[f32; 3]; 3] =
        core::array::from_fn(|i| core::array::from_fn(|j| turn[i][j] * scale[j]));
    let cov = |i: usize, j: usize| dot(m[i], m[j]);
    SceneInstance {
        rows: [
            [position[0], position[1], position[2], color[3]],
            [cov(0, 0), cov(0, 1), cov(0, 2), cov(1, 1)],
            [cov(1, 2), cov(2, 2), 0.0, 0.0],
        ],
        color: [color[0], color[1], color[2], 1.0],
        motion: [0.0; 4],
    }
}

/// A template vertex of a splat placed: where it lands in clip space, its
/// point in the splat's standard deviations along its ellipse's axes, and
/// its color and opacity.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct SplatVertex {
    pub clip: [f32; 4],
    pub local: [f32; 2],
    pub color: [f32; 4],
}

/// Template vertex `corner` (its `x` and `y`, each `-1` or `1`) of splat
/// `inst` ([`splat_instance`]) of the cloud `s` under `frame`; `None` where
/// it shows nowhere (too faint, behind the eye or off the target).
///
/// The splat's covariance is carried to the world by the cloud's affine
/// and to the target's pixels by the projection's derivative at its
/// centre, widened by [`SPLAT_DILATION`]; the quad spans the ellipse to
/// [`SPLAT_REACH`] deviations along its axes, or to where its alpha falls
/// below [`SPLAT_LEAST_ALPHA`] if sooner, at the depth of its centre.
pub fn splat_vertex(
    frame: &FrameUniforms,
    s: &SplatUniforms,
    inst: &SceneInstance,
    corner: [f32; 2],
) -> Option<SplatVertex> {
    splat_vertex_above(frame, s, inst, corner, SPLAT_LEAST_ALPHA)
}

/// [`splat_vertex`] for a splat drawn where its alpha is at least
/// `least`: none fainter, its quad no wider than where it falls below.
/// A caster's is [`SPLAT_LEAST_CAST`].
pub fn splat_vertex_above(
    frame: &FrameUniforms,
    s: &SplatUniforms,
    inst: &SceneInstance,
    corner: [f32; 2],
    least: f32,
) -> Option<SplatVertex> {
    let [i0, i1, i2] = inst.rows;
    let opacity = i0[3] * s.tint[3];
    if opacity < least {
        return None;
    }
    let [r0, r1, r2] = s.rows;
    let p = [i0[0], i0[1], i0[2]];
    let world = [
        r0[0] * p[0] + r0[1] * p[1] + r0[2] * p[2] + r0[3],
        r1[0] * p[0] + r1[1] * p[1] + r1[2] * p[2] + r1[3],
        r2[0] * p[0] + r2[1] * p[1] + r2[2] * p[2] + r2[3],
    ];
    let c = frame.clip(world);
    if c[3] < SPLAT_NEAR {
        return None;
    }
    let ndc = [c[0] / c[3], c[1] / c[3]];
    // The projection's derivative at the centre, in pixels (up the target),
    // carried back through the cloud's affine.
    let size = [1.0 / frame.occlusion[1], 1.0 / frame.occlusion[2]];
    let vp = &frame.view_proj;
    let kx = size[0] * 0.5 / c[3];
    let ky = size[1] * 0.5 / c[3];
    let jx = [
        (vp[0] - ndc[0] * vp[3]) * kx,
        (vp[4] - ndc[0] * vp[7]) * kx,
        (vp[8] - ndc[0] * vp[11]) * kx,
    ];
    let jy = [
        (vp[1] - ndc[1] * vp[3]) * ky,
        (vp[5] - ndc[1] * vp[7]) * ky,
        (vp[9] - ndc[1] * vp[11]) * ky,
    ];
    let back = |j: [f32; 3]| {
        [
            j[0] * r0[0] + j[1] * r1[0] + j[2] * r2[0],
            j[0] * r0[1] + j[1] * r1[1] + j[2] * r2[1],
            j[0] * r0[2] + j[1] * r1[2] + j[2] * r2[2],
        ]
    };
    let (gx, gy) = (back(jx), back(jy));
    // The covariance's rows.
    let c0 = [i1[0], i1[1], i1[2]];
    let c1 = [i1[1], i1[3], i2[0]];
    let c2 = [i1[2], i2[0], i2[1]];
    let sx = [dot(c0, gx), dot(c1, gx), dot(c2, gx)];
    let a = dot(gx, sx) + SPLAT_DILATION;
    let b = dot(gy, sx);
    let sy = [dot(c0, gy), dot(c1, gy), dot(c2, gy)];
    let d = dot(gy, sy) + SPLAT_DILATION;
    // Its ellipse's axes: the footprint's eigenvectors.
    let mid = 0.5 * (a + d);
    let rad = (0.25 * (a - d) * (a - d) + b * b).sqrt();
    let l1 = mid + rad;
    let l2 = (mid - rad).max(0.01);
    let mut dir = if a >= d { [1.0, 0.0] } else { [0.0, 1.0] };
    if b.abs() > 1e-9 {
        let e = [b, l1 - a];
        let len = (e[0] * e[0] + e[1] * e[1]).sqrt();
        dir = [e[0] / len, e[1] / len];
    }
    let reach = SPLAT_REACH.min((2.0 * (opacity / least).log2() * core::f32::consts::LN_2).sqrt());
    let (s1, s2) = (l1.sqrt(), l2.sqrt());
    let e1 = (s1 * reach).min(SPLAT_MAX_RADIUS);
    let e2 = (s2 * reach).min(SPLAT_MAX_RADIUS);
    // Wholly off the target.
    if ndc[0].abs() - e1 * 2.0 / size[0] > 1.0 || ndc[1].abs() - e1 * 2.0 / size[1] > 1.0 {
        return None;
    }
    let [cx, cy] = corner;
    let off = [
        dir[0] * cx * e1 - dir[1] * cy * e2,
        dir[1] * cx * e1 + dir[0] * cy * e2,
    ];
    Some(SplatVertex {
        clip: [
            ndc[0] + off[0] * 2.0 / size[0],
            ndc[1] + off[1] * 2.0 / size[1],
            c[2] / c[3],
            1.0,
        ],
        local: [cx * e1 / s1, cy * e2 / s2],
        color: [
            inst.color[0] * s.tint[0],
            inst.color[1] * s.tint[1],
            inst.color[2] * s.tint[2],
            opacity,
        ],
    })
}

/// The color of splat fragment `f`, premultiplied: `f.uv` its point in the
/// splat's deviations ([`SplatVertex::local`]), `f.tangent` its color and
/// opacity. Its alpha falls off as the Gaussian does, none below
/// [`SPLAT_LEAST_ALPHA`]. Unlit and unfogged, its light captured: in a
/// picture past white, the light that tone maps to its color.
pub fn shade_splat(frame: &FrameUniforms, f: &MeshFragment) -> Option<[f32; 4]> {
    let [u, v] = f.uv;
    let a = (f.tangent[3] * (-0.5 * (u * u + v * v)).exp()).min(1.0);
    if a < SPLAT_LEAST_ALPHA {
        return None;
    }
    let mut c = [f.tangent[0], f.tangent[1], f.tangent[2]];
    if frame.past_white() {
        c = untonemap(c);
    }
    Some([c[0] * a, c[1] * a, c[2] * a, a])
}

/// What a splat's threshold is offset by when it casts: one of 16, from
/// its centre in its cloud (`inst.rows[0]`), so splats that overlap keep
/// different texels and together cover as their opacities compound, the
/// same for the splat whichever order its cloud is sorted in.
pub fn splat_seed(inst: &SceneInstance) -> f32 {
    let [x, y, z, _] = inst.rows[0];
    let h = x * 12.9898 + y * 78.233 + z * 37.719;
    ((h - h.floor()) * 16.0).floor()
}

/// The shadow atlas texel of splat fragment `f` drawn as a caster
/// ([`SceneProgram::SplatDepth`](super::SceneProgram::SplatDepth)): `f.uv`
/// its point in the splat's deviations, `f.tangent` its centre's clip
/// depth, its [`splat_seed`] and, in `w`, its opacity. Kept where its
/// alpha passes the 4 × 4 ordered threshold at its pixel, offset by the
/// seed; the [`pack_depth`](super::pack_depth)ed depth of its centre.
pub fn shade_splat_depth(f: &MeshFragment) -> Option<[f32; 4]> {
    let [u, v] = f.uv;
    let a = (f.tangent[3] * (-0.5 * (u * u + v * v)).exp()).min(1.0);
    let (x, y) = (f.pixel[0] as u32 & 3, f.pixel[1] as u32 & 3);
    let k = x ^ y;
    let order = ((k & 1) << 3) | ((y & 1) << 2) | ((k >> 1) & 1) << 1 | ((y >> 1) & 1);
    let seed = (f.tangent[1] + 0.5).floor() as u32;
    let threshold = ((order + seed) & 15) as f32;
    if a <= (threshold + 0.5) / 16.0 {
        return None;
    }
    Some(super::pack_depth(1.0 - f.tangent[0]))
}

#[cfg(test)]
mod tests;
