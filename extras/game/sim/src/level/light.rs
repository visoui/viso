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

/// How far the sun's rays are marched over the field, in metres.
pub(super) const SUN_REACH: f32 = 96.0;

/// The most steps a sun ray takes, each a little longer than the last.
const SUN_STEPS: u32 = 48;

/// The angle the four rays toward the sun spread across, in radians: the
/// width of a shadow's soft edge.
const SUN_SPREAD: f32 = 2.0 * core::f32::consts::PI / 180.0;

/// How high over the ground a ray starts, in metres, so the ground it
/// leaves does not shade it.
const SUN_LIFT: f32 = 0.05;

/// The four rays toward the sun from a point, unit vectors spread about
/// `toward` (itself a unit vector) by [`SUN_SPREAD`].
pub(super) fn sun_rays(toward: [f32; 3]) -> [[f32; 3]; 4] {
    let up = if toward[1].abs() < 0.9 {
        [0.0, 1.0, 0.0]
    } else {
        [1.0, 0.0, 0.0]
    };
    let a = unit(cross(toward, up));
    let b = cross(toward, a);
    let t = (SUN_SPREAD * 0.25).tan();
    [(t, 0.0), (-t, 0.0), (0.0, t), (0.0, -t)]
        .map(|(x, y)| unit(core::array::from_fn(|k| toward[k] + a[k] * x + b[k] * y)))
}

/// The share of `rays` from ground point `p` that reach the sun past a
/// field of heights `at(x, z)` (`None` off the field, where a ray leaves
/// it in the sun), `step` metres between its first marches: 0 to 255.
pub(super) fn sun_over_field(
    at: impl Fn(f32, f32) -> Option<f32>,
    p: [f32; 3],
    rays: &[[f32; 3]; 4],
    step: f32,
) -> u8 {
    let from = [p[0], p[1] + SUN_LIFT, p[2]];
    let mut open = 0u32;
    for d in rays {
        if d[1] <= 0.0 {
            continue;
        }
        let (mut t, mut s) = (step, step);
        let mut lit = true;
        for _ in 0..SUN_STEPS {
            if t > SUN_REACH {
                break;
            }
            let q: [f32; 3] = core::array::from_fn(|k| from[k] + d[k] * t);
            let Some(h) = at(q[0], q[2]) else {
                break;
            };
            if h > q[1] {
                lit = false;
                break;
            }
            s *= 1.12;
            t += s;
        }
        open += u32::from(lit);
    }
    (open * 255 / 4) as u8
}

/// The share of `rays` from ground point `p` that miss every box of
/// `near`, scaling `sun` (0 to 255) by it.
pub(super) fn sun_past(sun: u8, p: [f32; 3], rays: &[[f32; 3]; 4], near: &[&Bounds]) -> u8 {
    if sun == 0 || near.is_empty() {
        return sun;
    }
    let from = [p[0], p[1] + SUN_LIFT, p[2]];
    let open = rays
        .iter()
        .filter(|d| d[1] > 0.0 && near.iter().all(|b| !hits(from, **d, b)))
        .count() as u32;
    (u32::from(sun) * open / 4) as u8
}

/// Whether the ray from `from` along `d` meets box `b` within
/// [`SUN_REACH`], by the slab test.
fn hits(from: [f32; 3], d: [f32; 3], b: &Bounds) -> bool {
    let (mut near, mut far) = (0.0f32, SUN_REACH);
    for k in 0..3 {
        if d[k].abs() < 1e-8 {
            if from[k] < b.min[k] || from[k] > b.max[k] {
                return false;
            }
            continue;
        }
        let (t0, t1) = ((b.min[k] - from[k]) / d[k], (b.max[k] - from[k]) / d[k]);
        near = near.max(t0.min(t1));
        far = far.min(t0.max(t1));
        if near > far {
            return false;
        }
    }
    true
}

fn cross(a: [f32; 3], b: [f32; 3]) -> [f32; 3] {
    [
        a[1] * b[2] - a[2] * b[1],
        a[2] * b[0] - a[0] * b[2],
        a[0] * b[1] - a[1] * b[0],
    ]
}

fn unit(v: [f32; 3]) -> [f32; 3] {
    let len = (v[0] * v[0] + v[1] * v[1] + v[2] * v[2]).sqrt().max(1e-12);
    v.map(|c| c / len)
}
