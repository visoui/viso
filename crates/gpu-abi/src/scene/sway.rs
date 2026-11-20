//! Plants, trees and cloth swayed by the frame's wind, as every backend's
//! vertex stage moves them, in the same order.

use super::{FrameUniforms, MaterialUniforms};

/// How far a plant's leaves shiver at most, a share of its height.
const SHIVER: f32 = 0.03;

/// How far above its height a plant still bends more, a share of it.
const TOP: f32 = 1.5;

/// `world`, a vertex of an instance at `origin` in `material` (its first
/// texture coordinates `uv`), where the frame's wind blows it, and how its
/// push grows with height: the bend [`bend_normal`] turns its normal by.
///
/// A plant or a tree bends along the wind by the square of how high the
/// vertex stands over the origin as a share of its height, so its foot
/// stays and its top moves most, swinging with the gusts that pass over
/// where it stands; its leaves shiver, each vertex on its own. Cloth bends
/// by the square of its texture coordinates' `v` instead, `0` where it
/// hangs from, and the gusts run across it as waves; its bend is not
/// known from where it lies, and none.
pub fn sway(
    frame: &FrameUniforms,
    material: &MaterialUniforms,
    origin: [f32; 3],
    world: [f32; 3],
    uv: [f32; 2],
) -> ([f32; 3], [f32; 3]) {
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
) -> ([f32; 3], [f32; 3]) {
    let [dx, dz, strength, k] = wind[0];
    let [gusts, flutter, _, _] = wind[1];
    let [amount, height, leaves, cloth] = sway;
    if strength <= 0.0 {
        return (world, [0.0; 3]);
    }
    let height = height.max(0.001);
    let rise = (world[1] - origin[1]) / height;
    let (reach, at) = if cloth > 0.5 {
        (uv[1].clamp(0.0, 1.0), world)
    } else {
        (rise.clamp(0.0, TOP), origin)
    };
    let gust = (k * (dx * at[0] + dz * at[2]) - gusts).sin() * 0.5 + 0.5;
    // The push's change per unit of height, along the wind.
    let slope = if cloth <= 0.5 && rise > 0.0 && rise < TOP {
        strength * amount * (0.4 + 0.6 * gust) * 2.0 * rise
    } else {
        0.0
    };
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
        [dx * slope, 0.0, dz * slope],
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

/// Normal `n` of a surface whose points a push of `bend` per unit of height
/// moved (`sway`'s): the push shears the surface along the wind, and its
/// normals tilt back against it by as much as they faced it. Not
/// normalized, as `n` need not be.
#[inline]
pub fn bend_normal(n: [f32; 3], bend: [f32; 3]) -> [f32; 3] {
    let k = bend[0] * n[0] + bend[1] * n[1] + bend[2] * n[2];
    [n[0], n[1] - k, n[2]]
}
