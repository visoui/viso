//! Mesh simplification, for a mesh's levels of detail: its edges
//! collapsed one end into the other, the one leaving the mesh's points
//! least far from the surface first, into fewer triangles that keep its
//! shape, its outline and its seams.
//!
//! Each corner keeps one of the mesh's own vertices, so a simpler level is
//! only new triangle indices into the vertices it has: its normals, texture
//! coordinates and tangents are kept as they are, and the levels share one
//! vertex buffer. Corners at one place are one point of the surface; where
//! their attributes differ along an edge (a seam) or an edge has one
//! triangle (the outline), a point only slides along that edge, so the
//! seams and the outline keep their lines. A collapse that would fold a
//! triangle over, or pinch the surface, is passed over.

use core::cmp::{Ordering, Reverse};
use std::collections::{BinaryHeap, HashMap};

/// A simpler level of a mesh.
#[derive(Debug, Clone, PartialEq)]
pub struct Simplified {
    /// Its triangles, indices into the mesh's vertices.
    pub indices: Vec<u32>,
    /// How far, in the mesh's units, the mesh's points lie from its
    /// surface at most: each from the nearest of its triangles about the
    /// point it collapsed into.
    pub error: f32,
}

/// The mean squared distance to a set of planes, weighted: `p · Q p` over
/// the planes' summed weight.
#[derive(Debug, Clone, Copy, Default)]
struct Quadric {
    /// `aa ab ac ad bb bc bd cc cd dd`.
    q: [f64; 10],
    weight: f64,
}

impl Quadric {
    /// Of the plane `n · p + d = 0`, `n` unit, by `weight`.
    fn plane(n: [f64; 3], d: f64, weight: f64) -> Quadric {
        let [a, b, c] = n;
        let q = [
            a * a,
            a * b,
            a * c,
            a * d,
            b * b,
            b * c,
            b * d,
            c * c,
            c * d,
            d * d,
        ];
        Quadric {
            q: q.map(|v| v * weight),
            weight,
        }
    }

    fn add(&mut self, o: &Quadric) {
        for (a, b) in self.q.iter_mut().zip(o.q) {
            *a += b;
        }
        self.weight += o.weight;
    }

    /// The weighted mean squared distance of `p` to its planes.
    fn error(&self, p: [f32; 3]) -> f64 {
        let [x, y, z] = p.map(f64::from);
        let q = &self.q;
        let e = q[0] * x * x
            + 2.0 * q[1] * x * y
            + 2.0 * q[2] * x * z
            + 2.0 * q[3] * x
            + q[4] * y * y
            + 2.0 * q[5] * y * z
            + 2.0 * q[6] * y
            + q[7] * z * z
            + 2.0 * q[8] * z
            + q[9];
        (e / self.weight.max(1e-30)).max(0.0)
    }
}

fn sub(a: [f32; 3], b: [f32; 3]) -> [f64; 3] {
    [
        f64::from(a[0]) - f64::from(b[0]),
        f64::from(a[1]) - f64::from(b[1]),
        f64::from(a[2]) - f64::from(b[2]),
    ]
}

fn cross(a: [f64; 3], b: [f64; 3]) -> [f64; 3] {
    [
        a[1] * b[2] - a[2] * b[1],
        a[2] * b[0] - a[0] * b[2],
        a[0] * b[1] - a[1] * b[0],
    ]
}

fn dot(a: [f64; 3], b: [f64; 3]) -> f64 {
    a[0] * b[0] + a[1] * b[1] + a[2] * b[2]
}

fn length(a: [f64; 3]) -> f64 {
    dot(a, a).sqrt()
}

/// `indices`, triangles over `positions`, simplified toward `target`
/// triangles while no collapse leaves a point of the mesh farther than
/// `max_error` (in the mesh's units) from the surface: fewer where the
/// error allows no more. Triangles with an index past the positions, or
/// two corners at one place, are dropped.
pub fn simplify(
    positions: &[[f32; 3]],
    indices: &[u32],
    target: usize,
    max_error: f32,
) -> Simplified {
    let mut s = Surface::new(positions, indices);
    let mut scratch = Scratch::default();
    let max_error = f64::from(max_error);
    let points = s.places.len();
    let mut version = vec![0u32; points];
    let mut heap: BinaryHeap<Reverse<Candidate>> = BinaryHeap::new();
    // Each way an edge may collapse, by how far it would leave the points
    // and then by its quadric; the least taken first, an entry made before
    // either end changed passed over.
    // A collapse is offered at its quadric's distance, cheap to tell and
    // about the measured one; measured when taken, and put back by that
    // where it is more.
    let offer = |heap: &mut BinaryHeap<Reverse<Candidate>>,
                 s: &Surface,
                 scratch: &mut Scratch,
                 version: &[u32],
                 a: u32,
                 b: u32| {
        for (from, to) in [(a, b), (b, a)] {
            if !s.may_collapse(scratch, from, to) {
                continue;
            }
            let mut q = s.quadrics[from as usize];
            q.add(&s.quadrics[to as usize]);
            let e = q.error(s.places[to as usize]);
            heap.push(Reverse(Candidate {
                cost: e.sqrt(),
                tie: e * q.weight,
                from,
                to,
                versions: [version[from as usize], version[to as usize]],
            }));
        }
    };
    let mut around = Vec::new();
    for a in 0..points as u32 {
        s.neighbours(a, &mut around);
        for &b in &around {
            if a < b {
                offer(&mut heap, &s, &mut scratch, &version, a, b);
            }
        }
    }
    let mut error = 0.0f64;
    while s.count > target {
        let Some(Reverse(c)) = heap.pop() else {
            break;
        };
        let (from, to) = (c.from, c.to);
        if c.versions != [version[from as usize], version[to as usize]]
            || s.fans[from as usize].is_empty()
        {
            continue;
        }
        // Its neighbours may have changed since: looked at again, and put
        // back by what it costs now where that is more.
        let Some(moved) = s.collapse(&mut scratch, from, to, true) else {
            continue;
        };
        if moved > max_error {
            continue;
        }
        if moved > c.cost {
            heap.push(Reverse(Candidate { cost: moved, ..c }));
            continue;
        }
        error = error.max(moved);
        s.apply(&scratch.map, from, to);
        // Its edges anew; the others' entries keep, looked at again when
        // taken.
        version[to as usize] += 1;
        s.neighbours(to, &mut around);
        for &n in &around {
            offer(&mut heap, &s, &mut scratch, &version, to, n);
        }
    }
    Simplified {
        indices: s
            .wedges
            .iter()
            .zip(&s.alive)
            .filter(|(_, alive)| **alive)
            .flat_map(|(t, _)| *t)
            .collect(),
        error: error as f32,
    }
}

/// Simpler levels of a mesh of `positions` and triangle `indices`, for
/// [`Renderer::set_scene_mesh_lods`]: up to `levels` of them, each about
/// half the triangles of the one before and simplified from it, none
/// straying farther than a quarter of the mesh's size; fewer where a level
/// would not lose a quarter of the one before's.
///
/// [`Renderer::set_scene_mesh_lods`]: crate::Renderer::set_scene_mesh_lods
pub fn lods(positions: &[[f32; 3]], indices: &[u32], levels: usize) -> Vec<Simplified> {
    let (lo, hi) = positions
        .iter()
        .fold(([f32::MAX; 3], [f32::MIN; 3]), |(lo, hi), p| {
            (
                core::array::from_fn(|k| lo[k].min(p[k])),
                core::array::from_fn(|k| hi[k].max(p[k])),
            )
        });
    let size = length(sub(hi, lo)) as f32;
    let mut out: Vec<Simplified> = Vec::with_capacity(levels);
    let mut from = indices.to_vec();
    for _ in 0..levels {
        let had = from.len() / 3;
        let level = simplify(positions, &from, had / 2, size * 0.25);
        if level.indices.len() / 3 * 4 > had * 3 {
            break;
        }
        let error = out.last().map_or(0.0, |l| l.error);
        from.clone_from(&level.indices);
        // Simplified from the one before, it strays by both at most.
        out.push(Simplified {
            error: level.error + error,
            ..level
        });
    }
    out
}

/// A mesh being simplified: its triangles by their vertices and by their
/// points, each point's triangles, quadric and the mesh's points it stands
/// for.
struct Surface {
    places: Vec<[f32; 3]>,
    /// Each triangle's corners, as vertices and as points.
    wedges: Vec<[u32; 3]>,
    corners: Vec<[u32; 3]>,
    alive: Vec<bool>,
    count: usize,
    fans: Vec<Vec<u32>>,
    quadrics: Vec<Quadric>,
    merged: Vec<Vec<u32>>,
}

/// The buffers a collapse is looked at with.
#[derive(Default)]
struct Scratch {
    from: Vec<u32>,
    to: Vec<u32>,
    far: Vec<u32>,
    after: Vec<Around>,
    map: Vec<(u32, u32)>,
}

impl Surface {
    fn new(positions: &[[f32; 3]], indices: &[u32]) -> Surface {
        // The points: each vertex's place, those at one place one point.
        let mut point_of = vec![u32::MAX; positions.len()];
        let mut at: HashMap<[u32; 3], u32> = HashMap::new();
        let mut places: Vec<[f32; 3]> = Vec::new();
        let mut wedges: Vec<[u32; 3]> = Vec::with_capacity(indices.len() / 3);
        let mut corners: Vec<[u32; 3]> = Vec::with_capacity(indices.len() / 3);
        for t in indices.as_chunks::<3>().0 {
            if t.iter().any(|&v| v as usize >= positions.len()) {
                continue;
            }
            for &v in t {
                if point_of[v as usize] == u32::MAX {
                    let p = positions[v as usize];
                    point_of[v as usize] = *at.entry(p.map(f32::to_bits)).or_insert_with(|| {
                        places.push(p);
                        places.len() as u32 - 1
                    });
                }
            }
            let c = t.map(|v| point_of[v as usize]);
            if c[0] != c[1] && c[1] != c[2] && c[2] != c[0] {
                wedges.push(*t);
                corners.push(c);
            }
        }
        let points = places.len();
        let mut fans: Vec<Vec<u32>> = vec![Vec::new(); points];
        for (i, c) in corners.iter().enumerate() {
            for &p in c {
                fans[p as usize].push(i as u32);
            }
        }
        let mut s = Surface {
            count: wedges.len(),
            alive: vec![true; wedges.len()],
            merged: (0..points as u32).map(|p| vec![p]).collect(),
            quadrics: vec![Quadric::default(); points],
            places,
            wedges,
            corners,
            fans,
        };
        // Each point's quadric: its triangles' planes by their areas, and
        // a plane across each outline edge, upright to its triangle, so the
        // outline keeps its place.
        for i in 0..s.corners.len() {
            let c = s.corners[i];
            let [a, b, d] = c.map(|p| s.places[p as usize]);
            let n = cross(sub(b, a), sub(d, a));
            let area2 = length(n);
            if area2 <= 0.0 {
                continue;
            }
            let unit = n.map(|v| v / area2);
            let q = Quadric::plane(unit, -dot(unit, a.map(f64::from)), area2 * 0.5);
            for &p in &c {
                s.quadrics[p as usize].add(&q);
            }
            for k in 0..3 {
                let (p, q) = (c[k], c[(k + 1) % 3]);
                if s.sharing(p, q) != 1 {
                    continue;
                }
                let (pa, pb) = (s.places[p as usize], s.places[q as usize]);
                let along = sub(pb, pa);
                let side = cross(along, n);
                let len = length(side);
                if len <= 0.0 {
                    continue;
                }
                let side = side.map(|v| v / len);
                // As heavy as the triangles about it, and then some.
                let w = dot(along, along) * 10.0;
                let plane = Quadric::plane(side, -dot(side, pa.map(f64::from)), w);
                s.quadrics[p as usize].add(&plane);
                s.quadrics[q as usize].add(&plane);
            }
        }
        s
    }

    /// The points sharing a triangle with point `me`, into `out`.
    fn neighbours(&self, me: u32, out: &mut Vec<u32>) {
        out.clear();
        for &t in &self.fans[me as usize] {
            out.extend(self.corners[t as usize].iter().filter(|&&p| p != me));
        }
        out.sort_unstable();
        out.dedup();
    }

    /// How many triangles points `a` and `b` share.
    fn sharing(&self, a: u32, b: u32) -> usize {
        self.fans[a as usize]
            .iter()
            .filter(|&&t| self.corners[t as usize].contains(&b))
            .count()
    }

    /// Whether `from` may collapse into `to`; if so how far it leaves the
    /// points ([`Surface::deviation`]; those of `from`'s neighbours too
    /// where `all`), and where its vertices go in `scratch.map`.
    fn collapse(&self, scratch: &mut Scratch, from: u32, to: u32, all: bool) -> Option<f64> {
        self.may_collapse(scratch, from, to)
            .then(|| self.deviation(scratch, from, to, all))
    }

    /// Whether `from` may collapse into `to` at all: it slides there,
    /// keeps the surface one and folds nothing over, its vertices going
    /// where `scratch.map` says.
    fn may_collapse(&self, scratch: &mut Scratch, from: u32, to: u32) -> bool {
        self.neighbours(from, &mut scratch.from);
        self.slides(&scratch.from, from, to)
            && self.keeps_link(scratch, from, to)
            && !self.folds(from, to)
            && self.wedges_go(&mut scratch.map, from, to)
    }

    /// Whether `from`, with neighbours `around`, may slide along its edge
    /// to `to`: freely inside the surface; along the outline only where it
    /// lies on just two of its edges and this is one; not at all on an edge
    /// of more than two triangles. (A seam needs no rule here: a point's
    /// vertices on either side of one each go where a triangle sharing the
    /// edge has them go, so a point on a seam moves only along it,
    /// [`Surface::wedges_go`].)
    fn slides(&self, around: &[u32], from: u32, to: u32) -> bool {
        let (mut outline, mut along) = (0, 0);
        for &n in around {
            let shared = self.sharing(from, n);
            match shared {
                1 => outline += 1,
                2 => {}
                _ => return false,
            }
            if n == to {
                along = shared;
            }
        }
        match outline {
            0 => along == 2,
            2 => along == 1,
            _ => false,
        }
    }

    /// Whether collapsing `from` into `to` keeps the surface a surface: the
    /// points both neighbour are just the far corners of their edge's
    /// triangles.
    fn keeps_link(&self, scratch: &mut Scratch, from: u32, to: u32) -> bool {
        self.neighbours(to, &mut scratch.to);
        scratch.far.clear();
        for &t in &self.fans[from as usize] {
            let c = self.corners[t as usize];
            if c.contains(&to) {
                scratch
                    .far
                    .extend(c.iter().filter(|&&p| p != from && p != to));
            }
        }
        scratch
            .from
            .iter()
            .filter(|&&p| p != to && scratch.to.binary_search(&p).is_ok())
            .all(|p| scratch.far.contains(p))
    }

    /// Whether moving `from` onto `to` turns any of `from`'s other
    /// triangles over, or by much: a quarter of a turn and more.
    fn folds(&self, from: u32, to: u32) -> bool {
        for &t in &self.fans[from as usize] {
            let c = self.corners[t as usize];
            if c.contains(&to) {
                continue;
            }
            let p = c.map(|v| self.places[v as usize]);
            let moved = c.map(|v| self.places[if v == from { to } else { v } as usize]);
            let was = cross(sub(p[1], p[0]), sub(p[2], p[0]));
            let now = cross(sub(moved[1], moved[0]), sub(moved[2], moved[0]));
            let (lw, ln) = (length(was), length(now));
            if ln <= 1e-12 * lw.max(1e-30) || dot(was, now) <= 0.25 * lw * ln {
                return true;
            }
        }
        false
    }

    /// Where each vertex at point `from` goes when it collapses into `to`,
    /// into `map`: the vertex at `to` of a triangle sharing their edge;
    /// `false` where two such triangles disagree or a vertex at `from` has
    /// none.
    fn wedges_go(&self, map: &mut Vec<(u32, u32)>, from: u32, to: u32) -> bool {
        map.clear();
        let fan = &self.fans[from as usize];
        for &t in fan {
            let (c, w) = (self.corners[t as usize], self.wedges[t as usize]);
            let (Some(i), Some(j)) = (
                c.iter().position(|&p| p == from),
                c.iter().position(|&p| p == to),
            ) else {
                continue;
            };
            match map.iter().find(|m| m.0 == w[i]) {
                Some(m) if m.1 != w[j] => return false,
                Some(_) => {}
                None => map.push((w[i], w[j])),
            }
        }
        fan.iter().all(|&t| {
            let (c, w) = (self.corners[t as usize], self.wedges[t as usize]);
            (0..3).all(|k| c[k] != from || map.iter().any(|m| m.0 == w[k]))
        })
    }

    /// How far collapsing `from` into `to` leaves the mesh's points that
    /// either stands for, and those of `from`'s neighbours where
    /// `neighbours_too`, from their point's triangles then: every one
    /// within that of its point's fan stays so.
    fn deviation(&self, scratch: &mut Scratch, from: u32, to: u32, neighbours_too: bool) -> f64 {
        let after = &mut scratch.after;
        after.clear();
        self.moved(from, to, from, after);
        self.moved(from, to, to, after);
        let mut far = self.farthest(&self.merged[from as usize], after, 0.0);
        far = self.farthest(&self.merged[to as usize], after, far);
        if neighbours_too {
            for &n in &scratch.from {
                if n == to {
                    continue;
                }
                after.clear();
                self.moved(from, to, n, after);
                far = self.farthest(&self.merged[n as usize], after, far);
            }
        }
        far
    }

    /// Point `of`'s triangles once `from` is at `to`, those that lose their
    /// edge gone, into `out`.
    fn moved(&self, from: u32, to: u32, of: u32, out: &mut Vec<Around>) {
        for &t in &self.fans[of as usize] {
            let c = self.corners[t as usize];
            if c.contains(&from) && c.contains(&to) {
                continue;
            }
            let corners = c.map(|p| self.places[if p == from { to } else { p } as usize]);
            if !out.iter().any(|a| a.corners == corners) {
                out.push(Around::new(corners));
            }
        }
    }

    /// The farthest of `points` from its nearest of `after`, past `far`: a
    /// point nearer a triangle than `far` is is passed at once. With no
    /// triangle left, the surface is gone from about them: infinitely far.
    fn farthest(&self, points: &[u32], after: &[Around], mut far: f64) -> f64 {
        if after.is_empty() && !points.is_empty() {
            return f64::INFINITY;
        }
        for &q in points {
            let at = self.places[q as usize];
            let mut near = f64::MAX;
            for a in after {
                // No nearer than its bounding ball.
                if length(sub(at, a.centre)) - a.radius >= near {
                    continue;
                }
                let [p, q, r] = a.corners;
                near = near.min(to_triangle(at, p, q, r));
                if near <= far {
                    break;
                }
            }
            far = far.max(near);
        }
        far
    }

    /// Collapses `from` into `to`, its vertices going by `map`.
    fn apply(&mut self, map: &[(u32, u32)], from: u32, to: u32) {
        let (fi, ti) = (from as usize, to as usize);
        let q = self.quadrics[fi];
        self.quadrics[ti].add(&q);
        let gone = core::mem::take(&mut self.merged[fi]);
        self.merged[ti].extend(gone);
        let fan = core::mem::take(&mut self.fans[fi]);
        for &t in &fan {
            let c = &mut self.corners[t as usize];
            if c.contains(&to) {
                // It loses its edge: gone from its other points too.
                self.alive[t as usize] = false;
                self.count -= 1;
                for &p in c.iter() {
                    if p != from {
                        self.fans[p as usize].retain(|&o| o != t);
                    }
                }
            } else {
                for (p, w) in c.iter_mut().zip(&mut self.wedges[t as usize]) {
                    if *p == from {
                        *p = to;
                        *w = map.iter().find(|m| m.0 == *w).map_or(*w, |m| m.1);
                    }
                }
                self.fans[ti].push(t);
            }
        }
    }
}

/// A collapse waiting: of point `from` into `to`, by how far it would
/// leave the points and then its quadric's error, made while the two were
/// at their `versions`.
#[derive(Debug, Clone, Copy)]
struct Candidate {
    cost: f64,
    tie: f64,
    from: u32,
    to: u32,
    versions: [u32; 2],
}

impl PartialEq for Candidate {
    fn eq(&self, o: &Candidate) -> bool {
        self.cmp(o) == Ordering::Equal
    }
}

impl Eq for Candidate {}

impl PartialOrd for Candidate {
    fn partial_cmp(&self, o: &Candidate) -> Option<Ordering> {
        Some(self.cmp(o))
    }
}

impl Ord for Candidate {
    fn cmp(&self, o: &Candidate) -> Ordering {
        self.cost
            .total_cmp(&o.cost)
            .then(self.tie.total_cmp(&o.tie))
            .then((self.from, self.to).cmp(&(o.from, o.to)))
    }
}

/// A triangle about a point, and a ball around it.
#[derive(Debug, Clone, Copy)]
struct Around {
    corners: [[f32; 3]; 3],
    centre: [f32; 3],
    radius: f64,
}

impl Around {
    fn new(corners: [[f32; 3]; 3]) -> Around {
        let centre: [f32; 3] =
            core::array::from_fn(|k| (corners[0][k] + corners[1][k] + corners[2][k]) / 3.0);
        let radius = corners
            .iter()
            .map(|&c| length(sub(c, centre)))
            .fold(0.0, f64::max);
        Around {
            corners,
            centre,
            radius,
        }
    }
}

/// The distance from `p` to triangle `a b c`.
pub(crate) fn to_triangle(p: [f32; 3], a: [f32; 3], b: [f32; 3], c: [f32; 3]) -> f64 {
    let (ab, ac, ap) = (sub(b, a), sub(c, a), sub(p, a));
    let at = |s: f64, t: f64| -> f64 {
        let q: [f64; 3] = core::array::from_fn(|k| ap[k] - s * ab[k] - t * ac[k]);
        length(q)
    };
    let (d1, d2) = (dot(ab, ap), dot(ac, ap));
    if d1 <= 0.0 && d2 <= 0.0 {
        return at(0.0, 0.0);
    }
    let bp = sub(p, b);
    let (d3, d4) = (dot(ab, bp), dot(ac, bp));
    if d3 >= 0.0 && d4 <= d3 {
        return at(1.0, 0.0);
    }
    let vc = d1 * d4 - d3 * d2;
    if vc <= 0.0 && d1 >= 0.0 && d3 <= 0.0 {
        return at(d1 / (d1 - d3), 0.0);
    }
    let cp = sub(p, c);
    let (d5, d6) = (dot(ab, cp), dot(ac, cp));
    if d6 >= 0.0 && d5 <= d6 {
        return at(0.0, 1.0);
    }
    let vb = d5 * d2 - d1 * d6;
    if vb <= 0.0 && d2 >= 0.0 && d6 <= 0.0 {
        return at(0.0, d2 / (d2 - d6));
    }
    let va = d3 * d6 - d5 * d4;
    if va <= 0.0 && (d4 - d3) >= 0.0 && (d5 - d6) >= 0.0 {
        let w = (d4 - d3) / ((d4 - d3) + (d5 - d6));
        return at(1.0 - w, w);
    }
    let denom = 1.0 / (va + vb + vc);
    at(vb * denom, vc * denom)
}

#[cfg(test)]
mod tests;
