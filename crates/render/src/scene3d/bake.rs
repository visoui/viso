//! Light baked over still meshes ahead of time: the triangles of a still
//! world in a bounding volume hierarchy rays are cast against, each vertex's
//! ambient occlusion, and a lightmap's sun, sky and still lamps over a
//! mesh's second texture coordinates (laid out by [`SceneMesh::unwrap`]).
//!
//! The bake runs on the CPU, over every core where the target has threads;
//! its rays are a low-discrepancy sequence turned per point, so a bake gives
//! the same texels every time.

use viso_gpu::scene::{TRACE_MAX_TRIANGLES, TRACE_NODE_TEXELS, TRACE_TRIANGLE_TEXELS, TRACE_WIDTH};
use viso_math::Mat4;

use super::Light;
use super::group::{Lightmap, SceneMesh};

type V3 = [f32; 3];

#[inline]
fn sub(a: V3, b: V3) -> V3 {
    [a[0] - b[0], a[1] - b[1], a[2] - b[2]]
}

#[inline]
fn add(a: V3, b: V3) -> V3 {
    [a[0] + b[0], a[1] + b[1], a[2] + b[2]]
}

#[inline]
fn scale(a: V3, k: f32) -> V3 {
    [a[0] * k, a[1] * k, a[2] * k]
}

#[inline]
fn dot(a: V3, b: V3) -> f32 {
    a[0] * b[0] + a[1] * b[1] + a[2] * b[2]
}

#[inline]
fn cross(a: V3, b: V3) -> V3 {
    [
        a[1] * b[2] - a[2] * b[1],
        a[2] * b[0] - a[0] * b[2],
        a[0] * b[1] - a[1] * b[0],
    ]
}

#[inline]
fn unit(a: V3) -> V3 {
    let l = dot(a, a).sqrt();
    if l > 0.0 {
        scale(a, 1.0 / l)
    } else {
        [0.0, 1.0, 0.0]
    }
}

fn lo3(a: V3, b: V3) -> V3 {
    [a[0].min(b[0]), a[1].min(b[1]), a[2].min(b[2])]
}

fn hi3(a: V3, b: V3) -> V3 {
    [a[0].max(b[0]), a[1].max(b[1]), a[2].max(b[2])]
}

/// Half the surface of the box `lo..hi`, what the split cost weighs.
fn half_area(lo: V3, hi: V3) -> f32 {
    let d = sub(hi, lo);
    if d[0] < 0.0 {
        return 0.0;
    }
    d[0] * d[1] + d[1] * d[2] + d[2] * d[0]
}

/// `p` placed by `at`.
pub(crate) fn point(at: &Mat4, p: V3) -> V3 {
    let m = &at.v;
    [
        m[0] * p[0] + m[4] * p[1] + m[8] * p[2] + m[12],
        m[1] * p[0] + m[5] * p[1] + m[9] * p[2] + m[13],
        m[2] * p[0] + m[6] * p[1] + m[10] * p[2] + m[14],
    ]
}

/// Normal `n` turned by `normals`, the inverse transpose of a placement.
pub(crate) fn normal(normals: &Mat4, n: V3) -> V3 {
    let m = &normals.v;
    unit([
        m[0] * n[0] + m[4] * n[1] + m[8] * n[2],
        m[1] * n[0] + m[5] * n[1] + m[9] * n[2],
        m[2] * n[0] + m[6] * n[1] + m[10] * n[2],
    ])
}

/// A triangle as the ray test takes it: a corner and its two edges.
#[derive(Debug, Clone, Copy)]
struct Tri {
    a: V3,
    e1: V3,
    e2: V3,
}

/// A node of the hierarchy: its box; a leaf's triangles `start..start +
/// count`, or for an inner node (`count` 0) its second child at `start`, its
/// first just past it.
#[derive(Debug, Clone, Copy)]
struct Node {
    lo: V3,
    hi: V3,
    start: u32,
    count: u32,
}

/// The most triangles a leaf holds where a split pays; a leaf holds no
/// more than four times as many (what a traced view reads of one).
const LEAF: usize = 4;
/// The bins a split is chosen among along each node's widest axis.
const BINS: usize = 16;
/// The depth past which a node is halved rather than split by cost: a
/// ray's stack holds the rest.
const DEEP: u32 = 32;

/// The triangles of a still world a bake casts its rays against, in a
/// bounding volume hierarchy split by the surface area heuristic.
#[derive(Debug, Clone, Default)]
pub struct BakeScene {
    tris: Vec<Tri>,
    /// Each triangle's diffuse color, linear, in the order of `tris`.
    albedo: Vec<[f32; 3]>,
    /// Each triangle's vertex normals, in the order of `tris`; empty for a
    /// world made without them ([`BakeScene::shaded`]).
    smooth: Vec<[V3; 3]>,
    nodes: Vec<Node>,
    /// Its box's diagonal, what its rays' offsets scale with.
    size: f32,
}

impl BakeScene {
    /// The world of `meshes`, each placed by its transform, its triangles'
    /// colors their vertices'.
    pub fn new<'a>(meshes: impl IntoIterator<Item = (&'a SceneMesh, Mat4)>) -> BakeScene {
        BakeScene::tinted(meshes.into_iter().map(|(m, at)| (m, at, [1.0; 3])))
    }

    /// The world of `meshes`, each placed by its transform, its triangles'
    /// colors their vertices' times its tint (linear): what the light a
    /// probe gathers bounces off.
    pub fn tinted<'a>(
        meshes: impl IntoIterator<Item = (&'a SceneMesh, Mat4, [f32; 3])>,
    ) -> BakeScene {
        BakeScene::made(meshes, false)
    }

    /// [`tinted`](Self::tinted), each triangle keeping its vertices'
    /// normals, so a hit is shaded smooth across it
    /// ([`shading`](Self::shading)): the world a path tracer draws.
    pub fn shaded<'a>(
        meshes: impl IntoIterator<Item = (&'a SceneMesh, Mat4, [f32; 3])>,
    ) -> BakeScene {
        BakeScene::made(meshes, true)
    }

    fn made<'a>(
        meshes: impl IntoIterator<Item = (&'a SceneMesh, Mat4, [f32; 3])>,
        smooth: bool,
    ) -> BakeScene {
        let mut tris = Vec::new();
        let mut albedo = Vec::new();
        let mut normals = Vec::new();
        for (mesh, at, tint) in meshes {
            let turn = at.invert().transpose();
            let n: Vec<V3> = if smooth {
                mesh.vertices
                    .iter()
                    .map(|v| normal(&turn, v.normal))
                    .collect()
            } else {
                Vec::new()
            };
            let p: Vec<V3> = mesh
                .vertices
                .iter()
                .map(|v| point(&at, v.position))
                .collect();
            let color = |i: u32| {
                let c = mesh.extras[i as usize].color;
                let unit = |v: u32| (v & 0xffff) as f32 / 65535.0;
                [unit(c[0]), unit(c[0] >> 16), unit(c[1])]
            };
            for t in mesh.indices.as_chunks::<3>().0 {
                let [a, b, c] = t.map(|i| p[i as usize]);
                let (e1, e2) = (sub(b, a), sub(c, a));
                // A triangle of no area stops no ray.
                if dot(cross(e1, e2), cross(e1, e2)) > 0.0 {
                    tris.push(Tri { a, e1, e2 });
                    let [ca, cb, cc] = t.map(color);
                    albedo.push(core::array::from_fn(|k| {
                        (ca[k] + cb[k] + cc[k]) / 3.0 * tint[k]
                    }));
                    if smooth {
                        normals.push(t.map(|i| n[i as usize]));
                    }
                }
            }
        }
        BakeScene::of(tris, albedo, normals)
    }

    /// The world of `triangles` as they are, white.
    pub(crate) fn of_triangles(triangles: impl IntoIterator<Item = [V3; 3]>) -> BakeScene {
        let tris: Vec<Tri> = triangles
            .into_iter()
            .filter_map(|[a, b, c]| {
                let (e1, e2) = (sub(b, a), sub(c, a));
                (dot(cross(e1, e2), cross(e1, e2)) > 0.0).then_some(Tri { a, e1, e2 })
            })
            .collect();
        let albedo = vec![[1.0; 3]; tris.len()];
        BakeScene::of(tris, albedo, Vec::new())
    }

    fn of(tris: Vec<Tri>, albedo: Vec<[f32; 3]>, smooth: Vec<[V3; 3]>) -> BakeScene {
        if tris.is_empty() {
            return BakeScene::default();
        }
        let boxes: Vec<(V3, V3)> = tris
            .iter()
            .map(|t| {
                let (b, c) = (add(t.a, t.e1), add(t.a, t.e2));
                (lo3(lo3(t.a, b), c), hi3(hi3(t.a, b), c))
            })
            .collect();
        let centres: Vec<V3> = boxes.iter().map(|(l, h)| scale(add(*l, *h), 0.5)).collect();
        let mut order: Vec<u32> = (0..tris.len() as u32).collect();
        let mut nodes = Vec::with_capacity(tris.len() * 2 / LEAF + 1);
        build(&boxes, &centres, &mut order, 0, 0, &mut nodes);
        let size = dot(sub(nodes[0].hi, nodes[0].lo), sub(nodes[0].hi, nodes[0].lo)).sqrt();
        let albedo = order.iter().map(|&i| albedo[i as usize]).collect();
        let tris = order.iter().map(|&i| tris[i as usize]).collect();
        let smooth = if smooth.is_empty() {
            smooth
        } else {
            order.iter().map(|&i| smooth[i as usize]).collect()
        };
        BakeScene {
            tris,
            albedo,
            smooth,
            nodes,
            size,
        }
    }

    /// Its triangles.
    pub fn triangles(&self) -> usize {
        self.tris.len()
    }

    /// The distance along unit `dir` from `from` to the nearest triangle
    /// within `far`, either side of it.
    pub fn hit(&self, from: [f32; 3], dir: [f32; 3], far: f32) -> Option<f32> {
        let t = self.cast(from, dir, 0.0, far, false);
        (t < far).then_some(t)
    }

    /// Whether a ray from `from` along unit `dir` meets a triangle within
    /// `far`.
    pub fn blocked(&self, from: [f32; 3], dir: [f32; 3], far: f32) -> bool {
        self.cast(from, dir, 0.0, far, true) < far
    }

    /// The nearest hit in `near..far`, or `far`; the first found where
    /// `any`.
    pub(crate) fn cast(&self, from: V3, dir: V3, near: f32, far: f32, any: bool) -> f32 {
        let mut tri = 0;
        self.walk(from, dir, near, far, any, &mut tri)
    }

    /// The nearest hit in `near..far` and the triangle it is on.
    pub(crate) fn nearest(&self, from: V3, dir: V3, near: f32, far: f32) -> Option<(f32, usize)> {
        let mut tri = usize::MAX;
        let t = self.walk(from, dir, near, far, false, &mut tri);
        (t < far).then_some((t, tri))
    }

    /// Triangle `i`'s unit face normal (its winding's) and its color.
    pub(crate) fn face(&self, i: usize) -> (V3, [f32; 3]) {
        let t = &self.tris[i];
        (unit(cross(t.e1, t.e2)), self.albedo[i])
    }

    /// The normal to shade triangle `i` by where a ray from `from` along
    /// `dir` meets it: its vertices' normals blended there where the world
    /// keeps them, else its face's; unit, on the face's side.
    pub(crate) fn shading(&self, i: usize, from: V3, dir: V3) -> V3 {
        let t = &self.tris[i];
        let face = unit(cross(t.e1, t.e2));
        let Some(n) = self.smooth.get(i) else {
            return face;
        };
        // The hit's barycentric coordinates, as the ray test finds them.
        let p = cross(dir, t.e2);
        let det = dot(t.e1, p);
        if det.abs() < 1e-12 {
            return face;
        }
        let s = sub(from, t.a);
        let u = (dot(s, p) / det).clamp(0.0, 1.0);
        let v = (dot(dir, cross(s, t.e1)) / det).clamp(0.0, 1.0 - u);
        let w = 1.0 - u - v;
        let m = add(add(scale(n[0], w), scale(n[1], u)), scale(n[2], v));
        let l = dot(m, m);
        // Normals that cancel, or are not numbers: the face's.
        if l.is_nan() || l <= 1e-12 {
            return face;
        }
        let m = scale(m, 1.0 / l.sqrt());
        if dot(m, face) < 0.0 {
            scale(m, -1.0)
        } else {
            m
        }
    }

    /// The world as a traced view reads it: its hierarchy's nodes, each
    /// linked to the one past it and all under it, then its triangles, in
    /// texels of a texture [`TRACE_WIDTH`] wide; with the first
    /// triangle's texel and the texture's rows. `None` for an empty world
    /// or one of more than [`TRACE_MAX_TRIANGLES`].
    pub(crate) fn trace_texels(&self) -> Option<(Vec<[f32; 4]>, u32, u32)> {
        if self.tris.is_empty() || self.tris.len() > TRACE_MAX_TRIANGLES {
            return None;
        }
        let first = self.nodes.len() as u32 * TRACE_NODE_TEXELS;
        let texels = first as usize + self.tris.len() * TRACE_TRIANGLE_TEXELS as usize;
        let width = TRACE_WIDTH as usize;
        let rows = texels.div_ceil(width);
        let mut out = vec![[0.0f32; 4]; rows * width];
        // Each node's link past it: its second child's for a first child,
        // its parent's for a second, none for the root.
        let mut past = vec![-1.0f32; self.nodes.len()];
        for (i, n) in self.nodes.iter().enumerate() {
            if n.count == 0 {
                let second = n.start as usize;
                past[i + 1] = second as f32;
                past[second] = past[i];
            }
        }
        for (i, n) in self.nodes.iter().enumerate() {
            let leaf = if n.count == 0 {
                -1.0
            } else {
                (n.start * 32 + n.count) as f32
            };
            out[i * 2] = [n.lo[0], n.lo[1], n.lo[2], past[i]];
            out[i * 2 + 1] = [n.hi[0], n.hi[1], n.hi[2], leaf];
        }
        for (i, t) in self.tris.iter().enumerate() {
            let at = first as usize + i * TRACE_TRIANGLE_TEXELS as usize;
            let c = self.albedo[i];
            out[at] = [t.a[0], t.a[1], t.a[2], c[0]];
            out[at + 1] = [t.e1[0], t.e1[1], t.e1[2], c[1]];
            out[at + 2] = [t.e2[0], t.e2[1], t.e2[2], c[2]];
            let n = self.smooth.get(i).copied().unwrap_or([[0.0; 3]; 3]);
            for k in 0..3 {
                out[at + 3 + k] = [n[k][0], n[k][1], n[k][2], 0.0];
            }
        }
        Some((out, first, rows as u32))
    }

    /// [`cast`](Self::cast), setting `tri` to the triangle hit.
    fn walk(&self, from: V3, dir: V3, near: f32, far: f32, any: bool, tri: &mut usize) -> f32 {
        if self.nodes.is_empty() {
            return far;
        }
        let inv = dir.map(|d| 1.0 / d);
        let mut best = far;
        let mut stack = [0u32; 64];
        let mut top = 1;
        while top > 0 {
            top -= 1;
            let node = self.nodes[stack[top] as usize];
            if node.count > 0 {
                let start = node.start as usize;
                for (k, t) in self.tris[start..start + node.count as usize]
                    .iter()
                    .enumerate()
                {
                    if let Some(d) = meet(t, from, dir, near, best) {
                        *tri = start + k;
                        if any {
                            return d;
                        }
                        best = d;
                    }
                }
                continue;
            }
            let (a, b) = (stack[top] + 1, node.start);
            let ta = enter(&self.nodes[a as usize], from, inv, best);
            let tb = enter(&self.nodes[b as usize], from, inv, best);
            // The nearer is taken first, so the farther is pushed first.
            let (near, far_child, tn, tf) = if ta <= tb {
                (a, b, ta, tb)
            } else {
                (b, a, tb, ta)
            };
            if tf < best && top < stack.len() {
                stack[top] = far_child;
                top += 1;
            }
            if tn < best && top < stack.len() {
                stack[top] = near;
                top += 1;
            }
        }
        best
    }
}

/// Builds the node over `order` (indices into `boxes` from `offset`) into
/// `nodes`, its children after it; reorders `order` to its leaves.
fn build(
    boxes: &[(V3, V3)],
    centres: &[V3],
    order: &mut [u32],
    offset: u32,
    depth: u32,
    nodes: &mut Vec<Node>,
) {
    let (mut lo, mut hi) = ([f32::MAX; 3], [f32::MIN; 3]);
    let (mut clo, mut chi) = ([f32::MAX; 3], [f32::MIN; 3]);
    for &i in order.iter() {
        let (l, h) = boxes[i as usize];
        (lo, hi) = (lo3(lo, l), hi3(hi, h));
        let c = centres[i as usize];
        (clo, chi) = (lo3(clo, c), hi3(chi, c));
    }
    let at = nodes.len();
    nodes.push(Node {
        lo,
        hi,
        start: offset,
        count: order.len() as u32,
    });
    if order.len() <= LEAF {
        return;
    }
    let extent = sub(chi, clo);
    let axis = if extent[0] >= extent[1] && extent[0] >= extent[2] {
        0
    } else if extent[1] >= extent[2] {
        1
    } else {
        2
    };
    // Every centre on one point: no plane parts them, so a leaf, halved
    // past the most a leaf holds.
    if extent[axis] <= 0.0 {
        if order.len() <= LEAF * 4 {
            return;
        }
        let mid = order.len() / 2;
        nodes[at].count = 0;
        let (first, second) = order.split_at_mut(mid);
        build(boxes, centres, first, offset, depth + 1, nodes);
        nodes[at].start = nodes.len() as u32;
        build(
            boxes,
            centres,
            second,
            offset + mid as u32,
            depth + 1,
            nodes,
        );
        return;
    }
    let bin_of = |i: u32| {
        let c = centres[i as usize][axis];
        (((c - clo[axis]) / extent[axis] * BINS as f32) as usize).min(BINS - 1)
    };
    let mut bins = [([f32::MAX; 3], [f32::MIN; 3], 0usize); BINS];
    for &i in order.iter() {
        let b = &mut bins[bin_of(i)];
        let (l, h) = boxes[i as usize];
        (b.0, b.1, b.2) = (lo3(b.0, l), hi3(b.1, h), b.2 + 1);
    }
    // The cost of each split past bin `k`, swept from either side.
    let mut left = [0.0f32; BINS];
    let (mut l, mut h, mut n) = ([f32::MAX; 3], [f32::MIN; 3], 0);
    for k in 0..BINS - 1 {
        (l, h, n) = (lo3(l, bins[k].0), hi3(h, bins[k].1), n + bins[k].2);
        left[k] = half_area(l, h) * n as f32;
    }
    let (mut best, mut split) = (f32::MAX, 0);
    let (mut l, mut h, mut n) = ([f32::MAX; 3], [f32::MIN; 3], 0);
    for k in (1..BINS).rev() {
        (l, h, n) = (lo3(l, bins[k].0), hi3(h, bins[k].1), n + bins[k].2);
        let cost = left[k - 1] + half_area(l, h) * n as f32;
        if cost < best {
            (best, split) = (cost, k);
        }
    }
    // A leaf where splitting costs more than testing all of them, held to
    // a few times the leaf size.
    let whole = half_area(lo, hi) * order.len() as f32;
    if best >= whole && order.len() <= LEAF * 4 {
        return;
    }
    let mut mid = 0;
    for k in 0..order.len() {
        if bin_of(order[k]) < split {
            order.swap(k, mid);
            mid += 1;
        }
    }
    // Deep down, halves, so the tree stays shallower than a ray's stack.
    if mid == 0 || mid == order.len() || depth >= DEEP {
        if depth >= DEEP {
            order.sort_unstable_by(|&a, &b| {
                centres[a as usize][axis].total_cmp(&centres[b as usize][axis])
            });
        }
        mid = order.len() / 2;
    }
    nodes[at].count = 0;
    let (first, second) = order.split_at_mut(mid);
    build(boxes, centres, first, offset, depth + 1, nodes);
    nodes[at].start = nodes.len() as u32;
    build(
        boxes,
        centres,
        second,
        offset + mid as u32,
        depth + 1,
        nodes,
    );
}

/// Where a ray of reciprocal direction `inv` enters `node`'s box before
/// `far`, else infinity.
#[inline]
fn enter(node: &Node, from: V3, inv: V3, far: f32) -> f32 {
    let (mut t0, mut t1) = (0.0f32, far);
    for k in 0..3 {
        let a = (node.lo[k] - from[k]) * inv[k];
        let b = (node.hi[k] - from[k]) * inv[k];
        let (a, b) = if a <= b { (a, b) } else { (b, a) };
        // A NaN (a ray in a slab's plane) leaves the bound as it was.
        t0 = if a > t0 { a } else { t0 };
        t1 = if b < t1 { b } else { t1 };
    }
    if t0 <= t1 { t0 } else { f32::INFINITY }
}

/// The distance along a ray to `t` within `(near, far)`, either side of it.
#[inline]
fn meet(t: &Tri, from: V3, dir: V3, near: f32, far: f32) -> Option<f32> {
    let p = cross(dir, t.e2);
    let det = dot(t.e1, p);
    if det.abs() < 1e-12 {
        return None;
    }
    let inv = 1.0 / det;
    let s = sub(from, t.a);
    let u = dot(s, p) * inv;
    if !(0.0..=1.0).contains(&u) {
        return None;
    }
    let q = cross(s, t.e1);
    let v = dot(dir, q) * inv;
    if v < 0.0 || u + v > 1.0 {
        return None;
    }
    let d = dot(t.e2, q) * inv;
    (d > near && d < far).then_some(d)
}

/// How a bake takes the sky's occlusion: `rays` cosine-weighted over each
/// point's hemisphere, each looking `reach` world units for what stops it.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct OcclusionBake {
    pub rays: u32,
    pub reach: f32,
}

impl OcclusionBake {
    /// 64 rays a point, looking two units.
    pub const DEFAULT: OcclusionBake = OcclusionBake {
        rays: 64,
        reach: 2.0,
    };
}

impl Default for OcclusionBake {
    fn default() -> OcclusionBake {
        OcclusionBake::DEFAULT
    }
}

/// How a bake takes the sun: unit `toward` it, `rays` over its disc of
/// `spread` radians across (a wider one softens a shadow's edge with its
/// distance from what casts it); with `field`, its shadow as a distance
/// field too (`viso_gpu::scene::sun_from_field`), which keeps the
/// shadow's shape and sharpness however few texels span it, at a ray more
/// a sixteenth of a texel.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct SunBake {
    pub toward: [f32; 3],
    pub spread: f32,
    pub rays: u32,
    pub field: bool,
}

impl SunBake {
    /// The sun toward `toward` (made unit), a degree across, 16 rays a
    /// texel, its shadow as a distance field too.
    pub fn new(toward: [f32; 3]) -> SunBake {
        SunBake {
            toward: unit(toward),
            spread: 0.0175,
            rays: 16,
            field: true,
        }
    }
}

/// How a bake takes still lamps: `rays` a lamp a texel, aimed over a point
/// or spot lamp's disc of `radius` (a wider one softens its shadows) or
/// over a rectangle lamp's face.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct LampBake {
    pub rays: u32,
    pub radius: f32,
}

impl LampBake {
    /// 16 rays a lamp, over a lamp five centimetres across.
    pub const DEFAULT: LampBake = LampBake {
        rays: 16,
        radius: 0.025,
    };
}

impl Default for LampBake {
    fn default() -> LampBake {
        LampBake::DEFAULT
    }
}

/// Sample `k` of a point's sequence turned by `seed`: two numbers in `[0, 1)`.
#[inline]
pub(crate) fn sample(k: u32, seed: u32) -> (f32, f32) {
    // The R2 sequence, shifted per point by a hash.
    const A1: f32 = 0.754_877_7;
    const A2: f32 = 0.569_840_3;
    let h = seed.wrapping_mul(0x9E37_79B9) ^ seed >> 15;
    let h2 = h.wrapping_mul(0x85EB_CA6B) ^ h >> 13;
    let (r1, r2) = (
        (h >> 8) as f32 / (1u32 << 24) as f32,
        (h2 >> 8) as f32 / (1u32 << 24) as f32,
    );
    let k = k as f32;
    ((0.5 + A1 * k + r1).fract(), (0.5 + A2 * k + r2).fract())
}

/// Two unit vectors across unit `n`.
#[inline]
pub(crate) fn frame(n: V3) -> (V3, V3) {
    let s = 1.0f32.copysign(n[2]);
    let a = -1.0 / (s + n[2]);
    let b = n[0] * n[1] * a;
    (
        [1.0 + s * n[0] * n[0] * a, s * b, -s * n[0]],
        [b, s + n[1] * n[1] * a, -n[1]],
    )
}

impl BakeScene {
    /// How much of the sky a point at `p` facing unit `n` sees, `0` to `1`.
    fn sky(&self, p: V3, n: V3, bake: &OcclusionBake, seed: u32) -> f32 {
        let rays = bake.rays.max(1);
        let lift = self.offset();
        let from = add(p, scale(n, lift));
        let (t, b) = frame(n);
        let mut open = 0;
        for k in 0..rays {
            let (u, v) = sample(k, seed);
            let (r, phi) = (u.sqrt(), v * core::f32::consts::TAU);
            let (s, c) = phi.sin_cos();
            let up = (1.0 - u).max(0.0).sqrt();
            let dir = add(add(scale(t, r * c), scale(b, r * s)), scale(n, up));
            if self.cast(from, dir, -0.5 * lift, bake.reach, true) >= bake.reach {
                open += 1;
            }
        }
        open as f32 / rays as f32
    }

    /// How much of the sun a point at `p` facing unit `n` sees, `0` to `1`.
    fn sun(&self, p: V3, n: V3, sun: &SunBake, seed: u32) -> f32 {
        let rays = sun.rays.max(1);
        let lift = self.offset();
        let from = add(p, scale(n, lift));
        let (t, b) = frame(sun.toward);
        let cos_edge = (sun.spread * 0.5).cos();
        let mut open = 0;
        for k in 0..rays {
            let (u, v) = sample(k, seed);
            let z = 1.0 - u * (1.0 - cos_edge);
            let r = (1.0 - z * z).max(0.0).sqrt();
            let (s, c) = (v * core::f32::consts::TAU).sin_cos();
            let dir = add(add(scale(t, r * c), scale(b, r * s)), scale(sun.toward, z));
            if dot(dir, n) > 0.0 && self.cast(from, dir, -0.5 * lift, f32::MAX, true) == f32::MAX {
                open += 1;
            }
        }
        open as f32 / rays as f32
    }

    /// The light `lamp` leaves on a point at `p` facing unit `n`, as the
    /// frame lights it (its color times its intensity, falling off to
    /// nothing at its range, a spot within its cone), shadowed by the
    /// world.
    fn lamp(&self, p: V3, n: V3, lamp: &Light, bake: &LampBake, seed: u32) -> [f32; 3] {
        let range = lamp.range;
        let centre = lamp.position.to_array();
        let to = sub(centre, p);
        let d2 = dot(to, to).max(1e-4);
        if range.is_nan() || range <= 0.0 || d2 >= range * range {
            return [0.0; 3];
        }
        let q = d2 / (range * range);
        let window = (1.0 - q * q).clamp(0.0, 1.0);
        let window = window * window;
        let rays = bake.rays.max(1);
        let lift = self.offset();
        let from = add(p, scale(n, lift));
        // How much of it reaches, by the rays to its points that reach.
        let open = |target: V3| {
            let t = sub(target, from);
            let d = dot(t, t).sqrt();
            d > 1e-6
                && self.cast(from, scale(t, 1.0 / d), -0.5 * lift, d * 0.999, true) >= d * 0.999
        };
        let lit = if let Some(area) = lamp.area {
            let (ea, eb) = (area.across.to_array(), area.up.to_array());
            let face = unit(cross(ea, eb));
            if dot(sub(p, centre), face) <= 0.0 {
                return [0.0; 3];
            }
            // The rectangle's light at its points, each a share of its
            // area: the cosines at both ends over the squared distance,
            // eased near it as the frame's is.
            let spread = 4.0 * dot(ea, ea).sqrt() * dot(eb, eb).sqrt() / core::f32::consts::PI;
            let mut sum = 0.0;
            for k in 0..rays {
                let (u, v) = sample(k, seed);
                let at = add(
                    centre,
                    add(scale(ea, 2.0 * u - 1.0), scale(eb, 2.0 * v - 1.0)),
                );
                let t = sub(at, p);
                let d2 = dot(t, t).max(1e-6);
                let l = scale(t, 1.0 / d2.sqrt());
                let (cs, cl) = (dot(n, l), -dot(l, face));
                if cs > 0.0 && cl > 0.0 && open(at) {
                    sum += cs * cl / (d2 + spread / rays as f32);
                }
            }
            sum / rays as f32 * window
        } else {
            let ll = scale(to, 1.0 / d2.sqrt());
            let nl = dot(n, ll);
            if nl <= 0.0 {
                return [0.0; 3];
            }
            let cone = match lamp.spot {
                Some(spot) => {
                    let dir = unit(spot.direction.to_array());
                    let (lo, hi) = (spot.outer.cos(), spot.inner.cos());
                    let t = ((-dot(ll, dir) - lo) / (hi - lo).max(1e-4)).clamp(0.0, 1.0);
                    t * t
                }
                None => 1.0,
            };
            if cone <= 0.0 {
                return [0.0; 3];
            }
            // Over a disc of the lamp's radius facing the point.
            let radius = bake.radius.max(0.0);
            let rays = if radius > 0.0 { rays } else { 1 };
            let (t, b) = frame(ll);
            let reached = (0..rays)
                .filter(|&k| {
                    let (u, v) = sample(k, seed);
                    let (s, c) = (v * core::f32::consts::TAU).sin_cos();
                    let r = radius * u.sqrt();
                    open(add(centre, add(scale(t, r * c), scale(b, r * s))))
                })
                .count();
            nl * window / d2.max(0.01) * cone * reached as f32 / rays as f32
        };
        let e = lamp.intensity.max(0.0) * lit;
        lamp.color.map(|c| c.max(0.0) * e)
    }

    /// The light the still `lamps` leave over `mesh`, placed by `at`, at
    /// `size` texels over its second texture coordinates, each texel as
    /// [`pack_lamp`](viso_gpu::scene::pack_lamp) stores it, for
    /// [`Lightmap::with_lamps`]: the lamps the frame then need not light.
    /// Texels no triangle covers take their covered neighbours'; `None` for
    /// a size of no texels.
    pub fn lamps(
        &self,
        mesh: &SceneMesh,
        at: Mat4,
        size: [u32; 2],
        lamps: &[Light],
        bake: LampBake,
    ) -> Option<Vec<[u8; 4]>> {
        let [w, h] = size;
        if w == 0 || h == 0 {
            return None;
        }
        let texels = texels(mesh, &at, size);
        let mut out = vec![[0u8; 4]; (w * h) as usize];
        parallel(&mut out, w as usize, |start, chunk| {
            for (k, out) in chunk.iter_mut().enumerate() {
                let Some(TexelPoint { p, n, .. }) = texels[start + k] else {
                    continue;
                };
                let seed = (start + k) as u32 ^ 0x2c1b_3c6d;
                let mut light = [0.0f32; 3];
                for (j, lamp) in lamps.iter().enumerate() {
                    let l = self.lamp(p, n, lamp, &bake, seed.wrapping_add(j as u32 * 0x9e37));
                    light = add(light, l);
                }
                *out = viso_gpu::scene::pack_lamp(light);
            }
        });
        let covered: Vec<bool> = texels.iter().map(Option::is_some).collect();
        dilate(&mut out, covered, size);
        Some(out)
    }

    /// How far off its surface a ray starts. A ray takes what it meets
    /// from half that behind its start, so a surface the point lies on (a
    /// wall's foot on the ground) stops it, its own surface (farther behind)
    /// never.
    pub(crate) fn offset(&self) -> f32 {
        (self.size * 2e-5).max(1e-4)
    }

    /// Each vertex of `mesh`, placed by `at`, its sky's occlusion by the
    /// world: `1` for open sky, `0` for none.
    pub fn vertex_occlusion(&self, mesh: &SceneMesh, at: Mat4, bake: OcclusionBake) -> Vec<f32> {
        let normals = at.invert().transpose();
        let mut out = vec![0.0f32; mesh.vertices.len()];
        parallel(&mut out, 64, |start, chunk| {
            for (k, o) in chunk.iter_mut().enumerate() {
                let v = &mesh.vertices[start + k];
                let (p, n) = (point(&at, v.position), normal(&normals, v.normal));
                // Seeded as the device seeds its texel of the vertex.
                *o = self.sky(p, n, &bake, (start + k) as u32 ^ 0x5bd1_e995);
            }
        });
        out
    }

    /// The lightmap of `mesh`, placed by `at`, `size` texels over its
    /// second texture coordinates: the sun's visibility where `sun`, else
    /// all lit, and the sky's occlusion where `sky`. Texels no triangle
    /// covers take their covered neighbours', so a bilinear read along a
    /// chart's edge does not bleed; `None` for a size of no texels.
    pub fn lightmap(
        &self,
        mesh: &SceneMesh,
        at: Mat4,
        size: [u32; 2],
        sun: Option<SunBake>,
        sky: Option<OcclusionBake>,
    ) -> Option<Lightmap> {
        let [w, h] = size;
        if w == 0 || h == 0 {
            return None;
        }
        let texels = texels(mesh, &at, size);
        let mut lit = vec![[255u8; 2]; (w * h) as usize];
        parallel(&mut lit, w as usize, |start, chunk| {
            for (k, out) in chunk.iter_mut().enumerate() {
                let Some(TexelPoint { p, n, .. }) = texels[start + k] else {
                    continue;
                };
                let seed = (start + k) as u32;
                let to_byte = |v: f32| (v * 255.0 + 0.5) as u8;
                if let Some(sun) = &sun {
                    out[0] = to_byte(self.sun(p, n, sun, seed));
                }
                if let Some(sky) = &sky {
                    out[1] = to_byte(self.sky(p, n, sky, seed ^ 0x5bd1_e995));
                }
            }
        });
        let covered: Vec<bool> = texels.iter().map(Option::is_some).collect();
        dilate(&mut lit, covered, size);
        let mut map = Lightmap::new(w, h, lit.iter().map(|l| l[0]).collect())?;
        if sky.is_some() {
            map.sky = Some(lit.iter().map(|l| l[1]).collect());
        }
        if let Some(sun) = sun.filter(|s| s.field) {
            map.field = Some(self.sun_field(&texels, &map.sun, size, &sun));
        }
        Some(map)
    }

    /// The sun field of a lightmap of `texels`, its sun's visibility
    /// `soft`, as the device's `LightmapMask` and `LightmapField` passes
    /// make it: each texel's hard shadow at its points, then its distance
    /// to the edge and the penumbra there.
    fn sun_field(
        &self,
        texels: &[Option<TexelPoint>],
        soft: &[u8],
        [w, h]: [u32; 2],
        sun: &SunBake,
    ) -> Vec<[u8; 2]> {
        use viso_gpu::scene::{
            FieldTexel, SUN_FIELD_REACH, SUN_FIELD_SPLIT, SUN_FIELD_WIDEST, pack_sun_field,
            sun_field_edge, sun_field_offset, sun_field_width,
        };
        let lift = self.offset();
        let toward = sun.toward;
        let place = |t: &TexelPoint| FieldTexel {
            p: t.p,
            n: t.n,
            across: t.across,
            down: t.down,
        };
        let mut masks = vec![0u32; texels.len()];
        parallel(&mut masks, w as usize, |start, chunk| {
            for (k, mask) in chunk.iter_mut().enumerate() {
                let Some(t) = &texels[start + k] else {
                    continue;
                };
                if dot(toward, t.n) <= 0.0 {
                    continue;
                }
                let c = place(t);
                for j in 0..SUN_FIELD_SPLIT * SUN_FIELD_SPLIT {
                    let from = add(c.at(sun_field_offset(j)), scale(t.n, lift));
                    if self.cast(from, toward, -0.5 * lift, f32::MAX, true) == f32::MAX {
                        *mask |= 1 << j;
                    }
                }
            }
        });
        let cos_edge = (sun.spread * 0.5).cos();
        let to_byte = |v: f32| (v * 255.0 + 0.5) as u8;
        let mut out = vec![[0u8; 2]; texels.len()];
        parallel(&mut out, w as usize, |start, chunk| {
            for (k, out) in chunk.iter_mut().enumerate() {
                let i = start + k;
                let (x, y) = ((i % w as usize) as i32, (i / w as usize) as i32);
                let texel = |dx: i32, dy: i32| {
                    let (qx, qy) = (x + dx, y + dy);
                    if qx < 0 || qy < 0 || qx >= w as i32 || qy >= h as i32 {
                        return None;
                    }
                    let j = (qy * w as i32 + qx) as usize;
                    texels[j].as_ref().map(|t| (place(t), masks[j]))
                };
                let g = f32::from(soft[i]) / 255.0;
                let [f, a] = match sun_field_edge(texel) {
                    None => pack_sun_field(
                        if g >= 0.5 {
                            SUN_FIELD_REACH
                        } else {
                            -SUN_FIELD_REACH
                        },
                        0.0,
                    ),
                    Some(edge) => {
                        let width = match edge.shadowed {
                            Some((p, n)) => {
                                let from = add(p, scale(n, lift));
                                let d = self.cast(from, toward, -0.5 * lift, f32::MAX, false);
                                if d < f32::MAX {
                                    sun_field_width(d, edge.size, cos_edge)
                                } else {
                                    0.0
                                }
                            }
                            None if g > 0.02 && g < 0.98 => SUN_FIELD_WIDEST,
                            None => 0.0,
                        };
                        pack_sun_field(edge.distance, width)
                    }
                };
                *out = [to_byte(f), to_byte(a)];
            }
        });
        out
    }
}

/// A lightmap texel's place in the world: its point and unit normal, and
/// how far the world moves a texel right and a texel down the map there.
#[derive(Debug, Clone, Copy)]
pub(super) struct TexelPoint {
    pub(super) p: V3,
    pub(super) n: V3,
    pub(super) across: V3,
    pub(super) down: V3,
}

/// Each texel centre of `size` a triangle of `mesh` covers at its second
/// texture coordinates, placed in the world.
pub(super) fn texels(mesh: &SceneMesh, at: &Mat4, size: [u32; 2]) -> Vec<Option<TexelPoint>> {
    let [w, h] = size;
    let normals = at.invert().transpose();
    let mut out = vec![None; (w * h) as usize];
    let p: Vec<V3> = mesh
        .vertices
        .iter()
        .map(|v| point(at, v.position))
        .collect();
    let n: Vec<V3> = mesh
        .vertices
        .iter()
        .map(|v| normal(&normals, v.normal))
        .collect();
    let uv: Vec<[f32; 2]> = mesh
        .extras
        .iter()
        .map(|e| [e.uv1[0] * w as f32, e.uv1[1] * h as f32])
        .collect();
    for t in mesh.indices.as_chunks::<3>().0 {
        let [a, b, c] = t.map(|i| i as usize);
        let (ua, ub, uc) = (uv[a], uv[b], uv[c]);
        let area = (ub[0] - ua[0]) * (uc[1] - ua[1]) - (ub[1] - ua[1]) * (uc[0] - ua[0]);
        if area.abs() < 1e-12 {
            continue;
        }
        // The world's steps along the map: the edges' world over their
        // texels, solved.
        let (e1, e2) = (sub(p[b], p[a]), sub(p[c], p[a]));
        let (m00, m01, m10, m11) = (ub[0] - ua[0], uc[0] - ua[0], ub[1] - ua[1], uc[1] - ua[1]);
        let across = scale(sub(scale(e1, m11), scale(e2, m10)), 1.0 / area);
        let down = scale(sub(scale(e2, m00), scale(e1, m01)), 1.0 / area);
        let x0 = ua[0].min(ub[0]).min(uc[0]).floor().max(0.0) as u32;
        let y0 = ua[1].min(ub[1]).min(uc[1]).floor().max(0.0) as u32;
        let x1 = (ua[0].max(ub[0]).max(uc[0]).ceil() as u32).min(w);
        let y1 = (ua[1].max(ub[1]).max(uc[1]).ceil() as u32).min(h);
        // Centres on an edge count, a hair either side of it.
        let eps = -1e-4;
        for y in y0..y1 {
            for x in x0..x1 {
                let q = [x as f32 + 0.5, y as f32 + 0.5];
                let edge = |p0: [f32; 2], p1: [f32; 2]| {
                    ((p1[0] - p0[0]) * (q[1] - p0[1]) - (p1[1] - p0[1]) * (q[0] - p0[0])) / area
                };
                let (wa, wb, wc) = (edge(ub, uc), edge(uc, ua), edge(ua, ub));
                if wa < eps || wb < eps || wc < eps {
                    continue;
                }
                let slot = &mut out[(y * w + x) as usize];
                if slot.is_none() {
                    let pos = add(add(scale(p[a], wa), scale(p[b], wb)), scale(p[c], wc));
                    let nor = unit(add(add(scale(n[a], wa), scale(n[b], wb)), scale(n[c], wc)));
                    *slot = Some(TexelPoint {
                        p: pos,
                        n: nor,
                        across,
                        down,
                    });
                }
            }
        }
    }
    out
}

/// Fills the texels of `values` not `covered` from their covered
/// neighbours, a ring at a time, a few rings out.
fn dilate<const N: usize>(values: &mut [[u8; N]], mut covered: Vec<bool>, [w, h]: [u32; 2]) {
    let (w, h) = (w as i64, h as i64);
    for _ in 0..4 {
        let mut next = covered.clone();
        for y in 0..h {
            for x in 0..w {
                let i = (y * w + x) as usize;
                if covered[i] {
                    continue;
                }
                let (mut sum, mut n) = ([0u32; N], 0);
                for (dx, dy) in [
                    (-1, 0),
                    (1, 0),
                    (0, -1),
                    (0, 1),
                    (-1, -1),
                    (1, -1),
                    (-1, 1),
                    (1, 1),
                ] {
                    let (nx, ny) = (x + dx, y + dy);
                    if nx < 0 || ny < 0 || nx >= w || ny >= h {
                        continue;
                    }
                    let j = (ny * w + nx) as usize;
                    if covered[j] {
                        for (s, &v) in sum.iter_mut().zip(&values[j]) {
                            *s += u32::from(v);
                        }
                        n += 1;
                    }
                }
                if n > 0 {
                    values[i] = sum.map(|s| (s / n) as u8);
                    next[i] = true;
                }
            }
        }
        covered = next;
    }
}

/// Runs `f` over `out` in chunks of whole multiples of `grain`, on every
/// core where the target has threads; `f` takes a chunk's first index.
pub(crate) fn parallel<T: Send>(out: &mut [T], grain: usize, f: impl Fn(usize, &mut [T]) + Sync) {
    let threads = std::thread::available_parallelism().map_or(1, |n| n.get());
    let grain = grain.max(1);
    // Chunks a few to a thread, so an uneven one does not hold the rest.
    let chunk = out.len().div_ceil(threads * 4).div_ceil(grain).max(1) * grain;
    if threads <= 1 || out.len() <= chunk {
        f(0, out);
        return;
    }
    // Each thread takes every `threads`th chunk.
    let mut parts: Vec<Vec<(usize, &mut [T])>> = (0..threads).map(|_| Vec::new()).collect();
    for (i, c) in out.chunks_mut(chunk).enumerate() {
        parts[i % threads].push((i * chunk, c));
    }
    let f = &f;
    std::thread::scope(|s| {
        for part in parts {
            s.spawn(move || {
                for (start, c) in part {
                    f(start, c);
                }
            });
        }
    });
}

impl SceneMesh {
    /// The mesh, its vertex colors' alpha each vertex's `occlusion` (as
    /// [`BakeScene::vertex_occlusion`] bakes it), which
    /// [`MaterialId::BAKED`](super::MaterialId::BAKED) takes as its ambient
    /// light's; vertices past `occlusion` keep theirs.
    pub fn occluded(mut self, occlusion: &[f32]) -> SceneMesh {
        for (extra, &o) in self.extras.iter_mut().zip(occlusion) {
            let a = (o.clamp(0.0, 1.0) * 65535.0 + 0.5) as u32;
            extra.color[1] = (extra.color[1] & 0xffff) | a << 16;
        }
        self
    }

    /// The mesh lit by `lightmap` at the second texture coordinates it
    /// has (an [`Unwrapped`](super::Unwrapped) mesh's).
    pub fn with_lightmap(mut self, lightmap: Lightmap) -> SceneMesh {
        self.lightmap = Some(lightmap);
        self
    }
}

#[cfg(test)]
mod tests {
    use viso_gpu::scene::SceneVertex;

    use super::super::unwrap::GUTTER;
    use super::*;

    /// A quad `half` across at height `y`, facing up.
    fn ground(half: f32, y: f32) -> SceneMesh {
        let v = |x: f32, z: f32| SceneVertex {
            position: [x, y, z],
            normal: [0.0, 1.0, 0.0],
            uv: [0.0; 2],
            tangent: [1.0, 0.0, 0.0, 1.0],
        };
        SceneMesh::new(
            vec![
                v(-half, -half),
                v(half, -half),
                v(-half, half),
                v(half, half),
            ],
            &[],
            &[0, 2, 1, 1, 2, 3],
        )
    }

    fn cube() -> SceneMesh {
        let (vertices, indices) = super::super::Shape::Cube.geometry();
        let indices: Vec<u32> = indices.into_iter().map(u32::from).collect();
        SceneMesh::new(vertices, &[], &indices)
    }

    fn placed(at: [f32; 3], half: [f32; 3]) -> Mat4 {
        Mat4::from_translation(viso_math::Vec3::new(at[0], at[1], at[2])).mul(&Mat4::from_scale(
            viso_math::Vec3::new(half[0], half[1], half[2]),
        ))
    }

    #[test]
    fn the_hierarchy_meets_rays_as_every_triangle_tested_does() {
        // A few hundred scattered triangles.
        let mut tris = Vec::new();
        let mut s = 1u32;
        let mut r = || {
            s ^= s << 13;
            s ^= s >> 17;
            s ^= s << 5;
            s as f32 / u32::MAX as f32
        };
        for _ in 0..400 {
            let a = [r() * 10.0 - 5.0, r() * 10.0 - 5.0, r() * 10.0 - 5.0];
            let e1 = [r() - 0.5, r() - 0.5, r() - 0.5];
            let e2 = [r() - 0.5, r() - 0.5, r() - 0.5];
            tris.push(Tri { a, e1, e2 });
        }
        let scene = BakeScene::of(tris.clone(), vec![[1.0; 3]; 400], Vec::new());
        let mut hits = 0;
        for _ in 0..2000 {
            let from = [r() * 12.0 - 6.0, r() * 12.0 - 6.0, r() * 12.0 - 6.0];
            let dir = unit([r() - 0.5, r() - 0.5, r() - 0.5]);
            let brute = tris
                .iter()
                .filter_map(|t| meet(t, from, dir, 0.0, 20.0))
                .fold(f32::MAX, f32::min);
            let got = scene.hit(from, dir, 20.0);
            match got {
                Some(t) => {
                    hits += 1;
                    assert!((t - brute).abs() < 1e-4, "{t} against {brute}");
                }
                None => assert_eq!(brute, f32::MAX),
            }
            assert_eq!(scene.blocked(from, dir, 20.0), got.is_some());
        }
        assert!(hits > 50, "{hits} rays met something");
    }

    #[test]
    fn open_ground_sees_all_the_sky_and_ground_at_a_wall_half() {
        let floor = ground(50.0, 0.0);
        let open = BakeScene::new([(&floor, Mat4::IDENTITY)]);
        let far = OcclusionBake {
            rays: 256,
            reach: 1e4,
        };
        let sky = open.vertex_occlusion(&floor, Mat4::IDENTITY, far);
        assert!(sky.iter().all(|&s| s == 1.0), "{sky:?}");
        // A wall standing on the ground through its centre, very long and
        // very tall: a point at its foot sees half its cosine-weighted sky.
        let wall = cube();
        let scene = BakeScene::new([
            (&floor, Mat4::IDENTITY),
            (&wall, placed([0.0, 50.0, 0.01], [50.0, 50.0, 0.01])),
        ]);
        let foot = ground(0.001, 0.0);
        let at_foot = Mat4::from_translation(viso_math::Vec3::new(0.0, 0.0, 0.03));
        let sky = scene.vertex_occlusion(&foot, at_foot, far);
        for s in sky {
            assert!((s - 0.5).abs() < 0.03, "{s}");
        }
    }

    #[test]
    fn a_cube_unwraps_to_six_charts_that_do_not_overlap() {
        let mesh = cube();
        let u = mesh.unwrap(0.1, 1024);
        assert_eq!(u.charts, 6);
        assert_eq!(u.mesh.indices().len(), mesh.indices().len());
        // Each face 2 units a side: 20 texels and the gutter.
        let mut boxes = Vec::new();
        for t in u.mesh.indices().as_chunks::<3>().0 {
            let uv = t.map(|i| {
                let e = u.mesh.extras[i as usize].uv1;
                [e[0] * u.size[0] as f32, e[1] * u.size[1] as f32]
            });
            for c in uv {
                assert!(c[0] >= GUTTER && c[1] >= GUTTER, "{c:?}");
                assert!(c[0] <= u.size[0] as f32 - GUTTER && c[1] <= u.size[1] as f32 - GUTTER);
            }
            let area = ((uv[1][0] - uv[0][0]) * (uv[2][1] - uv[0][1])
                - (uv[1][1] - uv[0][1]) * (uv[2][0] - uv[0][0]))
                .abs()
                * 0.5;
            assert!((area - 200.0).abs() < 1.0, "half a face of 20 × 20: {area}");
            boxes.push(uv);
        }
        // The two triangles of a face share a box; faces' boxes part.
        let rect = |uv: &[[f32; 2]; 3]| {
            let lo = [
                uv.iter().map(|c| c[0]).fold(f32::MAX, f32::min),
                uv.iter().map(|c| c[1]).fold(f32::MAX, f32::min),
            ];
            let hi = [
                uv.iter().map(|c| c[0]).fold(f32::MIN, f32::max),
                uv.iter().map(|c| c[1]).fold(f32::MIN, f32::max),
            ];
            (lo, hi)
        };
        let mut faces: Vec<([f32; 2], [f32; 2])> = Vec::new();
        for uv in &boxes {
            let (lo, hi) = rect(uv);
            if let Some(f) = faces
                .iter_mut()
                .find(|(a, b)| lo[0] < b[0] && hi[0] > a[0] && lo[1] < b[1] && hi[1] > a[1])
            {
                *f = (lo3_2(f.0, lo), hi3_2(f.1, hi));
            } else {
                faces.push((lo, hi));
            }
        }
        assert_eq!(faces.len(), 6, "{faces:?}");
        // Too fine for the most texels: coarser, still six.
        let coarse = mesh.unwrap(0.0001, 64);
        assert!(
            coarse.size[0] <= 64 && coarse.size[1] <= 64,
            "{:?}",
            coarse.size
        );
        assert_eq!(coarse.charts, 6);
    }

    fn lo3_2(a: [f32; 2], b: [f32; 2]) -> [f32; 2] {
        [a[0].min(b[0]), a[1].min(b[1])]
    }

    fn hi3_2(a: [f32; 2], b: [f32; 2]) -> [f32; 2] {
        [a[0].max(b[0]), a[1].max(b[1])]
    }

    #[test]
    fn a_box_casts_the_sun_off_the_ground_its_height_along() {
        let floor = ground(4.0, 0.0);
        let block = cube();
        // A box a unit a side standing at the centre, the sun 45° off
        // straight up toward +x: its shadow runs a unit past it toward -x.
        let at = placed([0.0, 0.5, 0.0], [0.5, 0.5, 0.5]);
        let scene = BakeScene::new([(&floor, Mat4::IDENTITY), (&block, at)]);
        let u = floor.unwrap(0.1, 512);
        let mut sun = SunBake::new([1.0, 1.0, 0.0]);
        sun.spread = 0.0;
        sun.rays = 1;
        let map = scene
            .lightmap(
                &u.mesh,
                Mat4::IDENTITY,
                u.size,
                Some(sun),
                Some(OcclusionBake::DEFAULT),
            )
            .expect("a map");
        assert_eq!(map.size(), u.size);
        // The texel under world (x, z), through the chart's own layout.
        let extras = &u.mesh.extras;
        let corner = |i: usize| (u.mesh.vertices[i].position, extras[i].uv1);
        let (p0, t0) = corner(0);
        let (p3, t3) = corner(3);
        let texel = |x: f32, z: f32| {
            let fx = (x - p0[0]) / (p3[0] - p0[0]);
            let fz = (z - p0[2]) / (p3[2] - p0[2]);
            let u_ = (t0[0] + (t3[0] - t0[0]) * fx) * u.size[0] as f32;
            let v_ = (t0[1] + (t3[1] - t0[1]) * fz) * u.size[1] as f32;
            (v_ as u32 * u.size[0] + u_ as u32) as usize
        };
        let sun = map.sun();
        assert_eq!(sun[texel(3.0, 0.0)], 255, "lit past the box toward the sun");
        assert_eq!(sun[texel(-0.8, 0.0)], 0, "shadowed behind it");
        assert_eq!(sun[texel(-1.8, 0.0)], 255, "past the shadow's end");
        assert_eq!(sun[texel(-0.8, 2.0)], 255, "beside it");
        let sky = map.sky().expect("baked sky");
        assert!(
            sky[texel(-0.55, 0.0)] < sky[texel(-2.5, 2.5)],
            "darker by the box"
        );
        assert_eq!(sky[texel(-3.5, 3.5)], 255);
    }

    /// The texel of `u`, a ground mesh's unwrapping, under world `(x, z)`.
    fn floor_texel(u: &super::super::unwrap::Unwrapped, x: f32, z: f32) -> usize {
        let extras = &u.mesh.extras;
        let corner = |i: usize| (u.mesh.vertices[i].position, extras[i].uv1);
        let (p0, t0) = corner(0);
        let (p3, t3) = corner(3);
        let fx = (x - p0[0]) / (p3[0] - p0[0]);
        let fz = (z - p0[2]) / (p3[2] - p0[2]);
        let u_ = (t0[0] + (t3[0] - t0[0]) * fx) * u.size[0] as f32;
        let v_ = (t0[1] + (t3[1] - t0[1]) * fz) * u.size[1] as f32;
        (v_ as u32 * u.size[0] + u_ as u32) as usize
    }

    #[test]
    fn the_suns_field_keeps_a_coarse_maps_shadow_sharp_and_true() {
        let floor = ground(4.0, 0.0);
        let block = cube();
        // A box turned a third of a right angle, so its shadow's edges run
        // across the texels, under the sun 45° up toward +x.
        let turn =
            viso_math::Quat::from_axis_angle(viso_math::Vec3::new(0.0, 1.0, 0.0), 0.5).to_mat4();
        let at = Mat4::from_translation(viso_math::Vec3::new(0.0, 0.5, 0.0))
            .mul(&turn)
            .mul(&Mat4::from_scale(viso_math::Vec3::splat(0.5)));
        let scene = BakeScene::new([(&floor, Mat4::IDENTITY), (&block, at)]);
        // Four texels a unit.
        let u = floor.unwrap(0.25, 512);
        let sun = SunBake::new([1.0, 1.0, 0.0]);
        let bake = |field: bool| {
            scene
                .lightmap(
                    &u.mesh,
                    Mat4::IDENTITY,
                    u.size,
                    Some(SunBake { field, ..sun }),
                    None,
                )
                .expect("a map")
        };
        let (sharp, soft) = (bake(true), bake(false));
        assert!(soft.field.is_none());
        let field = sharp.field.as_ref().expect("a field");
        // A map's channel at world (x, z), bilinear as the device reads it.
        let extras = &u.mesh.extras;
        let corner = |i: usize| (u.mesh.vertices[i].position, extras[i].uv1);
        let ((p0, t0), (p3, t3)) = (corner(0), corner(3));
        let [w, h] = u.size;
        let read = |x: f32, z: f32, channel: &dyn Fn(usize) -> f32| {
            let fx = (x - p0[0]) / (p3[0] - p0[0]);
            let fz = (z - p0[2]) / (p3[2] - p0[2]);
            let tx = (t0[0] + (t3[0] - t0[0]) * fx) * w as f32 - 0.5;
            let ty = (t0[1] + (t3[1] - t0[1]) * fz) * h as f32 - 0.5;
            let (ix, iy) = (tx.floor(), ty.floor());
            let (ax, ay) = (tx - ix, ty - iy);
            let at = |dx: f32, dy: f32| {
                let qx = (ix + dx).clamp(0.0, w as f32 - 1.0) as u32;
                let qy = (iy + dy).clamp(0.0, h as f32 - 1.0) as u32;
                channel((qy * w + qx) as usize)
            };
            let top = at(0.0, 0.0) + (at(1.0, 0.0) - at(0.0, 0.0)) * ax;
            let bottom = at(0.0, 1.0) + (at(1.0, 1.0) - at(0.0, 1.0)) * ax;
            top + (bottom - top) * ay
        };
        let byte = |v: u8| f32::from(v) / 255.0;
        let lift = scene.offset();
        let toward = sun.toward;
        let (mut off_sharp, mut off_soft, mut n) = (0.0f32, 0.0f32, 0);
        for i in 0..120 {
            for j in 0..120 {
                let (x, z) = (-2.5 + i as f32 * 0.025, -1.5 + j as f32 * 0.025);
                // Inside the box's foot nothing shows.
                let local = turn
                    .invert()
                    .transform_point(viso_math::Vec3::new(x, 0.0, z));
                if local.x.abs() < 0.55 && local.z.abs() < 0.55 {
                    continue;
                }
                let blocked = scene.cast([x, lift, z], toward, -0.5 * lift, f32::MAX, true);
                let truth = if blocked == f32::MAX { 1.0 } else { 0.0 };
                let g = read(x, z, &|k| byte(sharp.sun[k]));
                let f = read(x, z, &|k| byte(field[k][0]));
                let a = read(x, z, &|k| byte(field[k][1]));
                // Magnified ten times: a pixel a tenth of a texel.
                let got = viso_gpu::scene::sun_from_field(g, f, a, 0.1);
                off_sharp += (got - truth).abs();
                off_soft += (read(x, z, &|k| byte(soft.sun[k])) - truth).abs();
                n += 1;
            }
        }
        let (off_sharp, off_soft) = (off_sharp / n as f32, off_soft / n as f32);
        eprintln!("mean off the true shadow: field {off_sharp}, visibility {off_soft}");
        assert!(off_sharp * 3.0 < off_soft, "{off_sharp} against {off_soft}");
        assert!(off_sharp < 0.02, "{off_sharp}");
    }

    fn lamp_at(map: &[[u8; 4]], i: usize) -> [f32; 3] {
        viso_gpu::scene::unpack_lamp(map[i].map(|c| f32::from(c) / 255.0))
    }

    #[test]
    fn a_lamp_lights_the_ground_as_the_frame_does_and_a_box_shadows_it() {
        use super::super::Light;
        let floor = ground(4.0, 0.0);
        let block = cube();
        let at = placed([1.5, 0.25, 0.0], [0.25, 0.25, 0.25]);
        let scene = BakeScene::new([(&floor, Mat4::IDENTITY), (&block, at)]);
        let u = floor.unwrap(0.05, 512);
        let lamp = Light::point(
            viso_math::Vec3::new(0.0, 1.0, 0.0),
            [1.0, 0.5, 0.25],
            1.0,
            10.0,
        );
        let bake = LampBake {
            rays: 1,
            radius: 0.0,
        };
        let map = scene
            .lamps(&u.mesh, Mat4::IDENTITY, u.size, &[lamp], bake)
            .expect("a map");
        // Under it, its intensity; a unit off, the slant over the square of
        // the distance, `cos 45° / 2`.
        let under = lamp_at(&map, floor_texel(&u, 0.0, 0.0));
        let off = lamp_at(&map, floor_texel(&u, 0.0, 1.0));
        assert!((under[0] - 1.0).abs() < 0.04, "{under:?}");
        assert!(
            (under[1] / under[0] - 0.5).abs() < 0.02,
            "its color: {under:?}"
        );
        assert!((off[0] - 0.3536).abs() < 0.03, "{off:?}");
        // Behind the box from it, dark; beside the box, lit.
        assert_eq!(lamp_at(&map, floor_texel(&u, 2.5, 0.0)), [0.0; 3]);
        assert!(lamp_at(&map, floor_texel(&u, 2.5, 1.5))[0] > 0.02);
        // Past its range, nothing.
        let near = Light::point(viso_math::Vec3::new(0.0, 1.0, 0.0), [1.0; 3], 1.0, 2.0);
        let map = scene
            .lamps(&u.mesh, Mat4::IDENTITY, u.size, &[near], bake)
            .expect("a map");
        assert_eq!(lamp_at(&map, floor_texel(&u, 3.0, 3.0)), [0.0; 3]);
    }

    #[test]
    fn a_rectangle_lamp_casts_a_soft_shadow_where_a_point_casts_a_hard_one() {
        use super::super::Light;
        let floor = ground(4.0, 0.0);
        let block = cube();
        let at = placed([0.0, 1.0, 0.0], [0.25, 0.25, 0.25]);
        let bare = BakeScene::new([(&floor, Mat4::IDENTITY)]);
        let scene = BakeScene::new([(&floor, Mat4::IDENTITY), (&block, at)]);
        let u = floor.unwrap(0.05, 512);
        let above = viso_math::Vec3::new(0.0, 2.0, 0.0);
        let rect = Light::point(above, [1.0; 3], 4.0, 20.0).rect(
            viso_math::Vec3::new(1.0, 0.0, 0.0),
            viso_math::Vec3::new(0.0, 0.0, 1.0),
        );
        let bake = LampBake {
            rays: 128,
            radius: 0.0,
        };
        let open = bare
            .lamps(&u.mesh, Mat4::IDENTITY, u.size, &[rect], bake)
            .expect("a map");
        let map = scene
            .lamps(&u.mesh, Mat4::IDENTITY, u.size, &[rect], bake)
            .expect("a map");
        let lit = |m: &[[u8; 4]], x: f32| lamp_at(m, floor_texel(&u, x, 0.0))[0];
        // Under the box, some of the rectangle still shows past it.
        let (shade, full) = (lit(&map, 0.0), lit(&open, 0.0));
        assert!(
            shade > 0.1 * full && shade < 0.8 * full,
            "{shade} of {full}"
        );
        // Out of its shadow, as lit as with no box.
        assert!((lit(&map, 3.0) - lit(&open, 3.0)).abs() < 0.02 * lit(&open, 3.0));
        // From the shadow outward it brightens step by step.
        let steps: Vec<u8> = (0..8)
            .map(|k| map[floor_texel(&u, k as f32 * 0.2, 0.0)][0])
            .collect();
        let mut distinct = steps.clone();
        distinct.dedup();
        assert!(distinct.len() >= 5, "{steps:?}");
        // A point lamp there: black under the box.
        let point = Light::point(above, [1.0; 3], 4.0, 20.0);
        let map = scene
            .lamps(&u.mesh, Mat4::IDENTITY, u.size, &[point], bake)
            .expect("a map");
        assert_eq!(lit(&map, 0.0), 0.0);
        assert!(lit(&map, 1.5) > 0.0);
    }

    #[test]
    #[ignore]
    fn how_long_lamps_take_to_bake() {
        use super::super::Light;
        let floor = ground(8.0, 0.0);
        let block = cube();
        let at = placed([0.0, 1.0, 0.0], [0.5, 1.0, 0.5]);
        let scene = BakeScene::new([(&floor, Mat4::IDENTITY), (&block, at)]);
        let u = floor.unwrap(0.02, 1024);
        let lamps: Vec<Light> = (0..8)
            .map(|k| {
                let a = k as f32 * 0.785;
                let p = viso_math::Vec3::new(4.0 * a.cos(), 1.5, 4.0 * a.sin());
                let l = Light::point(p, [1.0; 3], 2.0, 6.0);
                if k % 2 == 0 {
                    l.rect(
                        viso_math::Vec3::new(0.3, 0.0, 0.0),
                        viso_math::Vec3::new(0.0, 0.0, 0.3),
                    )
                } else {
                    l
                }
            })
            .collect();
        let t = std::time::Instant::now();
        let map = scene
            .lamps(&u.mesh, Mat4::IDENTITY, u.size, &lamps, LampBake::DEFAULT)
            .expect("a map");
        let took = t.elapsed();
        eprintln!(
            "{} texels, {} lamps at {} rays: {took:?}",
            map.len(),
            lamps.len(),
            LampBake::DEFAULT.rays
        );
    }

    #[test]
    fn a_baked_alpha_keeps_the_vertex_color() {
        let mesh = SceneMesh::new(
            ground(1.0, 0.0).vertices.clone(),
            &[[0.2, 0.4, 0.6, 1.0]; 4],
            &[0, 2, 1],
        );
        let before = mesh.extras[0].color;
        let after = mesh.occluded(&[0.5, 0.25]);
        assert_eq!(after.extras[0].color[0], before[0]);
        assert_eq!(after.extras[0].color[1] & 0xffff, before[1] & 0xffff);
        assert_eq!(after.extras[0].color[1] >> 16, 32768);
        assert_eq!(after.extras[2].color, before);
    }
}
