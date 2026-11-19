//! Impostors: a mesh drawn far away as a quad facing the eye, painted from
//! an atlas of its pictures from a grid of directions over the upper half
//! of the sphere about it (a hemi-octahedron), the three nearest the eye's
//! direction dithered between. Each picture is an orthographic view of the
//! mesh along its direction, across its bounding sphere: its albedo and
//! coverage, and its normal in the picture's own frame (right, up, toward
//! the eye), which the quad, facing the eye in the frame of the direction
//! between, lights as a normal map.
//!
//! The material ([`MATERIAL_IMPOSTOR`](super::MATERIAL_IMPOSTOR)) holds the
//! sphere's centre and radius in [`MaterialUniforms::interior`]`[0]` and
//! the grid's views along a side in `interior[1][0]`; the quad's corners
//! are its mesh's positions, at the sphere's box's corners: their `x` and
//! `y` from the centre over the radius are which corner each is.
//!
//! [`MaterialUniforms::interior`]: super::MaterialUniforms::interior

use super::{FrameUniforms, MaterialUniforms, SceneInstance};

/// The fewest views along a side of an impostor's grid.
pub const IMPOSTOR_MIN_VIEWS: u32 = 2;

/// The direction a picture at `g` (`0..=1` across the grid each way) is
/// seen from: the hemi-octahedron's point there, `y` up.
#[inline]
pub fn impostor_direction(g: [f32; 2]) -> [f32; 3] {
    let (u, v) = (g[0] * 2.0 - 1.0, g[1] * 2.0 - 1.0);
    let (x, z) = ((u + v) * 0.5, (u - v) * 0.5);
    let y = 1.0 - x.abs() - z.abs();
    let len = (x * x + y * y + z * z).sqrt().max(1e-12);
    [x / len, y / len, z / len]
}

/// Where `d` (`y` up, at or above the horizon) lies across the grid,
/// `0..=1` each way: [`impostor_direction`]'s inverse.
#[inline]
pub fn impostor_grid(d: [f32; 3]) -> [f32; 2] {
    let s = (d[0].abs() + d[1].abs() + d[2].abs()).max(1e-12);
    let (x, z) = (d[0] / s, d[2] / s);
    [(x + z) * 0.5 + 0.5, (x - z) * 0.5 + 0.5]
}

/// A view along `-d` (the eye toward `d`): its right and its up.
#[inline]
pub fn impostor_basis(d: [f32; 3]) -> ([f32; 3], [f32; 3]) {
    // Up the instance's `y`, but for straight down, where `-z` is up.
    let up = if d[1] > 0.999 {
        [0.0, 0.0, -1.0]
    } else {
        [0.0, 1.0, 0.0]
    };
    // right = (-d) × up, up' = d × right.
    let r = [
        -(d[1] * up[2] - d[2] * up[1]),
        -(d[2] * up[0] - d[0] * up[2]),
        -(d[0] * up[1] - d[1] * up[0]),
    ];
    let len = (r[0] * r[0] + r[1] * r[1] + r[2] * r[2]).sqrt().max(1e-12);
    let r = r.map(|c| c / len);
    let u = [
        d[1] * r[2] - d[2] * r[1],
        d[2] * r[0] - d[0] * r[2],
        d[0] * r[1] - d[1] * r[0],
    ];
    (r, u)
}

/// The grid cell picture `(i, j)` of `views` along a side, and the three
/// about `g` with their weights, summing to one: the triangle of the cell
/// `g` falls in.
#[inline]
pub fn impostor_views(g: [f32; 2], views: u32) -> ([[u32; 2]; 3], [f32; 3]) {
    let n = views.max(IMPOSTOR_MIN_VIEWS);
    let last = (n - 1) as f32;
    let at = [g[0].clamp(0.0, 1.0) * last, g[1].clamp(0.0, 1.0) * last];
    let i = [at[0].floor().min(last - 1.0), at[1].floor().min(last - 1.0)];
    let f = [at[0] - i[0], at[1] - i[1]];
    let (i, j) = (i[0] as u32, i[1] as u32);
    if f[0] + f[1] <= 1.0 {
        (
            [[i, j], [i + 1, j], [i, j + 1]],
            [1.0 - f[0] - f[1], f[0], f[1]],
        )
    } else {
        (
            [[i + 1, j + 1], [i, j + 1], [i + 1, j]],
            [f[0] + f[1] - 1.0, 1.0 - f[0], 1.0 - f[1]],
        )
    }
}

/// Where `q` (a point of the instance less the sphere's centre) falls in
/// picture `(i, j)`'s tile of an atlas of `views` along a side, for a
/// sphere of `radius`: the atlas's texture coordinates, `v` down.
#[inline]
pub fn impostor_tile_uv(q: [f32; 3], view: [u32; 2], views: u32, radius: f32) -> [f32; 2] {
    let n = views.max(IMPOSTOR_MIN_VIEWS);
    let last = (n - 1) as f32;
    let d = impostor_direction([view[0] as f32 / last, view[1] as f32 / last]);
    let (r, u) = impostor_basis(d);
    let k = 0.5 / radius.max(1e-12);
    let x = (q[0] * r[0] + q[1] * r[1] + q[2] * r[2]) * k;
    let y = (q[0] * u[0] + q[1] * u[1] + q[2] * u[2]) * k;
    let nf = n as f32;
    [
        (view[0] as f32 + 0.5 + x) / nf,
        (view[1] as f32 + 0.5 - y) / nf,
    ]
}

/// The eye a view's projection sees from, or for an orthographic one the
/// direction toward it: `(point, true)` or `(direction, false)`. The point
/// where the projection's `x`, `y` and `w` are all zero; a jitter leaves it
/// where it is.
#[inline]
pub fn eye_of(view_proj: &[f32; 16]) -> ([f32; 3], bool) {
    let m = view_proj;
    let row = |k: usize| [m[k], m[4 + k], m[8 + k]];
    let (rx, ry, rz, rw) = (row(0), row(1), row(2), row(3));
    let cross = |a: [f32; 3], b: [f32; 3]| {
        [
            a[1] * b[2] - a[2] * b[1],
            a[2] * b[0] - a[0] * b[2],
            a[0] * b[1] - a[1] * b[0],
        ]
    };
    let dot = |a: [f32; 3], b: [f32; 3]| a[0] * b[0] + a[1] * b[1] + a[2] * b[2];
    if dot(rw, rw) > 1e-12 {
        let (a, b, c) = (cross(ry, rw), cross(rw, rx), cross(rx, ry));
        let det = dot(rx, a);
        let e = core::array::from_fn(|i| -(a[i] * m[12] + b[i] * m[13] + c[i] * m[15]) / det);
        (e, true)
    } else {
        // Reversed depth: nearer is greater.
        (rz, false)
    }
}

/// One corner of an impostor's quad: the point of the instance it is at,
/// its normal and tangent there (toward the eye, and right), its three
/// views' tiles' texture coordinates there and their weights.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct ImpostorCorner {
    pub position: [f32; 3],
    pub normal: [f32; 3],
    pub tangent: [f32; 4],
    pub uv: [[f32; 2]; 3],
    pub weights: [f32; 3],
}

/// The corner at `position` (a corner of the sphere's box: which corner
/// by its `x` and `y`) of `instance`'s impostor of `material` seen through
/// `frame`'s projection: the quad across its sphere, facing the eye (or,
/// for an orthographic view, its direction), in the instance's frame.
pub fn impostor_corner(
    frame: &FrameUniforms,
    material: &MaterialUniforms,
    instance: &SceneInstance,
    position: [f32; 3],
) -> ImpostorCorner {
    let s = material.interior[0];
    let (c, radius) = ([s[0], s[1], s[2]], s[3]);
    let corner = [
        (position[0] - c[0]) / radius.max(1e-12),
        (position[1] - c[1]) / radius.max(1e-12),
    ];
    let views = material.interior[1][0].max(0.0) as u32;
    let r = &instance.rows;
    let world_c = instance.place(c);
    let toward = match eye_of(&frame.view_proj) {
        (eye, true) => [
            eye[0] - world_c[0],
            eye[1] - world_c[1],
            eye[2] - world_c[2],
        ],
        (d, false) => d,
    };
    // Into the instance, through its linear part's inverse (a turn and a
    // scale along its own axes).
    let mut d: [f32; 3] = core::array::from_fn(|i| {
        let a = [r[0][i], r[1][i], r[2][i]];
        (a[0] * toward[0] + a[1] * toward[1] + a[2] * toward[2])
            / (a[0] * a[0] + a[1] * a[1] + a[2] * a[2]).max(1e-12)
    });
    d[1] = d[1].max(0.0);
    let len = (d[0] * d[0] + d[1] * d[1] + d[2] * d[2]).sqrt();
    let d = if len > 1e-12 {
        d.map(|x| x / len)
    } else {
        [0.0, 1.0, 0.0]
    };
    let (right, up) = impostor_basis(d);
    let q: [f32; 3] = core::array::from_fn(|i| radius * (corner[0] * right[i] + corner[1] * up[i]));
    let (at, weights) = impostor_views(impostor_grid(d), views);
    ImpostorCorner {
        position: core::array::from_fn(|i| c[i] + q[i]),
        normal: d,
        tangent: [right[0], right[1], right[2], 1.0],
        uv: at.map(|v| impostor_tile_uv(q, v, views, radius)),
        weights,
    }
}

/// Which of an impostor's three views a fragment at `pixel` reads: by the
/// 4 × 4 ordered threshold against their weights, so neighbouring pixels
/// mix them as much as they weigh.
#[inline]
pub fn impostor_pick(weights: [f32; 2], pixel: [f32; 2]) -> usize {
    let (x, y) = (pixel[0] as u32 & 3, pixel[1] as u32 & 3);
    let a = x ^ y;
    let v = ((a & 1) << 3) | ((y & 1) << 2) | ((a >> 1) & 1) << 1 | ((y >> 1) & 1);
    let t = (v as f32 + 0.5) / 16.0;
    if t < weights[0] {
        0
    } else if t < weights[0] + weights[1] {
        1
    } else {
        2
    }
}

/// The view of the three that weighs most.
#[inline]
pub fn impostor_dominant(weights: [f32; 3]) -> usize {
    if weights[0] >= weights[1] && weights[0] >= weights[2] {
        0
    } else if weights[1] >= weights[2] {
        1
    } else {
        2
    }
}

#[cfg(test)]
mod tests;
