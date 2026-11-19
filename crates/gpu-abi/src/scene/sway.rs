//! Plants, trees and cloth swayed by the frame's wind, as every backend's
//! vertex stage moves them, in the same order.

use super::{FrameUniforms, MaterialUniforms};

/// How far a plant's leaves shiver at most, a share of its height.
const SHIVER: f32 = 0.03;

/// How far above its height a plant still bends more, a share of it.
const TOP: f32 = 1.5;

/// `world`, a vertex of an instance at `origin` in `material` (its first
/// texture coordinates `uv`), where the frame's wind blows it.
///
/// A plant or a tree bends along the wind by the square of how high the
/// vertex stands over the origin as a share of its height, so its foot
/// stays and its top moves most, swinging with the gusts that pass over
/// where it stands; its leaves shiver, each vertex on its own. Cloth bends
/// by the square of its texture coordinates' `v` instead, `0` where it
/// hangs from, and the gusts run across it as waves.
pub fn sway(
    frame: &FrameUniforms,
    material: &MaterialUniforms,
    origin: [f32; 3],
    world: [f32; 3],
    uv: [f32; 2],
) -> [f32; 3] {
    let [dx, dz, strength, k] = frame.wind[0];
    let [gusts, flutter, _, _] = frame.wind[1];
    let [amount, height, leaves, cloth] = material.sway;
    if strength <= 0.0 {
        return world;
    }
    let height = height.max(0.001);
    let (reach, at) = if cloth > 0.5 {
        (uv[1].clamp(0.0, 1.0), world)
    } else {
        (((world[1] - origin[1]) / height).clamp(0.0, TOP), origin)
    };
    let gust = (k * (dx * at[0] + dz * at[2]) - gusts).sin() * 0.5 + 0.5;
    let push = strength * amount * height * (0.4 + 0.6 * gust) * reach * reach;
    let shiver = (flutter + (world[0] * 1.7 + world[1] * 2.3 + world[2] * 1.3) * 2.0).sin()
        * leaves
        * strength
        * height
        * SHIVER
        * reach;
    [
        world[0] + dx * (push + shiver),
        world[1] + shiver * 0.5,
        world[2] + dz * (push + shiver),
    ]
}
