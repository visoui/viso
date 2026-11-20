//! Booleans of closed meshes at run time: the union, difference or
//! intersection of two meshes, each a solid its triangles bound.
//!
//! Positions are snapped to a grid a millionth of the two's reach apart,
//! so corners and faces that meet to their precision meet exactly; the
//! work is in doubles. Only triangles within the other's box can meet it:
//! those past it are wholly outside, kept or dropped as they are. Each
//! triangle near the other is cut by the plane of every one of the other's
//! it crosses (and, where they lie in one plane, by the planes of its
//! edges), so no piece crosses the other's surface. A crossing on an edge
//! is worked out from that edge's ends, and a vertex on an edge sides with
//! a plane by where it is along the edge, so the triangles either side of
//! an edge, and the two solids along where they meet, put the same points
//! there.
//!
//! Each piece is then inside, outside, or on a face of the other's facing
//! its way or against it: on the side of the other's triangle an edge of
//! it runs along; else of a piece it meets across a cut past the other's
//! triangles; else, for a run of uncut triangles, of one of them past the
//! box or, failing that, as three rays from it tell. A piece's vertices
//! carry their triangle's attributes between its corners. Where a cut
//! leaves a vertex on a neighbour's edge the neighbour takes it, and
//! points nearer than the grid are one, so the result is as closed as the
//! meshes were.

use std::cell::OnceCell;
use std::collections::HashMap as StdMap;
use std::hash::{BuildHasherDefault, Hasher};

use viso_gpu::scene::SceneVertex;
use viso_math::Mat4;

use super::bake::BakeScene;
use super::group::SceneMesh;

/// Positions and planes are worked out in doubles: a point where the
/// surfaces meet comes out the same whichever triangle asks, to far past
/// the meshes' own precision.
type V3 = [f64; 3];

/// A hash of a few words, multiplied and turned in: the maps here key on
/// positions' bits, many to an operation.
#[derive(Default)]
struct Fx(u64);

impl Hasher for Fx {
    fn finish(&self) -> u64 {
        self.0
    }

    fn write(&mut self, bytes: &[u8]) {
        for chunk in bytes.chunks(8) {
            let mut word = [0u8; 8];
            word[..chunk.len()].copy_from_slice(chunk);
            self.write_u64(u64::from_le_bytes(word));
        }
    }

    fn write_u64(&mut self, v: u64) {
        self.0 = (self.0.rotate_left(5) ^ v).wrapping_mul(0x51_7c_c1_b7_27_22_0a_95);
    }

    fn write_u32(&mut self, v: u32) {
        self.write_u64(u64::from(v));
    }

    fn write_i64(&mut self, v: i64) {
        self.write_u64(v as u64);
    }
}

type HashMap<K, V> = StdMap<K, V, BuildHasherDefault<Fx>>;

fn sub(a: V3, b: V3) -> V3 {
    [a[0] - b[0], a[1] - b[1], a[2] - b[2]]
}

fn dot(a: V3, b: V3) -> f64 {
    a[0] * b[0] + a[1] * b[1] + a[2] * b[2]
}

fn cross(a: V3, b: V3) -> V3 {
    [
        a[1] * b[2] - a[2] * b[1],
        a[2] * b[0] - a[0] * b[2],
        a[0] * b[1] - a[1] * b[0],
    ]
}

fn unit(a: V3) -> V3 {
    let l = dot(a, a).sqrt();
    if l > 0.0 { a.map(|v| v / l) } else { a }
}

fn unit32(a: [f32; 3]) -> [f32; 3] {
    let l = (a[0] * a[0] + a[1] * a[1] + a[2] * a[2]).sqrt();
    if l > 0.0 { a.map(|v| v / l) } else { a }
}

fn wide(a: [f32; 3]) -> V3 {
    a.map(f64::from)
}

fn narrow(a: V3) -> [f32; 3] {
    a.map(|v| v as f32)
}

/// Which solid a boolean keeps.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Boolean {
    /// What is in either.
    Union,
    /// What is in the first and not the second.
    Subtract,
    /// What is in both.
    Intersect,
}

/// A vertex with every attribute a cut carries between its corners.
#[derive(Debug, Clone, Copy, PartialEq)]
struct Vert {
    p: V3,
    n: [f32; 3],
    uv: [f32; 2],
    tangent: [f32; 4],
    uv1: [f32; 2],
    color: [f32; 4],
}

impl Vert {
    fn lerp(&self, o: &Vert, t: f64) -> Vert {
        let s = t as f32;
        let l = |a: f32, b: f32| a + (b - a) * s;
        Vert {
            p: core::array::from_fn(|i| self.p[i] + (o.p[i] - self.p[i]) * t),
            n: core::array::from_fn(|i| l(self.n[i], o.n[i])),
            uv: core::array::from_fn(|i| l(self.uv[i], o.uv[i])),
            tangent: core::array::from_fn(|i| l(self.tangent[i], o.tangent[i])),
            uv1: core::array::from_fn(|i| l(self.uv1[i], o.uv1[i])),
            color: core::array::from_fn(|i| l(self.color[i], o.color[i])),
        }
    }

    /// Whether it orders before `o`, by position: a cut works out an edge's
    /// crossing from the same end whichever triangle's edge it is.
    fn before(&self, o: &Vert) -> bool {
        self.p.map(f64::to_bits) < o.p.map(f64::to_bits)
    }
}

/// A plane: its unit normal and its offset along it.
#[derive(Debug, Clone, Copy, PartialEq)]
struct Plane {
    n: V3,
    d: f64,
}

impl Plane {
    fn of(t: &[Vert; 3]) -> Option<Plane> {
        let c = cross(sub(t[1].p, t[0].p), sub(t[2].p, t[0].p));
        let len = dot(c, c).sqrt();
        (len > 0.0).then(|| {
            let n = c.map(|v| v / len);
            Plane {
                n,
                d: dot(n, t[0].p),
            }
        })
    }

    fn at(&self, p: V3) -> f64 {
        dot(self.n, p) - self.d
    }
}

/// A mesh as a solid: its triangles of any area, their planes and boxes,
/// and the box of all of them.
struct Solid {
    tris: Vec<[Vert; 3]>,
    /// Each triangle's corners' indices into its mesh's vertices.
    corners: Vec<[u32; 3]>,
    /// Its mesh's vertices, placed and snapped.
    verts: Vec<Vert>,
    planes: Vec<Plane>,
    boxes: Vec<(V3, V3)>,
    lo: V3,
    hi: V3,
}

impl Solid {
    /// `mesh` placed by `at`, its positions snapped to a grid `step`
    /// apart: corners and faces apart by less than their precision held
    /// are one.
    fn new(mesh: &SceneMesh, at: Option<&Mat4>, step: f64) -> Solid {
        let (linear, normals) = match at {
            Some(m) => (Some(*m), Some(m.invert().transpose())),
            None => (None, None),
        };
        let apply = |m: &Mat4, p: [f32; 3], w: f64| {
            let v = m.v.map(f64::from);
            let p = wide(p);
            [
                v[0] * p[0] + v[4] * p[1] + v[8] * p[2] + v[12] * w,
                v[1] * p[0] + v[5] * p[1] + v[9] * p[2] + v[13] * w,
                v[2] * p[0] + v[6] * p[1] + v[10] * p[2] + v[14] * w,
            ]
        };
        // A placement that mirrors turns its triangles inside out.
        let mirrored = linear.is_some_and(|m| m.determinant() < 0.0);
        let verts: Vec<Vert> = mesh
            .vertices
            .iter()
            .enumerate()
            .map(|(i, v): (usize, &SceneVertex)| {
                let extra = mesh.extras.get(i).copied().unwrap_or_default();
                let (p, n, t) = match (&linear, &normals) {
                    (Some(m), Some(nm)) => {
                        let t = unit(apply(m, [v.tangent[0], v.tangent[1], v.tangent[2]], 0.0));
                        let t = narrow(t);
                        (
                            apply(m, v.position, 1.0),
                            narrow(unit(apply(nm, v.normal, 0.0))),
                            [t[0], t[1], t[2], v.tangent[3]],
                        )
                    }
                    _ => (wide(v.position), v.normal, v.tangent),
                };
                let p = p.map(|c| (c / step).round() * step);
                Vert {
                    p,
                    n,
                    uv: v.uv,
                    tangent: t,
                    uv1: extra.uv1,
                    color: extra.rgba(),
                }
            })
            .collect();
        let mut solid = Solid {
            tris: Vec::new(),
            corners: Vec::new(),
            verts: Vec::new(),
            planes: Vec::new(),
            boxes: Vec::new(),
            lo: [f64::MAX; 3],
            hi: [f64::MIN; 3],
        };
        for t in mesh.indices.as_chunks::<3>().0 {
            let mut corners = *t;
            if mirrored {
                corners.swap(1, 2);
            }
            let t = corners.map(|i| verts[i as usize]);
            // A triangle of no area bounds nothing.
            let Some(plane) = Plane::of(&t) else {
                continue;
            };
            let lo: V3 = core::array::from_fn(|k| t[0].p[k].min(t[1].p[k]).min(t[2].p[k]));
            let hi: V3 = core::array::from_fn(|k| t[0].p[k].max(t[1].p[k]).max(t[2].p[k]));
            for k in 0..3 {
                solid.lo[k] = solid.lo[k].min(lo[k]);
                solid.hi[k] = solid.hi[k].max(hi[k]);
            }
            solid.tris.push(t);
            solid.corners.push(corners);
            solid.planes.push(plane);
            solid.boxes.push((lo, hi));
        }
        solid.verts = verts;
        solid
    }

    /// Its triangles' indices whose boxes reach `lo..hi`, `eps` about.
    fn within(&self, lo: V3, hi: V3, eps: f64) -> Vec<u32> {
        (0..self.tris.len() as u32)
            .filter(|&i| overlap(self.boxes[i as usize], (lo, hi), eps))
            .collect()
    }

    /// The hierarchy its rays cast against.
    fn rays(&self) -> BakeScene {
        BakeScene::of_triangles(self.tris.iter().map(|t| t.map(|v| narrow(v.p))))
    }
}

/// The box `mesh`'s vertices fill placed by `at`, about.
fn reach(mesh: &SceneMesh, at: Option<&Mat4>) -> (V3, V3) {
    let (mut lo, mut hi) = ([f64::MAX; 3], [f64::MIN; 3]);
    for v in &mesh.vertices {
        for k in 0..3 {
            lo[k] = lo[k].min(f64::from(v.position[k]));
            hi[k] = hi[k].max(f64::from(v.position[k]));
        }
    }
    let Some(m) = at else {
        return (lo, hi);
    };
    let v = m.v.map(f64::from);
    let (mut plo, mut phi) = ([f64::MAX; 3], [f64::MIN; 3]);
    for c in 0..8 {
        let p = [
            if c & 1 == 0 { lo[0] } else { hi[0] },
            if c & 2 == 0 { lo[1] } else { hi[1] },
            if c & 4 == 0 { lo[2] } else { hi[2] },
        ];
        for k in 0..3 {
            let q = v[k] * p[0] + v[4 + k] * p[1] + v[8 + k] * p[2] + v[12 + k];
            plo[k] = plo[k].min(q);
            phi[k] = phi[k].max(q);
        }
    }
    (plo, phi)
}

fn overlap(a: (V3, V3), b: (V3, V3), eps: f64) -> bool {
    (0..3).all(|k| a.0[k] <= b.1[k] + eps && b.0[k] <= a.1[k] + eps)
}

/// How a triangle meets another.
enum Meeting {
    Apart,
    /// Each crosses the other's plane where the other is.
    Crossing,
    /// They lie in one plane and their boxes overlap.
    Coplanar,
}

/// How triangle `a` of plane `pa` meets `b` of plane `pb`, `eps` the
/// distance within which a point is on a plane.
fn meeting(a: &[Vert; 3], pa: &Plane, b: &[Vert; 3], pb: &Plane, eps: f64) -> Meeting {
    let db = b.map(|v| pa.at(v.p));
    let da = a.map(|v| pb.at(v.p));
    let on = |d: &[f64; 3]| d.iter().all(|x| x.abs() <= eps);
    if on(&db) && on(&da) {
        return Meeting::Coplanar;
    }
    // Across the plane, or along it by an edge: where one's edge lies in
    // the other's plane, the surfaces meet along it all the same.
    let meets = |d: &[f64; 3]| {
        (d.iter().any(|&x| x > eps) && d.iter().any(|&x| x < -eps))
            || d.iter().filter(|x| x.abs() <= eps).count() == 2
    };
    if !meets(&db) || !meets(&da) {
        return Meeting::Apart;
    }
    // Each one's span along the line the planes meet in.
    let line = cross(pa.n, pb.n);
    let span = |t: &[Vert; 3], d: &[f64; 3]| {
        let (mut lo, mut hi) = (f64::MAX, f64::MIN);
        for i in 0..3 {
            let j = (i + 1) % 3;
            let mut take = |p: V3| {
                let s = dot(line, p);
                lo = lo.min(s);
                hi = hi.max(s);
            };
            if d[i].abs() <= eps {
                take(t[i].p);
            }
            if (d[i] > eps && d[j] < -eps) || (d[i] < -eps && d[j] > eps) {
                let f = d[i] / (d[i] - d[j]);
                take(core::array::from_fn(|k| {
                    t[i].p[k] + (t[j].p[k] - t[i].p[k]) * f
                }));
            }
        }
        (lo, hi)
    };
    let (sa, sb) = (span(a, &da), span(b, &db));
    // Spans that only just meet, or just miss, count as meeting: a
    // neighbour of a triangle cut by a plane through their shared edge's
    // crossing is cut by it too, so both put that crossing on the edge.
    let slack = eps * dot(line, line).sqrt() + 0.01 * (sa.1 - sa.0).max(sb.1 - sb.0);
    if sa.0 <= sb.1 + slack && sb.0 <= sa.1 + slack {
        Meeting::Crossing
    } else {
        Meeting::Apart
    }
}

/// How a piece of one solid's surface lies against the other.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Side {
    Outside,
    Inside,
    /// On a face of the other's facing its way.
    Along,
    /// On a face of the other's facing against it.
    Against,
}

/// What a triangle near the other solid is cut by, each plane with the
/// other's triangle it is of (none for an edge's), and the other's
/// triangles in its plane; and of each plane the other's triangles past
/// the first that lie in it too.
#[derive(Default)]
struct Cuts {
    planes: Vec<(Plane, Option<u32>)>,
    also: Vec<(u16, u32)>,
    coplanar: Vec<u32>,
}

impl Cuts {
    fn add(&mut self, p: Plane, of: Option<u32>) {
        match self.planes.iter().position(|q| q.0 == p) {
            Some(k) => {
                if let Some(j) = of {
                    self.also.push((k as u16, j));
                }
            }
            None => self.planes.push((p, of)),
        }
    }

    /// The other's triangles cut `k` is the plane of.
    fn of(&self, k: u16) -> impl Iterator<Item = u32> + '_ {
        self.planes[usize::from(k)]
            .1
            .into_iter()
            .chain(self.also.iter().filter(move |a| a.0 == k).map(|a| a.1))
    }
}

/// What a piece's edge lies along: its triangle's edge `k`, or the line
/// where cut `k` met it.
#[derive(Debug, Clone, Copy, PartialEq)]
enum Along {
    Edge(u8),
    Cut(u16),
}

/// Where the segment `a`..`b` crosses `p`, worked out from its end first
/// by position, so it is the same point whichever way it is asked.
fn edge_cross(a: V3, b: V3, p: &Plane) -> V3 {
    let (a, b) = if a.map(f64::to_bits) < b.map(f64::to_bits) {
        (a, b)
    } else {
        (b, a)
    };
    let (da, db) = (p.at(a), p.at(b));
    let f = da / (da - db);
    core::array::from_fn(|k| a[k] + (b[k] - a[k]) * f)
}

/// The edge triangles `i` and `j` of `solid` share, by position.
fn shared_edge(solid: &Solid, i: u32, j: u32) -> Option<(V3, V3)> {
    let (s, t) = (&solid.tris[i as usize], &solid.tris[j as usize]);
    let mut common = s
        .iter()
        .filter(|v| t.iter().any(|w| w.p == v.p))
        .map(|v| v.p);
    Some((common.next()?, common.next()?))
}

/// The planes through each edge of triangle `t` across its plane `p`.
fn edge_planes(t: &[Vert; 3], p: &Plane) -> [Plane; 3] {
    core::array::from_fn(|i| {
        let (a, b) = (t[i].p, t[(i + 1) % 3].p);
        let n = unit(cross(p.n, sub(b, a)));
        Plane { n, d: dot(n, a) }
    })
}

/// A piece of a triangle: its corners, each with what the edge from it to
/// the next lies along.
type Piece = Vec<(Vert, Along)>;

/// `poly`, convex, a piece of triangle `corners`, split by `plane`, cut
/// `index`, into the part in front of it and the part behind, `cross` the
/// vertex where an edge from the first vertex to the second along the
/// third crosses it; `None` where it lies on one side, within `eps`.
///
/// A vertex is on the plane within `eps` of it; but one on an edge of its
/// triangle within `eps` along that edge of where the edge crosses it, so
/// the triangle across that edge, which may not hold the vertex, puts the
/// crossing where this one does.
fn split(
    poly: &[(Vert, Along)],
    corners: &[Vert; 3],
    plane: &Plane,
    index: u16,
    eps: f64,
    cross: impl Fn(&Vert, &Vert, Along) -> Vert,
    meet: impl Fn(u16) -> Option<V3>,
) -> Option<(Piece, Piece)> {
    let n = poly.len();
    let class = |d: f64| -> i8 {
        if d > eps {
            1
        } else if d < -eps {
            -1
        } else {
            0
        }
    };
    let ends: [i8; 3] = core::array::from_fn(|k| class(plane.at(corners[k].p)));
    // The edge of its triangle vertex `i` lies within, if it is not a
    // corner.
    let edge_of = |i: usize| -> Option<usize> {
        let (before, after) = (poly[(i + n - 1) % n].1, poly[i].1);
        let k = match (before, after) {
            (Along::Edge(a), Along::Edge(b)) if a == b => usize::from(a),
            (Along::Edge(k), Along::Cut(_)) | (Along::Cut(_), Along::Edge(k)) => usize::from(k),
            _ => return None,
        };
        let p = poly[i].0.p;
        (p != corners[k].p && p != corners[(k + 1) % 3].p).then_some(k)
    };
    // Where vertex `i` ends or starts a run along a cut whose line meets
    // the plane at a point the other side works out too, its side by
    // where it is along that line from that point.
    let along_cut = |i: usize| -> Option<i8> {
        let v = poly[i].0.p;
        for (q, w) in [
            (poly[i].1, poly[(i + 1) % n].0.p),
            (poly[(i + n - 1) % n].1, poly[(i + n - 1) % n].0.p),
        ] {
            let Along::Cut(q) = q else {
                continue;
            };
            let Some(x) = meet(q) else {
                continue;
            };
            let (a, b) = if v.map(f64::to_bits) < w.map(f64::to_bits) {
                (v, w)
            } else {
                (w, v)
            };
            let e = sub(b, a);
            let len = dot(e, e).sqrt();
            if len <= 0.0 {
                continue;
            }
            let dir = e.map(|c| c / len);
            let slope = dot(plane.n, dir);
            if slope.abs() < 1e-6 {
                continue;
            }
            let s = dot(sub(v, x), dir);
            return Some(if s.abs() <= eps {
                0
            } else if (s > 0.0) == (slope > 0.0) {
                1
            } else {
                -1
            });
        }
        None
    };
    let cls: Vec<i8> = (0..n)
        .map(|i| {
            let v = poly[i].0.p;
            let Some(k) = edge_of(i) else {
                return along_cut(i).unwrap_or_else(|| class(plane.at(v)));
            };
            let (a, b) = (corners[k].p, corners[(k + 1) % 3].p);
            let (ca, cb) = (ends[k], ends[(k + 1) % 3]);
            let e = sub(b, a);
            let len = dot(e, e).sqrt().max(1e-300);
            let from = |q: V3| dot(sub(v, q), e) / len;
            match (ca, cb) {
                (0, 0) => 0,
                (0, c) => {
                    if from(a) <= eps {
                        0
                    } else {
                        c
                    }
                }
                (c, 0) => {
                    if from(b) >= -eps {
                        0
                    } else {
                        c
                    }
                }
                (x, y) if x == y => x,
                (x, y) => {
                    let s = from(edge_cross(a, b, plane));
                    if s.abs() <= eps {
                        0
                    } else if s > 0.0 {
                        y
                    } else {
                        x
                    }
                }
            }
        })
        .collect();
    if !cls.contains(&1) || !cls.contains(&-1) {
        return None;
    }
    let (mut front, mut back): (Piece, Piece) = (Vec::new(), Vec::new());
    for i in 0..n {
        let j = (i + 1) % n;
        let (vi, along) = poly[i];
        // From a vertex on the plane to the next also on it, along the cut.
        let on_cut = cls[i] == 0 && cls[j] == 0;
        let tag = if on_cut { Along::Cut(index) } else { along };
        if cls[i] >= 0 {
            front.push((vi, tag));
        }
        if cls[i] <= 0 {
            back.push((vi, tag));
        }
        if cls[i] * cls[j] < 0 {
            let x = cross(&vi, &poly[j].0, along);
            // From the crossing: on the side being left, along the cut;
            // on the side entered, along the edge.
            if cls[i] > 0 {
                front.push((x, Along::Cut(index)));
                back.push((x, along));
            } else {
                back.push((x, Along::Cut(index)));
                front.push((x, along));
            }
        }
    }
    // A part's run from a vertex on the plane to the next on it is along
    // the cut.
    let on = |p: V3| {
        poly.iter()
            .zip(&cls)
            .find(|(v, _)| v.0.p == p)
            .is_none_or(|(_, &c)| c == 0)
    };
    for part in [&mut front, &mut back] {
        let m = part.len();
        for k in 0..m {
            if on(part[k].0.p) && on(part[(k + 1) % m].0.p) {
                part[k].1 = Along::Cut(index);
            }
        }
    }
    Some((front, back))
}

/// Whether `p`, in triangle `t`'s plane, lies within it, `eps` inside its
/// edges.
fn within_triangle(p: V3, t: &[Vert; 3], n: V3, eps: f64) -> bool {
    (0..3).all(|i| {
        let (a, b) = (t[i].p, t[(i + 1) % 3].p);
        let e = sub(b, a);
        let len = dot(e, e).sqrt();
        len > 0.0 && dot(cross(e, sub(p, a)), n) / len > eps
    })
}

impl SceneMesh {
    /// The boolean `op` of it and `other` placed by `place` in its space,
    /// each the solid its triangles bound: closed, facing out. The
    /// result's vertices carry their triangles' normals, texture
    /// coordinates, tangents and colors, worked out between the corners
    /// where a cut makes one; it is closed where both were, and holds no
    /// lightmap.
    pub fn boolean(&self, op: Boolean, other: &SceneMesh, place: Mat4) -> SceneMesh {
        // A grid of a millionth of the two's reach or so, a power of two.
        let (la, ha) = reach(self, None);
        let (lb, hb) = reach(other, Some(&place));
        let size = (0..3)
            .map(|k| ha[k].max(hb[k]) - la[k].min(lb[k]))
            .fold(0.0f64, f64::max)
            .max(1e-30);
        let step = 2f64.powi((size * 1e-6).log2().floor() as i32);
        let a = Solid::new(self, None, step);
        let b = Solid::new(other, Some(&place), step);
        let lo: V3 = core::array::from_fn(|k| a.lo[k].min(b.lo[k]));
        let hi: V3 = core::array::from_fn(|k| a.hi[k].max(b.hi[k]));
        let eps = (dot(sub(hi, lo), sub(hi, lo)).sqrt() * 1e-9).max(1e-15);
        let near_a = a.within(b.lo, b.hi, eps);
        let near_b = b.within(a.lo, a.hi, eps);
        let mut cuts_a: HashMap<u32, Cuts> = HashMap::default();
        let mut cuts_b: HashMap<u32, Cuts> = HashMap::default();
        for_pairs(&a, &near_a, &b, &near_b, eps, |i, j, m| {
            let (ta, pa) = (&a.tris[i as usize], &a.planes[i as usize]);
            let (tb, pb) = (&b.tris[j as usize], &b.planes[j as usize]);
            match m {
                Meeting::Apart => {}
                Meeting::Crossing => {
                    cuts_a.entry(i).or_default().add(*pb, Some(j));
                    cuts_b.entry(j).or_default().add(*pa, Some(i));
                }
                Meeting::Coplanar => {
                    let ca = cuts_a.entry(i).or_default();
                    for p in edge_planes(tb, pb) {
                        ca.add(p, None);
                    }
                    ca.coplanar.push(j);
                    let cb = cuts_b.entry(j).or_default();
                    for p in edge_planes(ta, pa) {
                        cb.add(p, None);
                    }
                    cb.coplanar.push(i);
                }
            }
        });
        let (rays_a, rays_b) = (Rays::new(&a), Rays::new(&b));
        let mut out = Pieces::default();
        // Each side's pieces, kept where `op` keeps them; the second's
        // turned inside out where it subtracts.
        let keep = |first: bool, side: Side| match side {
            Side::Outside => op == Boolean::Union || (op == Boolean::Subtract && first),
            Side::Inside => op == Boolean::Intersect || (op == Boolean::Subtract && !first),
            // Of a face both have, the first's once; of a face they meet
            // at, the first's where the second is cut from it.
            Side::Along => first && op != Boolean::Subtract,
            Side::Against => first && op == Boolean::Subtract,
        };
        let flip_b = op == Boolean::Subtract;
        for (first, solid, near, cuts, other, rays) in [
            (true, &a, &near_a, &cuts_a, &b, &rays_b),
            (false, &b, &near_b, &cuts_b, &a, &rays_a),
        ] {
            let flip = !first && flip_b;
            let mut is_near = vec![false; solid.tris.len()];
            for &i in near {
                is_near[i as usize] = true;
            }
            let whole = whole_sides(solid, &is_near, cuts, rays);
            for (i, t) in solid.tris.iter().enumerate() {
                if let Some(side) = whole[i] {
                    if keep(first, side) {
                        out.push_whole(t, flip, first.then_some(solid.corners[i]));
                    }
                    continue;
                }
                let plane = &solid.planes[i];
                let none = Cuts::default();
                let c = cuts.get(&(i as u32)).unwrap_or(&none);
                let mut pieces: Vec<Piece> = vec![
                    t.iter()
                        .enumerate()
                        .map(|(k, v)| (*v, Along::Edge(k as u8)))
                        .collect(),
                ];
                for (index, &(p, of)) in c.planes.iter().enumerate() {
                    // A crossing on its triangle's edge from that edge's
                    // ends; on a cut by a plane of the other's whose
                    // triangle shares an edge with this one's, where that
                    // edge crosses this triangle's plane: either way the
                    // point the triangles on the other side of it, or the
                    // other solid's, work out.
                    let cross = |u: &Vert, v: &Vert, along: Along| {
                        let at = match along {
                            Along::Edge(k) => {
                                let k = usize::from(k);
                                Some(edge_cross(t[k].p, t[(k + 1) % 3].p, &p))
                            }
                            Along::Cut(q) => match (c.planes[usize::from(q)].1, of) {
                                (Some(q), Some(o)) => shared_edge(other, q, o)
                                    .map(|(e0, e1)| edge_cross(e0, e1, plane)),
                                _ => None,
                            },
                        };
                        let (du, dv) = (p.at(u.p), p.at(v.p));
                        let (a, b, f) = if u.before(v) {
                            (u, v, du / (du - dv))
                        } else {
                            (v, u, dv / (dv - du))
                        };
                        match at {
                            Some(x) => {
                                let e = sub(b.p, a.p);
                                let f = (dot(sub(x, a.p), e) / dot(e, e)).clamp(0.0, 1.0);
                                let mut m = a.lerp(b, f);
                                m.p = x;
                                m
                            }
                            None => a.lerp(b, f),
                        }
                    };
                    // Where a cut by a neighbour of this plane's triangle
                    // meets it: on the edge they share.
                    let meet = |q: u16| match (c.planes[usize::from(q)].1, of) {
                        (Some(q), Some(o)) => {
                            shared_edge(other, q, o).map(|(e0, e1)| edge_cross(e0, e1, plane))
                        }
                        _ => None,
                    };
                    let mut next = Vec::with_capacity(pieces.len() + 1);
                    for poly in pieces {
                        match split(&poly, t, &p, index as u16, eps, cross, meet) {
                            Some((f, b)) => {
                                next.push(f);
                                next.push(b);
                            }
                            None => next.push(poly),
                        }
                    }
                    pieces = next;
                }
                let told = sides(&pieces, plane, c, other, rays, eps);
                for (piece, &side) in pieces.iter().zip(&told) {
                    if keep(first, side) {
                        let poly: Vec<Vert> = piece.iter().map(|v| v.0).collect();
                        out.push(&poly, flip);
                    }
                }
            }
        }
        // Points nearer than half the grid apart are one: a crossing the
        // two sides worked out a hair apart, or a sliver between them.
        out.mesh(eps, step * 0.5, &a.verts)
    }
}

/// The side of each of `solid`'s triangles no cut parts: those past the
/// other's box outside; the rest a run at a time, each run of them meeting
/// edge to edge the side one of them is on, outside where it meets one
/// past the box. `None` for those cut.
fn whole_sides(
    solid: &Solid,
    near: &[bool],
    cuts: &HashMap<u32, Cuts>,
    rays: &Rays,
) -> Vec<Option<Side>> {
    let n = solid.tris.len();
    let uncut = |i: usize| near[i] && !cuts.contains_key(&(i as u32));
    let key = |v: &Vert| v.p.map(f64::to_bits);
    // The uncut near triangles' edges, each to its triangle.
    let mut edges: HashMap<([u64; 3], [u64; 3]), u32> = HashMap::default();
    let (mut lo, mut hi) = ([f64::MAX; 3], [f64::MIN; 3]);
    for i in (0..n).filter(|&i| uncut(i)) {
        let t = &solid.tris[i];
        for k in 0..3 {
            edges.insert((key(&t[k]), key(&t[(k + 1) % 3])), i as u32);
        }
        let (l, h) = solid.boxes[i];
        for k in 0..3 {
            lo[k] = lo[k].min(l[k]);
            hi[k] = hi[k].max(h[k]);
        }
    }
    let mut parent: Vec<u32> = (0..n as u32 + 1).collect();
    let outside = n as u32;
    fn root(parent: &mut [u32], mut i: u32) -> u32 {
        while parent[i as usize] != i {
            parent[i as usize] = parent[parent[i as usize] as usize];
            i = parent[i as usize];
        }
        i
    }
    let join = |parent: &mut Vec<u32>, a: u32, b: u32| {
        let (ra, rb) = (root(parent, a), root(parent, b));
        if ra != rb {
            // The outside leads where it is one of them.
            let (lead, led) = if rb == outside { (rb, ra) } else { (ra, rb) };
            parent[led as usize] = lead;
        }
    };
    for i in 0..n {
        let joined_to = if near[i] {
            if !uncut(i) {
                continue;
            }
            i as u32
        } else {
            // A far one meets an uncut one edge to edge only within their
            // box.
            if !overlap(solid.boxes[i], (lo, hi), 0.0) {
                continue;
            }
            outside
        };
        let t = &solid.tris[i];
        for k in 0..3 {
            if let Some(&j) = edges.get(&(key(&t[(k + 1) % 3]), key(&t[k]))) {
                join(&mut parent, joined_to, j);
            }
        }
    }
    let mut told: HashMap<u32, Side> = HashMap::default();
    told.insert(outside, Side::Outside);
    (0..n)
        .map(|i| {
            if !near[i] {
                return Some(Side::Outside);
            }
            if !uncut(i) {
                return None;
            }
            let r = root(&mut parent, i as u32);
            Some(*told.entry(r).or_insert_with(|| {
                let t = &solid.tris[i];
                let c: V3 = core::array::from_fn(|k| (t[0].p[k] + t[1].p[k] + t[2].p[k]) / 3.0);
                rays.side(c, solid.planes[i].n)
            }))
        })
        .collect()
}

/// Every pair of `a`'s near triangles and `b`'s whose boxes overlap, and
/// how they meet, to `f`; found through a grid of `b`'s.
fn for_pairs(
    a: &Solid,
    near_a: &[u32],
    b: &Solid,
    near_b: &[u32],
    eps: f64,
    mut f: impl FnMut(u32, u32, Meeting),
) {
    if near_a.is_empty() || near_b.is_empty() {
        return;
    }
    let lo: V3 = core::array::from_fn(|k| a.lo[k].max(b.lo[k]) - eps);
    let hi: V3 = core::array::from_fn(|k| a.hi[k].min(b.hi[k]) + eps);
    let side = ((near_b.len() as f64).cbrt().ceil() as usize).clamp(1, 64);
    let size: V3 = core::array::from_fn(|k| ((hi[k] - lo[k]) / side as f64).max(1e-300));
    let cell = |p: V3| -> [usize; 3] {
        core::array::from_fn(|k| (((p[k] - lo[k]) / size[k]).max(0.0) as usize).min(side - 1))
    };
    let mut grid: Vec<Vec<u32>> = vec![Vec::new(); side * side * side];
    for &j in near_b {
        let (l, h) = b.boxes[j as usize];
        let (cl, ch) = (cell(l), cell(h));
        for z in cl[2]..=ch[2] {
            for y in cl[1]..=ch[1] {
                for x in cl[0]..=ch[0] {
                    grid[(z * side + y) * side + x].push(j);
                }
            }
        }
    }
    let mut seen = vec![u32::MAX; b.tris.len()];
    for &i in near_a {
        let (l, h) = a.boxes[i as usize];
        let (cl, ch) = (cell(l), cell(h));
        for z in cl[2]..=ch[2] {
            for y in cl[1]..=ch[1] {
                for x in cl[0]..=ch[0] {
                    for &j in &grid[(z * side + y) * side + x] {
                        if seen[j as usize] == i {
                            continue;
                        }
                        seen[j as usize] = i;
                        if !overlap(a.boxes[i as usize], b.boxes[j as usize], eps) {
                            continue;
                        }
                        let m = meeting(
                            &a.tris[i as usize],
                            &a.planes[i as usize],
                            &b.tris[j as usize],
                            &b.planes[j as usize],
                            eps,
                        );
                        f(i, j, m);
                    }
                }
            }
        }
    }
}

/// Its corners' mean.
fn centre(piece: &[(Vert, Along)]) -> V3 {
    let mut c = [0.0f64; 3];
    for (v, _) in piece {
        for k in 0..3 {
            c[k] += v.p[k];
        }
    }
    c.map(|v| v / piece.len() as f64)
}

/// How `piece` of a triangle in `plane`, cut by `cuts`, lies against
/// `other`, where that can be told from where it is: on a face of it
/// where its centre is within one in its plane; where an edge of it runs
/// along where a triangle of the other's crosses it, within that triangle,
/// on the side of that triangle it lies. The second holds for a sliver as
/// for any piece, as its side of the cut is the side its farthest corner
/// from it is on.
fn told(
    piece: &[(Vert, Along)],
    plane: &Plane,
    cuts: &Cuts,
    other: &Solid,
    eps: f64,
) -> Option<Side> {
    let c = centre(piece);
    for &j in &cuts.coplanar {
        let (t, p) = (&other.tris[j as usize], &other.planes[j as usize]);
        if within_triangle(c, t, p.n, eps) {
            return Some(if dot(p.n, plane.n) > 0.0 {
                Side::Along
            } else {
                Side::Against
            });
        }
    }
    for (k, &(v, along)) in piece.iter().enumerate() {
        let Along::Cut(q) = along else {
            continue;
        };
        let cut = cuts.planes[usize::from(q)].0;
        let w = piece[(k + 1) % piece.len()].0;
        let mid: V3 = core::array::from_fn(|i| (v.p[i] + w.p[i]) * 0.5);
        let on = cuts.of(q).any(|j| {
            let (t, p) = (&other.tris[j as usize], &other.planes[j as usize]);
            within_triangle(mid, t, p.n, eps)
        });
        if !on {
            continue;
        }
        let far = piece
            .iter()
            .map(|(u, _)| cut.at(u.p))
            .fold(0.0f64, |m, d| if d.abs() > m.abs() { d } else { m });
        if far.abs() > eps {
            return Some(if far > 0.0 {
                Side::Outside
            } else {
                Side::Inside
            });
        }
    }
    None
}

/// Whether the piece edge `a`..`b` along a cut runs where none of the
/// other's triangles crossing this one is: past the triangle of its
/// plane, so the surface does not cross there and the pieces either side
/// of it are on one side.
fn past_the_other(a: V3, b: V3, cuts: &Cuts, other: &Solid, eps: f64) -> bool {
    let mid: V3 = core::array::from_fn(|i| (a[i] + b[i]) * 0.5);
    cuts.planes.iter().enumerate().all(|(k, &(p, of))| {
        if p.at(mid).abs() > 4.0 * eps {
            return true;
        }
        // An edge's plane parts a face shared from one not.
        of.is_some()
            && cuts
                .of(k as u16)
                .all(|j| !within_triangle(mid, &other.tris[j as usize], p.n, -4.0 * eps))
    })
}

/// The sides of a triangle's `pieces`: each told from where it is where
/// it can be; else that of a piece it meets across a cut past the other's
/// triangles; else by rays, one run of such pieces at a time.
fn sides(
    pieces: &[Piece],
    plane: &Plane,
    cuts: &Cuts,
    other: &Solid,
    rays: &Rays,
    eps: f64,
) -> Vec<Side> {
    let n = pieces.len();
    let mut side: Vec<Option<Side>> = pieces
        .iter()
        .map(|p| told(p, plane, cuts, other, eps))
        .collect();
    if side.iter().all(Option::is_some) {
        return side.into_iter().flatten().collect();
    }
    // Pieces meeting across a cut past the other's triangles, joined.
    let mut group: Vec<usize> = (0..n).collect();
    fn root(group: &mut [usize], mut i: usize) -> usize {
        while group[i] != i {
            group[i] = group[group[i]];
            i = group[i];
        }
        i
    }
    let key = |v: &Vert| v.p.map(f64::to_bits);
    for i in 0..n {
        let pi = &pieces[i];
        for k in 0..pi.len() {
            let Along::Cut(_) = pi[k].1 else {
                continue;
            };
            let (a, b) = (pi[k].0, pi[(k + 1) % pi.len()].0);
            for (j, pj) in pieces.iter().enumerate().skip(i + 1) {
                let across = (0..pj.len())
                    .any(|m| key(&pj[m].0) == key(&b) && key(&pj[(m + 1) % pj.len()].0) == key(&a));
                if across && past_the_other(a.p, b.p, cuts, other, eps) {
                    let (ri, rj) = (root(&mut group, i), root(&mut group, j));
                    group[ri.max(rj)] = ri.min(rj);
                }
            }
        }
    }
    // Each run's side, from a piece of it told; else by rays.
    let mut run: Vec<Option<Side>> = vec![None; n];
    for (i, &s) in side.iter().enumerate() {
        let r = root(&mut group, i);
        // A piece on a face shares it with no run.
        if let (Some(s), None) = (s, run[r])
            && !matches!(s, Side::Along | Side::Against)
        {
            run[r] = Some(s);
        }
    }
    for i in 0..n {
        if side[i].is_none() {
            let r = root(&mut group, i);
            let s = *run[r].get_or_insert_with(|| rays.side(centre(&pieces[i]), plane.n));
            side[i] = Some(s);
        }
    }
    side.into_iter().flatten().collect()
}

/// The rays a piece is told by, cast at the other solid: against each of
/// its triangles for the first few, through a hierarchy built then for
/// the rest.
struct Rays<'a> {
    solid: &'a Solid,
    cast: core::cell::Cell<u32>,
    tree: OnceCell<BakeScene>,
}

/// Rays cast at every triangle before a hierarchy pays.
const FEW_RAYS: u32 = 6;

impl<'a> Rays<'a> {
    fn new(solid: &'a Solid) -> Rays<'a> {
        Rays {
            solid,
            cast: core::cell::Cell::new(0),
            tree: OnceCell::new(),
        }
    }

    /// Whether the nearest of the solid's faces a ray from `from` along
    /// unit `dir` meets is seen from behind.
    fn behind(&self, from: V3, dir: V3) -> bool {
        let n = self.cast.get();
        self.cast.set(n + 1);
        if n < FEW_RAYS {
            let mut best = (f64::INFINITY, false);
            for (t, p) in self.solid.tris.iter().zip(&self.solid.planes) {
                if let Some(d) = ray_meets(from, dir, t)
                    && d < best.0
                {
                    best = (d, dot(p.n, dir) > 0.0);
                }
            }
            return best.1;
        }
        let tree = self.tree.get_or_init(|| self.solid.rays());
        tree.nearest(narrow(from), narrow(dir), 0.0, f32::INFINITY)
            .is_some_and(|(_, tri)| dot(wide(tree.face(tri).0), dir) > 0.0)
    }

    /// The side of the solid point `c` on a surface facing `n` is on: inside
    /// where most of three rays from it first meet a face from behind.
    fn side(&self, c: V3, n: V3) -> Side {
        let helper = if n[0].abs() < 0.9 {
            [1.0, 0.0, 0.0]
        } else {
            [0.0, 1.0, 0.0]
        };
        let t = unit(cross(n, helper));
        let s = cross(n, t);
        let dirs: [V3; 3] = [
            unit(core::array::from_fn(|k| n[k] + 0.31 * t[k] + 0.17 * s[k])),
            unit(core::array::from_fn(|k| n[k] - 0.43 * t[k] + 0.29 * s[k])),
            unit(core::array::from_fn(|k| -n[k] + 0.23 * t[k] - 0.37 * s[k])),
        ];
        let inside = dirs.iter().filter(|&&d| self.behind(c, d)).count();
        if inside >= 2 {
            Side::Inside
        } else {
            Side::Outside
        }
    }
}

/// How far along unit `dir` from `from` the ray meets triangle `t`, past
/// its start.
fn ray_meets(from: V3, dir: V3, t: &[Vert; 3]) -> Option<f64> {
    let (e1, e2) = (sub(t[1].p, t[0].p), sub(t[2].p, t[0].p));
    let p = cross(dir, e2);
    let det = dot(e1, p);
    if det.abs() < 1e-300 {
        return None;
    }
    let inv = 1.0 / det;
    let s = sub(from, t[0].p);
    let u = dot(s, p) * inv;
    if !(0.0..=1.0).contains(&u) {
        return None;
    }
    let q = cross(s, e1);
    let v = dot(dir, q) * inv;
    if v < 0.0 || u + v > 1.0 {
        return None;
    }
    let d = dot(e2, q) * inv;
    (d > 0.0).then_some(d)
}

/// The pieces a boolean keeps, as convex polygons, and the triangles it
/// keeps whole from past the other's box, which nothing moves.
#[derive(Default)]
struct Pieces {
    polys: Vec<Vec<Vert>>,
    whole: Vec<[Vert; 3]>,
    /// The first solid's whole triangles as they were, with their corners.
    first: Vec<([Vert; 3], [u32; 3])>,
    /// The corners of those far from the pieces.
    far: Vec<[u32; 3]>,
}

/// `poly` turned inside out.
fn flipped(poly: &mut [Vert]) {
    poly.reverse();
    for v in poly {
        v.n = v.n.map(|x| -x);
        v.tangent[3] = -v.tangent[3];
    }
}

impl Pieces {
    fn push(&mut self, poly: &[Vert], flip: bool) {
        let mut p = poly.to_vec();
        if flip {
            flipped(&mut p);
        }
        self.polys.push(p);
    }

    /// Which whole triangles share a corner with a piece: only those can
    /// meet one along an edge.
    fn touching(&self, eps: f64) -> Vec<bool> {
        let (mut lo, mut hi) = ([f64::MAX; 3], [f64::MIN; 3]);
        let mut at: HashMap<[u64; 3], ()> = HashMap::default();
        for v in self.polys.iter().flatten() {
            for k in 0..3 {
                lo[k] = lo[k].min(v.p[k] - eps);
                hi[k] = hi[k].max(v.p[k] + eps);
            }
            at.insert(v.p.map(f64::to_bits), ());
        }
        self.whole
            .iter()
            .map(|t| {
                t.iter().any(|v| {
                    (0..3).all(|k| v.p[k] >= lo[k] && v.p[k] <= hi[k])
                        && at.contains_key(&v.p.map(f64::to_bits))
                })
            })
            .collect()
    }

    /// A whole triangle, with its corners' indices into the first
    /// solid's vertices where it is one of that solid's as it was.
    fn push_whole(&mut self, t: &[Vert; 3], flip: bool, corners: Option<[u32; 3]>) {
        let mut t = *t;
        if flip {
            flipped(&mut t);
        }
        match corners {
            Some(c) if !flip => self.first.push((t, c)),
            _ => self.whole.push(t),
        }
    }

    /// Of the first solid's whole triangles, those with a corner within
    /// `margin` of the pieces' box go with the other whole ones, which the
    /// welds, the clusters and the closing look at; the rest, which nothing
    /// they do can reach, are left as they are.
    fn part_far(&mut self, margin: f64) {
        let (mut lo, mut hi) = ([f64::MAX; 3], [f64::MIN; 3]);
        for v in self.polys.iter().flatten() {
            for k in 0..3 {
                lo[k] = lo[k].min(v.p[k] - margin);
                hi[k] = hi[k].max(v.p[k] + margin);
            }
        }
        let inside = |p: V3| (0..3).all(|k| p[k] >= lo[k] && p[k] <= hi[k]);
        let mut far = Vec::with_capacity(self.first.len());
        for (t, c) in self.first.drain(..) {
            if t.iter().any(|v| inside(v.p)) {
                self.whole.push(t);
            } else {
                far.push(c);
            }
        }
        self.far = far;
    }

    /// Its pieces as one mesh: each edge a cut left a vertex on its far
    /// side given that vertex, then each piece in triangles.
    fn mesh(mut self, eps: f64, near: f64, verts: &[Vert]) -> SceneMesh {
        self.part_far(2.0 * (eps + near));
        self.weld(eps);
        self.close(eps);
        self.cluster(near);
        let mut out = Assembly::default();
        for t in &self.whole {
            for v in t {
                let i = out.id(v);
                out.indices.push(i);
            }
        }
        for poly in &self.polys {
            for [a, b, c] in triangulate(poly) {
                // Corners a single point once narrowed bound nothing.
                let [pa, pb, pc] = [a.p, b.p, c.p].map(narrow);
                if pa == pb || pb == pc || pc == pa {
                    continue;
                }
                let t = [out.id(&a), out.id(&b), out.id(&c)];
                out.indices.extend(t);
            }
        }
        // The far triangles by their corners: one vertex each corner made,
        // keyed as the rest only where one of theirs may be the same.
        let (mut lo, mut hi) = ([f64::MAX; 3], [f64::MIN; 3]);
        for v in self
            .polys
            .iter()
            .flatten()
            .chain(self.whole.iter().flatten())
        {
            for k in 0..3 {
                lo[k] = lo[k].min(v.p[k]);
                hi[k] = hi[k].max(v.p[k]);
            }
        }
        let among = |p: V3| (0..3).all(|k| p[k] >= lo[k] && p[k] <= hi[k]);
        let mut made = vec![u32::MAX; verts.len()];
        for c in &self.far {
            for &i in c {
                let v = &verts[i as usize];
                if made[i as usize] == u32::MAX {
                    made[i as usize] = if among(v.p) { out.id(v) } else { out.push(v) };
                }
                out.indices.push(made[i as usize]);
            }
        }
        let mut mesh = SceneMesh::new(out.vertices, &out.colors, &out.indices);
        for (e, uv1) in mesh.extras.iter_mut().zip(out.uv1) {
            e.uv1 = uv1;
        }
        mesh
    }

    /// Each vertex moved onto the first within `eps` of it: a point of the
    /// two surfaces' meeting each side worked out its own way is one.
    fn weld(&mut self, eps: f64) {
        let size = 4.0 * eps;
        let cell = |p: V3| p.map(|v| (v / size).floor() as i64);
        let mut grid: HashMap<[i64; 3], Vec<V3>> = HashMap::default();
        // The whole triangles' first: they stay where they are.
        let touching = self.touching(eps);
        for v in self
            .whole
            .iter()
            .zip(&touching)
            .filter(|w| *w.1)
            .flat_map(|w| w.0)
        {
            let ps = grid.entry(cell(v.p)).or_default();
            if !ps.contains(&v.p) {
                ps.push(v.p);
            }
        }
        for poly in &mut self.polys {
            for v in poly.iter_mut() {
                let c = cell(v.p);
                let mut found = None;
                'search: for dz in -1..=1 {
                    for dy in -1..=1 {
                        for dx in -1..=1 {
                            if let Some(ps) = grid.get(&[c[0] + dx, c[1] + dy, c[2] + dz]) {
                                for q in ps {
                                    let d = sub(*q, v.p);
                                    if dot(d, d) <= eps * eps {
                                        found = Some(*q);
                                        break 'search;
                                    }
                                }
                            }
                        }
                    }
                }
                match found {
                    Some(q) => v.p = q,
                    None => grid.entry(c).or_default().push(v.p),
                }
            }
            // Corners welded into one are one.
            poly.dedup_by(|a, b| a.p == b.p);
            while poly.len() > 1 && poly[0].p == poly[poly.len() - 1].p {
                poly.pop();
            }
        }
        self.polys.retain(|p| p.len() >= 3);
    }

    /// Every vertex within `near` of another, and so on, moved onto the
    /// first of them: closing what is open between points that near.
    fn cluster(&mut self, near: f64) {
        let mut points: Vec<V3> = self.polys.iter().flatten().map(|v| v.p).collect();
        points.sort_unstable_by(|a, b| a.map(f64::to_bits).cmp(&b.map(f64::to_bits)));
        points.dedup();
        let cell = |p: V3| p.map(|v| (v / near).floor() as i64);
        let mut grid: HashMap<[i64; 3], Vec<u32>> = HashMap::default();
        for (i, p) in points.iter().enumerate() {
            grid.entry(cell(*p)).or_default().push(i as u32);
        }
        // Those the whole triangles hold stay where they are.
        let touching = self.touching(near);
        let fixed: HashMap<[u64; 3], ()> = self
            .whole
            .iter()
            .zip(&touching)
            .filter(|w| *w.1)
            .flat_map(|w| w.0)
            .map(|v| (v.p.map(f64::to_bits), ()))
            .collect();
        let pinned: Vec<bool> = points
            .iter()
            .map(|p| fixed.contains_key(&p.map(f64::to_bits)))
            .collect();
        let mut parent: Vec<u32> = (0..points.len() as u32).collect();
        fn root(parent: &mut [u32], mut i: u32) -> u32 {
            while parent[i as usize] != i {
                parent[i as usize] = parent[parent[i as usize] as usize];
                i = parent[i as usize];
            }
            i
        }
        for (i, p) in points.iter().enumerate() {
            let c = cell(*p);
            for dz in -1..=1 {
                for dy in -1..=1 {
                    for dx in -1..=1 {
                        let Some(ps) = grid.get(&[c[0] + dx, c[1] + dy, c[2] + dz]) else {
                            continue;
                        };
                        for &j in ps {
                            let d = sub(points[j as usize], *p);
                            if j as usize != i && dot(d, d) <= near * near {
                                let (a, b) = (root(&mut parent, i as u32), root(&mut parent, j));
                                if a == b || (pinned[a as usize] && pinned[b as usize]) {
                                    continue;
                                }
                                // A pinned one leads, else the lower index,
                                // so the result does not hang on the order
                                // of the search.
                                let (lead, led) = if pinned[a as usize] {
                                    (a, b)
                                } else if pinned[b as usize] {
                                    (b, a)
                                } else {
                                    (a.min(b), a.max(b))
                                };
                                parent[led as usize] = lead;
                            }
                        }
                    }
                }
            }
        }
        let index: HashMap<[u64; 3], u32> = points
            .iter()
            .enumerate()
            .map(|(i, p)| (p.map(f64::to_bits), i as u32))
            .collect();
        for poly in &mut self.polys {
            for v in poly.iter_mut() {
                let i = index[&v.p.map(f64::to_bits)];
                v.p = points[root(&mut parent, i) as usize];
            }
            poly.dedup_by(|a, b| a.p == b.p);
            while poly.len() > 1 && poly[0].p == poly[poly.len() - 1].p {
                poly.pop();
            }
        }
        self.polys.retain(|p| p.len() >= 3);
    }

    /// Each polygon edge whose reverse no polygon has given the vertices
    /// of such edges that lie along it, in their order along it.
    fn close(&mut self, eps: f64) {
        let key = |v: &Vert| v.p.map(f64::to_bits);
        let mut edges: HashMap<([u64; 3], [u64; 3]), ()> = HashMap::default();
        let touching = self.touching(eps);
        for (t, _) in self.whole.iter().zip(&touching).filter(|w| *w.1) {
            for i in 0..3 {
                edges.insert((key(&t[i]), key(&t[(i + 1) % 3])), ());
            }
        }
        for poly in &self.polys {
            for i in 0..poly.len() {
                let j = (i + 1) % poly.len();
                edges.insert((key(&poly[i]), key(&poly[j])), ());
            }
        }
        // A whole triangle beside a piece whose edge a cut through it
        // past the other's box parted is open there: it takes the parts'
        // vertices like a piece.
        let mut kept = Vec::with_capacity(self.whole.len());
        for (t, near) in self.whole.drain(..).zip(touching) {
            if near && (0..3).any(|i| !edges.contains_key(&(key(&t[(i + 1) % 3]), key(&t[i])))) {
                self.polys.push(t.to_vec());
            } else {
                kept.push(t);
            }
        }
        self.whole = kept;
        // The open edges' ends, by `x`.
        let mut ends: Vec<V3> = Vec::new();
        let mut open = 0usize;
        for poly in &self.polys {
            for i in 0..poly.len() {
                let j = (i + 1) % poly.len();
                if !edges.contains_key(&(key(&poly[j]), key(&poly[i]))) {
                    ends.push(poly[i].p);
                    ends.push(poly[j].p);
                    open += 1;
                }
            }
        }
        if open == 0 {
            return;
        }
        ends.sort_unstable_by(|a, b| a.map(f64::to_bits).cmp(&b.map(f64::to_bits)));
        ends.dedup();
        ends.sort_unstable_by(|a, b| a[0].total_cmp(&b[0]));
        for poly in &mut self.polys {
            let mut grown: Vec<Vert> = Vec::with_capacity(poly.len());
            let mut changed = false;
            for i in 0..poly.len() {
                let j = (i + 1) % poly.len();
                let (u, v) = (poly[i], poly[j]);
                grown.push(u);
                if edges.contains_key(&(key(&v), key(&u))) {
                    continue;
                }
                let e = sub(v.p, u.p);
                let len2 = dot(e, e);
                if len2 <= 0.0 {
                    continue;
                }
                let (x0, x1) = (u.p[0].min(v.p[0]) - eps, u.p[0].max(v.p[0]) + eps);
                let first = ends.partition_point(|p| p[0] < x0);
                let mut on: Vec<(f64, V3)> = Vec::new();
                for &p in ends[first..].iter().take_while(|p| p[0] <= x1) {
                    let t = dot(sub(p, u.p), e) / len2;
                    let along = t * len2.sqrt();
                    if along <= eps || len2.sqrt() - along <= eps {
                        continue;
                    }
                    let foot: V3 = core::array::from_fn(|k| u.p[k] + e[k] * t);
                    let off = sub(p, foot);
                    if dot(off, off) <= eps * eps {
                        on.push((t, p));
                    }
                }
                on.sort_unstable_by(|a, b| a.0.total_cmp(&b.0));
                for (t, p) in on {
                    let mut x = u.lerp(&v, t);
                    x.p = p;
                    grown.push(x);
                    changed = true;
                }
            }
            if changed {
                *poly = grown;
            }
        }
    }
}

/// The result's vertices as they are made, one for each different
/// vertex, and its triangles' corners.
#[derive(Default)]
struct Assembly {
    ids: HashMap<[u32; 18], u32>,
    vertices: Vec<SceneVertex>,
    colors: Vec<[f32; 4]>,
    uv1: Vec<[f32; 2]>,
    indices: Vec<u32>,
}

impl Assembly {
    /// A vertex of `v`'s.
    fn push(&mut self, v: &Vert) -> u32 {
        let t = unit32([v.tangent[0], v.tangent[1], v.tangent[2]]);
        self.vertices.push(SceneVertex {
            position: narrow(v.p),
            normal: unit32(v.n),
            uv: v.uv,
            tangent: [t[0], t[1], t[2], v.tangent[3].signum()],
        });
        self.colors.push(v.color);
        self.uv1.push(v.uv1);
        self.vertices.len() as u32 - 1
    }

    /// The vertex of `v`'s, made once for all alike.
    fn id(&mut self, v: &Vert) -> u32 {
        let p = narrow(v.p);
        let key: [u32; 18] = [
            p[0],
            p[1],
            p[2],
            v.n[0],
            v.n[1],
            v.n[2],
            v.uv[0],
            v.uv[1],
            v.tangent[0],
            v.tangent[1],
            v.tangent[2],
            v.tangent[3],
            v.uv1[0],
            v.uv1[1],
            v.color[0],
            v.color[1],
            v.color[2],
            v.color[3],
        ]
        .map(f32::to_bits);
        if let Some(&i) = self.ids.get(&key) {
            return i;
        }
        let i = self.push(v);
        self.ids.insert(key, i);
        i
    }
}

/// Convex `poly`'s triangles: a fan from a corner both of whose sides
/// hold no vertex along them, so no triangle is of no area; or, where
/// every corner's do, a fan from its centre.
fn triangulate(poly: &[Vert]) -> Vec<[Vert; 3]> {
    let n = poly.len();
    if n < 3 {
        return Vec::new();
    }
    if n == 3 {
        return vec![[poly[0], poly[1], poly[2]]];
    }
    let mut normal = [0.0f64; 3];
    for i in 1..n - 1 {
        let c = cross(sub(poly[i].p, poly[0].p), sub(poly[i + 1].p, poly[0].p));
        for k in 0..3 {
            normal[k] += c[k];
        }
    }
    let area2 = dot(normal, normal);
    // Whether vertex `i` turns, not lying along its neighbours' line.
    let corner = |i: usize| {
        let (a, b, c) = (poly[(i + n - 1) % n].p, poly[i].p, poly[(i + 1) % n].p);
        let x = cross(sub(b, a), sub(c, b));
        let t = dot(x, x);
        t > area2 * 1e-10 && dot(x, normal) > 0.0
    };
    let corners: Vec<bool> = (0..n).map(corner).collect();
    if let Some(apex) =
        (0..n).find(|&i| corners[i] && corners[(i + 1) % n] && corners[(i + n - 1) % n])
    {
        return (1..n - 1)
            .map(|k| [poly[apex], poly[(apex + k) % n], poly[(apex + k + 1) % n]])
            .collect();
    }
    let mut centre = poly[0];
    for (k, v) in poly.iter().enumerate().skip(1) {
        centre = centre.lerp(v, 1.0 / (k + 1) as f64);
    }
    (0..n)
        .map(|i| [centre, poly[i], poly[(i + 1) % n]])
        .collect()
}

#[cfg(test)]
mod tests;
