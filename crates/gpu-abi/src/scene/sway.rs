//! Plants, trees and cloth swayed by the frame's wind, as every backend's
//! vertex stage moves them, in the same order.

use super::{FrameUniforms, MaterialUniforms};

/// How far a plant's leaves shiver at most, a share of its height.
const SHIVER: f32 = 0.03;

/// How far above its height a plant still bends more, a share of it.
const TOP: f32 = 1.5;

/// How a swayed vertex's push changes across the surface about it: what
/// [`bend_normal`] turns its normal by.
#[derive(Debug, Clone, Copy, Default, PartialEq)]
pub struct Bend {
    /// The push's change per unit of distance in the world, but for what
    /// `along_v` holds.
    pub grad: [f32; 3],
    /// Its change per unit of distance along the surface toward where the
    /// texture coordinates' `v` grows, cloth's `v` spanning its length.
    pub along_v: f32,
    /// The way it pushes: the wind's, level, `[x, z]`.
    pub wind: [f32; 2],
}

/// `world`, a vertex of an instance at `origin` in `material` (its first
/// texture coordinates `uv`), where the frame's wind blows it, and how its
/// push changes about it: the bend [`bend_normal`] turns its normal by.
///
/// A plant or a tree bends along the wind by the square of how high the
/// vertex stands over the origin as a share of its height, so its foot
/// stays and its top moves most, swinging with the gusts that pass over
/// where it stands; its leaves shiver, each vertex on its own. Cloth bends
/// by the square of its texture coordinates' `v` instead, `0` where it
/// hangs from, and the gusts run across it as waves: its bend grows along
/// `v` and with the waves' slope.
pub fn sway(
    frame: &FrameUniforms,
    material: &MaterialUniforms,
    origin: [f32; 3],
    world: [f32; 3],
    uv: [f32; 2],
) -> ([f32; 3], Bend) {
    sway_in(&frame.wind, material.sway, origin, world, uv)
}

/// [`sway`] in the wind whose rows of the frame's block are `wind`, by
/// a material's `sway` row: where the motion program finds the vertex now
/// and a fill ago.
pub fn sway_in(
    wind: &[[f32; 4]; 2],
    sway: [f32; 4],
    origin: [f32; 3],
    world: [f32; 3],
    uv: [f32; 2],
) -> ([f32; 3], Bend) {
    let [dx, dz, strength, k] = wind[0];
    let [gusts, flutter, _, _] = wind[1];
    let [amount, height, leaves, cloth] = sway;
    if strength <= 0.0 {
        return (world, Bend::default());
    }
    let height = height.max(0.001);
    let rise = (world[1] - origin[1]) / height;
    let (reach, at) = if cloth > 0.5 {
        (uv[1].clamp(0.0, 1.0), world)
    } else {
        (rise.clamp(0.0, TOP), origin)
    };
    let phase = k * (dx * at[0] + dz * at[2]) - gusts;
    let gust = phase.sin() * 0.5 + 0.5;
    // The push's change: a plant's per unit of height; cloth's along `v`,
    // and across the gusts' waves.
    let mut bend = Bend {
        wind: [dx, dz],
        ..Bend::default()
    };
    if cloth > 0.5 {
        bend.along_v = strength * amount * (0.4 + 0.6 * gust) * 2.0 * reach;
        let ripple = strength * amount * height * 0.3 * k * phase.cos() * reach * reach;
        bend.grad = [dx * ripple, 0.0, dz * ripple];
    } else if rise > 0.0 && rise < TOP {
        bend.grad[1] = strength * amount * (0.4 + 0.6 * gust) * 2.0 * rise;
    }
    let push = strength * amount * height * (0.4 + 0.6 * gust) * reach * reach;
    let shiver = (flutter + (world[0] * 1.7 + world[1] * 2.3 + world[2] * 1.3) * 2.0).sin()
        * leaves
        * strength
        * height
        * SHIVER
        * reach;
    (
        [
            world[0] + dx * (push + shiver),
            world[1] + shiver * 0.5,
            world[2] + dz * (push + shiver),
        ],
        bend,
    )
}

/// How far at most [`sway`] moves a vertex of `material` in a wind of
/// `strength`, in world units: what a culling box grows by. `0.0` for a
/// material that does not sway.
pub fn sway_reach(material: &MaterialUniforms, strength: f32) -> f32 {
    if material.flags() & super::MATERIAL_SWAY == 0 || strength <= 0.0 {
        return 0.0;
    }
    let [amount, height, leaves, cloth] = material.sway;
    let top = if cloth > 0.5 { 1.0 } else { TOP };
    strength * height.max(0.001) * (amount.abs() * top * top + leaves.abs() * SHIVER * top)
}

/// Normal `n` of a surface, its tangent `t` with its handedness in `w`,
/// whose points `sway` pushed by as much as `bend` holds: the push shears
/// the surface along the wind, so its normals tilt back along the push's
/// change by as much as they faced the wind. Along the bitangent the
/// texture's `v` falls. Not normalized, as `n` need not be.
#[inline]
pub fn bend_normal(n: [f32; 3], t: [f32; 4], bend: Bend) -> [f32; 3] {
    let mut g = bend.grad;
    if bend.along_v != 0.0 {
        let b = [
            n[1] * t[2] - n[2] * t[1],
            n[2] * t[0] - n[0] * t[2],
            n[0] * t[1] - n[1] * t[0],
        ];
        let l = (b[0] * b[0] + b[1] * b[1] + b[2] * b[2]).sqrt();
        if l > 1e-6 {
            let k = bend.along_v * t[3] / l;
            g = core::array::from_fn(|i| g[i] - b[i] * k);
        }
    }
    let faced = bend.wind[0] * n[0] + bend.wind[1] * n[2];
    core::array::from_fn(|i| n[i] - g[i] * faced)
}
