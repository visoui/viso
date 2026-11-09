//! Baked ambient occlusion of the ground: how much of the sky each terrain
//! sample sees past the field's own rises, and how much the boxes and the
//! scattered copies standing on it shade it. The ambient light alone takes
//! it; the sun's shadows are the renderer's.

use super::Bounds;

/// How far the horizon is looked for, in metres.
const HORIZON_REACH: f32 = 24.0;

/// The most steps a direction takes towards its horizon.
const HORIZON_STEPS: u32 = 16;

/// The farthest an occluder shades the ground from its side, in metres.
pub(super) const CONTACT_REACH: f32 = 2.5;

/// How much of the sky an occluder standing on the ground takes at its
/// foot.
const CONTACT_STRENGTH: f32 = 0.65;

/// The eight directions a horizon is looked for along, in grid steps.
const DIRECTIONS: [(i32, i32); 8] = [
    (1, 0),
    (1, 1),
    (0, 1),
    (-1, 1),
    (-1, 0),
    (-1, -1),
    (0, -1),
    (1, -1),
];

/// The fraction of the sky sample `(i, j)` of a `side × side` field of
/// heights `at` (clamped to the field) `spacing` apart sees past the field,
/// its surface normal `n`: the mean over eight directions of the cosine
/// weighted sky above the highest rise over its tangent plane.
pub(super) fn horizon_visibility(
    at: impl Fn(i32, i32) -> Option<f32>,
    spacing: f32,
    i: u32,
    j: u32,
    n: [f32; 3],
) -> f32 {
    let (i, j) = (i as i32, j as i32);
    let Some(h0) = at(i, j) else {
        return 1.0;
    };
    let mut sum = 0.0;
    for (dx, dz) in DIRECTIONS {
        let len = ((dx * dx + dz * dz) as f32).sqrt();
        let step = spacing * len;
        let steps = ((HORIZON_REACH / step) as u32).clamp(1, HORIZON_STEPS);
        // The tangent plane's rise a metre along the direction.
        let plane = -(n[0] * dx as f32 + n[2] * dz as f32) / (len * n[1].max(0.05));
        let mut rise = f32::NEG_INFINITY;
        for k in 1..=steps as i32 {
            let Some(h) = at(i + dx * k, j + dz * k) else {
                break;
            };
            rise = rise.max((h - h0) / (step * k as f32));
        }
        if !rise.is_finite() {
            sum += 1.0;
            continue;
        }
        // The horizon's elevation over the tangent plane.
        let angle = (rise.atan() - plane.atan()).max(0.0);
        let s = angle.sin();
        sum += 1.0 - s * s;
    }
    sum / DIRECTIONS.len() as f32
}

/// The fraction of the sky the ground at `p` keeps beside the occluder
/// `b`: darkest at its foot, open past a reach that grows with its height
/// over the ground; one where it stands off the ground or below it.
pub(super) fn contact_visibility(p: [f32; 3], b: &Bounds) -> f32 {
    let over = b.max[1] - p[1];
    if over <= 0.0 {
        return 1.0;
    }
    let reach = (over * 0.6).clamp(0.3, CONTACT_REACH);
    let lift = b.min[1] - p[1];
    if lift >= reach {
        return 1.0;
    }
    let dx = (b.min[0] - p[0]).max(p[0] - b.max[0]).max(0.0);
    let dz = (b.min[2] - p[2]).max(p[2] - b.max[2]).max(0.0);
    let d = (dx * dx + dz * dz).sqrt();
    if d >= reach {
        return 1.0;
    }
    let near = 1.0 - d / reach;
    let low = (1.0 - lift.max(0.0) / reach).clamp(0.0, 1.0);
    1.0 - CONTACT_STRENGTH * near * near * low
}
