//! Distance fields: a grid of signed distances to a surface (negative
//! inside), sampled trilinearly between its points. A field answers how far
//! any point is from what it holds and which way is out at once, whatever
//! the surface's shape: concave, hollow, smooth or made by combining
//! shapes. The rigid server collides the surface it bounds (taken from the
//! grid as a mesh of quads, one vertex a cell it crosses); a soft body's
//! particles are pushed out of the field itself.
//!
//! A field holds a surface whole when it is positive at its border: one
//! made of a mesh is padded so. Every query is IEEE arithmetic on single
//! floats in a fixed order: the same bits on every target.

use alloc::vec::Vec;

type V = [f32; 3];

/// The most points a field has along an axis.
pub const MAX_SIDE: u32 = 256;
/// The most points a field has.
const MAX_POINTS: u64 = 1 << 24;

fn sub(a: V, b: V) -> V {
    [a[0] - b[0], a[1] - b[1], a[2] - b[2]]
}

fn add(a: V, b: V) -> V {
    [a[0] + b[0], a[1] + b[1], a[2] + b[2]]
}

fn scale(a: V, s: f32) -> V {
    [a[0] * s, a[1] * s, a[2] * s]
}

fn dot(a: V, b: V) -> f32 {
    a[0] * b[0] + a[1] * b[1] + a[2] * b[2]
}

fn cross(a: V, b: V) -> V {
    [
        a[1] * b[2] - a[2] * b[1],
        a[2] * b[0] - a[0] * b[2],
        a[0] * b[1] - a[1] * b[0],
    ]
}

fn length(a: V) -> f32 {
    libm::sqrtf(dot(a, a))
}

/// Signed distances on a grid of `size` points, `cell` metres apart, its
/// first at `origin`, x fastest then y then z.
#[derive(Debug, Clone, PartialEq)]
pub struct DistanceField {
    size: [u32; 3],
    cell: f32,
    origin: V,
    distances: Vec<f32>,
}

impl DistanceField {
    /// A field of `distances` over a grid of `size` points (2 to
    /// [`MAX_SIDE`] an axis), `cell` apart from `origin`; `None` when they
    /// do not fill it or are not finite.
    pub fn new(size: [u32; 3], cell: f32, origin: V, distances: Vec<f32>) -> Option<DistanceField> {
        let points = size.iter().map(|&n| u64::from(n)).product::<u64>();
        let whole = size.iter().all(|n| (2..=MAX_SIDE).contains(n))
            && points <= MAX_POINTS
            && distances.len() as u64 == points
            && cell.is_finite()
            && cell > 0.0
            && origin.iter().all(|v| v.is_finite())
            && distances.iter().all(|d| d.is_finite());
        whole.then(|| DistanceField {
            size,
            cell,
            origin: origin.map(|v| v + 0.0),
            distances: distances.into_iter().map(|d| d + 0.0).collect(),
        })
    }

    /// A field over the grid, each point's distance `f` of its place: a
    /// shape's own distance, or shapes combined (the least of two their
    /// union, the most their intersection).
    pub fn from_fn(
        size: [u32; 3],
        cell: f32,
        origin: V,
        f: impl Fn(V) -> f32,
    ) -> Option<DistanceField> {
        if !size.iter().all(|n| (2..=MAX_SIDE).contains(n)) {
            return None;
        }
        let [nx, ny, nz] = size.map(|n| n as usize);
        let mut distances = Vec::with_capacity(nx * ny * nz);
        for k in 0..nz {
            for j in 0..ny {
                for i in 0..nx {
                    let p = add(origin, scale([i as f32, j as f32, k as f32], cell));
                    distances.push(f(p));
                }
            }
        }
        DistanceField::new(size, cell, origin, distances)
    }

    /// The field of a closed mesh of `vertices` and `triangles`, its points
    /// `cell` apart over its bounds and two cells more about them (fewer
    /// cells, wider apart, past [`MAX_SIDE`]): exact within two cells of
    /// its surface and the least path through the grid beyond, inside where
    /// a line along x through the point crosses it an odd number of times.
    pub fn of_mesh(vertices: &[V], triangles: &[[u32; 3]], cell: f32) -> Option<DistanceField> {
        let n = vertices.len();
        let triangles: Vec<[V; 3]> = triangles
            .iter()
            .filter(|t| t.iter().all(|&i| (i as usize) < n))
            .map(|t| t.map(|i| vertices[i as usize]))
            .collect();
        if triangles.is_empty() || !(cell.is_finite() && cell > 0.0) {
            return None;
        }
        let (mut lo, mut hi) = ([f32::MAX; 3], [f32::MIN; 3]);
        for p in triangles.iter().flatten() {
            for k in 0..3 {
                lo[k] = lo[k].min(p[k]);
                hi[k] = hi[k].max(p[k]);
            }
        }
        if !lo.iter().chain(&hi).all(|v| v.is_finite()) {
            return None;
        }
        let widest = (0..3).map(|k| hi[k] - lo[k]).fold(0.0f32, f32::max);
        let cell = cell.max(widest / (MAX_SIDE - 7) as f32);
        let pad = 2.0 * cell;
        let origin = lo.map(|v| v - pad);
        let size: [u32; 3] = core::array::from_fn(|k| {
            (libm::ceilf((hi[k] - lo[k] + 2.0 * pad) / cell) as u32 + 1).clamp(2, MAX_SIDE)
        });
        let [nx, ny, nz] = size.map(|n| n as usize);
        let at =
            |i: usize, j: usize, k: usize| add(origin, scale([i as f32, j as f32, k as f32], cell));
        let index = |i: usize, j: usize, k: usize| i + nx * (j + ny * k);
        // Exact near each triangle.
        let mut d = alloc::vec![f32::MAX; nx * ny * nz];
        let band = 2.0 * cell;
        for t in &triangles {
            let cell_of = |v: f32, k: usize| (v - origin[k]) / cell;
            let range = |k: usize| {
                let a = t[0][k].min(t[1][k]).min(t[2][k]) - band;
                let b = t[0][k].max(t[1][k]).max(t[2][k]) + band;
                let n = size[k] as usize - 1;
                let from = libm::floorf(cell_of(a, k)).max(0.0) as usize;
                let to = (libm::ceilf(cell_of(b, k)).max(0.0) as usize).min(n);
                from..=to
            };
            let (rx, ry, rz) = (range(0), range(1), range(2));
            for k in rz {
                for j in ry.clone() {
                    for i in rx.clone() {
                        let e = &mut d[index(i, j, k)];
                        *e = e.min(to_triangle(at(i, j, k), t));
                    }
                }
            }
        }
        // Beyond, the least path through the grid: two sweeps each way of
        // steps to the 26 neighbours.
        let steps: Vec<([isize; 3], f32)> = (0..27)
            .map(|s| [s % 3 - 1, s / 3 % 3 - 1, s / 9 - 1])
            .filter(|s| *s != [0, 0, 0])
            .map(|s: [isize; 3]| {
                let l = libm::sqrtf(s.iter().map(|&v| (v * v) as f32).sum::<f32>());
                (s, l * cell)
            })
            .collect();
        for pass in 0..2 {
            let forward = pass == 0;
            for kk in 0..nz {
                for jj in 0..ny {
                    for ii in 0..nx {
                        let (i, j, k) = if forward {
                            (ii, jj, kk)
                        } else {
                            (nx - 1 - ii, ny - 1 - jj, nz - 1 - kk)
                        };
                        let mut best = d[index(i, j, k)];
                        for &(s, l) in &steps {
                            let (a, b, c) =
                                (i as isize + s[0], j as isize + s[1], k as isize + s[2]);
                            if a < 0
                                || b < 0
                                || c < 0
                                || a >= nx as isize
                                || b >= ny as isize
                                || c >= nz as isize
                            {
                                continue;
                            }
                            let o = d[index(a as usize, b as usize, c as usize)];
                            if o < f32::MAX {
                                best = best.min(o + l);
                            }
                        }
                        d[index(i, j, k)] = best;
                    }
                }
            }
        }
        // Inside by the crossings of each row's line, nudged off the grid so
        // it meets no edge it passes along.
        let nudge = [cell * 1.3e-3, cell * 0.7e-3];
        let mut crossings: Vec<f32> = Vec::new();
        for k in 0..nz {
            for j in 0..ny {
                let p = at(0, j, k);
                let (y, z) = (p[1] + nudge[0], p[2] + nudge[1]);
                crossings.clear();
                for t in &triangles {
                    if let Some(x) = crossing_x(t, y, z) {
                        crossings.push(x);
                    }
                }
                crossings.sort_unstable_by(f32::total_cmp);
                let mut c = 0;
                for i in 0..nx {
                    let x = origin[0] + i as f32 * cell;
                    while c < crossings.len() && crossings[c] < x {
                        c += 1;
                    }
                    if c % 2 == 1 {
                        let e = &mut d[index(i, j, k)];
                        *e = -*e;
                    }
                }
            }
        }
        DistanceField::new(size, cell, origin, d)
    }

    /// Its points along each axis.
    pub fn size(&self) -> [u32; 3] {
        self.size
    }

    /// The distance between its points.
    pub fn cell(&self) -> f32 {
        self.cell
    }

    /// Its first point and its last: the box it covers.
    pub fn bounds(&self) -> (V, V) {
        let far = core::array::from_fn(|k| self.origin[k] + (self.size[k] - 1) as f32 * self.cell);
        (self.origin, far)
    }

    /// Its distances, x fastest then y then z.
    pub fn distances(&self) -> &[f32] {
        &self.distances
    }

    fn at(&self, i: usize, j: usize, k: usize) -> f32 {
        let [nx, ny, _] = self.size.map(|n| n as usize);
        self.distances[i + nx * (j + ny * k)]
    }

    /// How far `p` is from its surface, negative inside: trilinear within
    /// the grid; outside it, the distance at the nearest point of the grid
    /// and the way there.
    pub fn distance(&self, p: V) -> f32 {
        let mut q = [0.0f32; 3];
        let mut out = [0.0f32; 3];
        for k in 0..3 {
            let g = (p[k] - self.origin[k]) / self.cell;
            let top = (self.size[k] - 1) as f32;
            let c = g.clamp(0.0, top);
            q[k] = c;
            out[k] = (g - c) * self.cell;
        }
        let corner: [usize; 3] =
            core::array::from_fn(|k| (libm::floorf(q[k]) as usize).min(self.size[k] as usize - 2));
        let f: V = core::array::from_fn(|k| q[k] - corner[k] as f32);
        let [i, j, k] = corner;
        let lerp = |a: f32, b: f32, t: f32| a + (b - a) * t;
        let x00 = lerp(self.at(i, j, k), self.at(i + 1, j, k), f[0]);
        let x10 = lerp(self.at(i, j + 1, k), self.at(i + 1, j + 1, k), f[0]);
        let x01 = lerp(self.at(i, j, k + 1), self.at(i + 1, j, k + 1), f[0]);
        let x11 = lerp(self.at(i, j + 1, k + 1), self.at(i + 1, j + 1, k + 1), f[0]);
        let inside = lerp(lerp(x00, x10, f[1]), lerp(x01, x11, f[1]), f[2]);
        inside + length(out)
    }

    /// The way out at `p`: the field's gradient there, of unit length (up
    /// where it is flat).
    pub fn normal(&self, p: V) -> V {
        let h = 0.5 * self.cell;
        let g: V = core::array::from_fn(|k| {
            let mut a = p;
            let mut b = p;
            a[k] += h;
            b[k] -= h;
            self.distance(a) - self.distance(b)
        });
        let l = length(g);
        if l > 1e-12 {
            scale(g, 1.0 / l)
        } else {
            [0.0, 1.0, 0.0]
        }
    }

    /// How far inside `p` is, and the way out, if it is inside.
    pub fn contact(&self, p: V) -> Option<(f32, V)> {
        let d = self.distance(p);
        (d < 0.0).then(|| (-d, self.normal(p)))
    }

    /// The surface it bounds, as triangles wound counter-clockwise seen from
    /// outside: a vertex in each cell the surface crosses, where the planes
    /// it crosses the cell's edges on meet nearest the mean of the crossings
    /// (so edges and corners stay sharp), and a quad about each edge of the
    /// grid it crosses.
    pub fn surface(&self) -> (Vec<V>, Vec<[u32; 3]>) {
        let [nx, ny, nz] = self.size.map(|n| n as usize);
        let (cx, cy) = (nx - 1, ny - 1);
        let cells = cx * cy * (nz - 1);
        let mut vertex = alloc::vec![u32::MAX; cells];
        let mut vertices = Vec::new();
        let place = |i: usize, j: usize, k: usize| {
            add(
                self.origin,
                scale([i as f32, j as f32, k as f32], self.cell),
            )
        };
        const EDGES: [([usize; 3], [usize; 3]); 12] = [
            ([0, 0, 0], [1, 0, 0]),
            ([0, 1, 0], [1, 1, 0]),
            ([0, 0, 1], [1, 0, 1]),
            ([0, 1, 1], [1, 1, 1]),
            ([0, 0, 0], [0, 1, 0]),
            ([1, 0, 0], [1, 1, 0]),
            ([0, 0, 1], [0, 1, 1]),
            ([1, 0, 1], [1, 1, 1]),
            ([0, 0, 0], [0, 0, 1]),
            ([1, 0, 0], [1, 0, 1]),
            ([0, 1, 0], [0, 1, 1]),
            ([1, 1, 0], [1, 1, 1]),
        ];
        for k in 0..nz - 1 {
            for j in 0..ny - 1 {
                for i in 0..nx - 1 {
                    let mut sum = [0.0f32; 3];
                    let mut count = 0u32;
                    let mut planes = [([0.0f32; 3], [0.0f32; 3]); 12];
                    for (a, b) in EDGES {
                        let (pa, pb) = (
                            [i + a[0], j + a[1], k + a[2]],
                            [i + b[0], j + b[1], k + b[2]],
                        );
                        let (da, db) = (self.at(pa[0], pa[1], pa[2]), self.at(pb[0], pb[1], pb[2]));
                        if (da < 0.0) == (db < 0.0) {
                            continue;
                        }
                        let t = da / (da - db);
                        let (xa, xb) = (place(pa[0], pa[1], pa[2]), place(pb[0], pb[1], pb[2]));
                        let x = add(xa, scale(sub(xb, xa), t));
                        planes[count as usize] = (x, self.normal(x));
                        sum = add(sum, x);
                        count += 1;
                    }
                    if count > 0 {
                        let mean = scale(sum, 1.0 / count as f32);
                        let lo = place(i, j, k);
                        let at = sharpened(mean, &planes[..count as usize], lo, self.cell);
                        vertex[i + cx * (j + cy * k)] = vertices.len() as u32;
                        vertices.push(at);
                    }
                }
            }
        }
        let cell_vertex = |c: [usize; 3]| vertex[c[0] + cx * (c[1] + cy * c[2])];
        let mut triangles = Vec::new();
        for k in 0..nz {
            for j in 0..ny {
                for i in 0..nx {
                    let p = [i, j, k];
                    let d = self.at(i, j, k);
                    for axis in 0..3 {
                        let mut q = p;
                        q[axis] += 1;
                        if q[axis] >= self.size[axis] as usize {
                            continue;
                        }
                        let e = self.at(q[0], q[1], q[2]);
                        if (d < 0.0) == (e < 0.0) {
                            continue;
                        }
                        // The four cells about the edge, in turn about it
                        // counter-clockwise looking down `axis`.
                        let (u, v) = ((axis + 1) % 3, (axis + 2) % 3);
                        if p[u] == 0
                            || p[v] == 0
                            || p[u] + 1 >= self.size[u] as usize
                            || p[v] + 1 >= self.size[v] as usize
                        {
                            continue;
                        }
                        let corner = |du: usize, dv: usize| {
                            let mut c = p;
                            c[u] = p[u] - 1 + du;
                            c[v] = p[v] - 1 + dv;
                            cell_vertex(c)
                        };
                        let quad = [corner(0, 0), corner(1, 0), corner(1, 1), corner(0, 1)];
                        if quad.contains(&u32::MAX) {
                            continue;
                        }
                        // Out along `axis` when its start is inside.
                        let [a, b, c, dd] = if d < 0.0 {
                            quad
                        } else {
                            [quad[0], quad[3], quad[2], quad[1]]
                        };
                        triangles.push([a, b, c]);
                        triangles.push([a, c, dd]);
                    }
                }
            }
        }
        (vertices, triangles)
    }
}

/// The point nearest `mean` that lies best on the `planes` (each a point
/// and its normal), within the cell from `lo` `cell` wide: steps down the
/// planes' squared distances from the mean, which converge on their least
/// squares point along the directions they fix and leave the rest at the
/// mean.
fn sharpened(mean: V, planes: &[(V, V)], lo: V, cell: f32) -> V {
    let step = 1.0 / planes.len() as f32;
    let mut x = mean;
    for _ in 0..24 {
        let mut push = [0.0f32; 3];
        for &(p, n) in planes {
            push = add(push, scale(n, dot(n, sub(p, x))));
        }
        x = add(x, scale(push, step));
    }
    core::array::from_fn(|k| x[k].clamp(lo[k], lo[k] + cell))
}

/// The distance from `p` to triangle `t`.
fn to_triangle(p: V, t: &[V; 3]) -> f32 {
    let [a, b, c] = *t;
    let (ab, ac, ap) = (sub(b, a), sub(c, a), sub(p, a));
    let (d1, d2) = (dot(ab, ap), dot(ac, ap));
    let closest = if d1 <= 0.0 && d2 <= 0.0 {
        a
    } else {
        let bp = sub(p, b);
        let (d3, d4) = (dot(ab, bp), dot(ac, bp));
        let cp = sub(p, c);
        let (d5, d6) = (dot(ab, cp), dot(ac, cp));
        let vc = d1 * d4 - d3 * d2;
        let vb = d5 * d2 - d1 * d6;
        let va = d3 * d6 - d5 * d4;
        if d3 >= 0.0 && d4 <= d3 {
            b
        } else if d6 >= 0.0 && d5 <= d6 {
            c
        } else if vc <= 0.0 && d1 >= 0.0 && d3 <= 0.0 {
            add(a, scale(ab, d1 / (d1 - d3)))
        } else if vb <= 0.0 && d2 >= 0.0 && d6 <= 0.0 {
            add(a, scale(ac, d2 / (d2 - d6)))
        } else if va <= 0.0 && (d4 - d3) >= 0.0 && (d5 - d6) >= 0.0 {
            add(b, scale(sub(c, b), (d4 - d3) / ((d4 - d3) + (d5 - d6))))
        } else {
            let s = 1.0 / (va + vb + vc);
            add(a, add(scale(ab, vb * s), scale(ac, vc * s)))
        }
    };
    length(sub(p, closest))
}

/// Where the line along x through `(y, z)` crosses triangle `t`, if it does.
fn crossing_x(t: &[V; 3], y: f32, z: f32) -> Option<f32> {
    let [a, b, c] = *t;
    // Barycentric in the yz plane.
    let e = |p: V, q: V| (q[1] - p[1]) * (z - p[2]) - (q[2] - p[2]) * (y - p[1]);
    let (w0, w1, w2) = (e(b, c), e(c, a), e(a, b));
    let inside = (w0 >= 0.0 && w1 >= 0.0 && w2 >= 0.0) || (w0 <= 0.0 && w1 <= 0.0 && w2 <= 0.0);
    let sum = w0 + w1 + w2;
    if !inside || sum == 0.0 {
        return None;
    }
    Some((w0 * a[0] + w1 * b[0] + w2 * c[0]) / sum)
}

/// A sphere's distance: how far `p` is from the sphere of `radius` about
/// `centre`.
pub fn sphere(p: V, centre: V, radius: f32) -> f32 {
    length(sub(p, centre)) - radius
}

/// A box's distance: how far `p` is from the box of `half` extents about
/// `centre`, exact inside and out.
pub fn cuboid(p: V, centre: V, half: V) -> f32 {
    let q: V = core::array::from_fn(|k| (p[k] - centre[k]).abs() - half[k]);
    let out = length(q.map(|v| v.max(0.0)));
    out + q[0].max(q[1]).max(q[2]).min(0.0)
}

/// The volume a closed mesh bounds, positive when it is wound outward.
pub fn volume(vertices: &[V], triangles: &[[u32; 3]]) -> f32 {
    triangles
        .iter()
        .map(|t| {
            let [a, b, c] = t.map(|i| vertices[i as usize]);
            dot(a, cross(b, c)) / 6.0
        })
        .sum()
}

#[cfg(test)]
mod tests;
