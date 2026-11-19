//! Light baked over still meshes ahead of time: the triangles of a still
//! world in a bounding volume hierarchy rays are cast against, each vertex's
//! ambient occlusion, a lightmap's sun and sky over a mesh's second texture
//! coordinates, and the charts that lay a mesh out over a lightmap.
//!
//! The bake runs on the CPU, over every core where the target has threads;
//! its rays are a low-discrepancy sequence turned per point, so a bake gives
//! the same texels every time.

use std::collections::HashMap;

use viso_gpu::scene::SceneVertex;
use viso_math::Mat4;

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
fn point(at: &Mat4, p: V3) -> V3 {
    let m = &at.v;
    [
        m[0] * p[0] + m[4] * p[1] + m[8] * p[2] + m[12],
        m[1] * p[0] + m[5] * p[1] + m[9] * p[2] + m[13],
        m[2] * p[0] + m[6] * p[1] + m[10] * p[2] + m[14],
    ]
}

/// Normal `n` turned by `normals`, the inverse transpose of a placement.
fn normal(normals: &Mat4, n: V3) -> V3 {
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

/// The most triangles a leaf holds where a split pays.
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
        let mut tris = Vec::new();
        let mut albedo = Vec::new();
        for (mesh, at, tint) in meshes {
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
                }
            }
        }
        BakeScene::of(tris, albedo)
    }

    fn of(tris: Vec<Tri>, albedo: Vec<[f32; 3]>) -> BakeScene {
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
        BakeScene {
            tris,
            albedo,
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
    // Every centre on one point: no plane parts them.
    if extent[axis] <= 0.0 {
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
/// distance from what casts it).
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct SunBake {
    pub toward: [f32; 3],
    pub spread: f32,
    pub rays: u32,
}

impl SunBake {
    /// The sun toward `toward` (made unit), a degree across, 16 rays a
    /// texel.
    pub fn new(toward: [f32; 3]) -> SunBake {
        SunBake {
            toward: unit(toward),
            spread: 0.0175,
            rays: 16,
        }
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
                *o = self.sky(p, n, &bake, (start + k) as u32);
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
                let Some((p, n)) = texels[start + k] else {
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
        Some(map)
    }
}

/// The world position and normal at each texel centre of `size` a triangle
/// of `mesh` covers at its second texture coordinates.
fn texels(mesh: &SceneMesh, at: &Mat4, size: [u32; 2]) -> Vec<Option<(V3, V3)>> {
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
                    *slot = Some((pos, nor));
                }
            }
        }
    }
    out
}

/// Fills the texels of `values` not `covered` from their covered
/// neighbours, a ring at a time, a few rings out.
fn dilate(values: &mut [[u8; 2]], mut covered: Vec<bool>, [w, h]: [u32; 2]) {
    let (w, h) = (w as i64, h as i64);
    for _ in 0..4 {
        let mut next = covered.clone();
        for y in 0..h {
            for x in 0..w {
                let i = (y * w + x) as usize;
                if covered[i] {
                    continue;
                }
                let (mut sum, mut n) = ([0u32; 2], 0);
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
                        sum[0] += u32::from(values[j][0]);
                        sum[1] += u32::from(values[j][1]);
                        n += 1;
                    }
                }
                if let (Some(a), Some(b)) = (sum[0].checked_div(n), sum[1].checked_div(n)) {
                    values[i] = [a as u8, b as u8];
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

/// A mesh laid out over a lightmap by [`SceneMesh::unwrap`]: the mesh, its
/// vertices split where charts part, each vertex's second texture
/// coordinates on its chart, and the lightmap's size in texels.
#[derive(Debug, Clone, PartialEq)]
pub struct Unwrapped {
    pub mesh: SceneMesh,
    pub size: [u32; 2],
    /// The charts it was laid out in.
    pub charts: usize,
}

/// The texels around each chart, so a bilinear read stays on it.
const GUTTER: f32 = 2.0;

impl SceneMesh {
    /// The mesh laid out over a lightmap of about a texel each `texel` of
    /// its own units (coarser where that would pass `most` texels a side, unless its
    /// charts' gutters alone do):
    /// its triangles in charts of neighbours facing the same of the six
    /// axes, each chart projected flat along it, the charts packed in
    /// shelves with a gutter between. A chart that folds back over itself
    /// along its axis overlaps itself.
    pub fn unwrap(&self, texel: f32, most: u32) -> Unwrapped {
        let tris = self.indices.as_chunks::<3>().0;
        let p = |i: u32| self.vertices[i as usize].position;
        // Each triangle's axis: the face normal's largest component, signed.
        let axes: Vec<u8> = tris
            .iter()
            .map(|t| {
                let n = cross(sub(p(t[1]), p(t[0])), sub(p(t[2]), p(t[0])));
                let k: usize = if n[0].abs() >= n[1].abs() && n[0].abs() >= n[2].abs() {
                    0
                } else if n[1].abs() >= n[2].abs() {
                    1
                } else {
                    2
                };
                (k * 2) as u8 + u8::from(n[k] < 0.0)
            })
            .collect();
        // Charts: neighbours across a shared edge on the same axis.
        let mut edges: HashMap<(u32, u32), Vec<u32>> = HashMap::new();
        for (i, t) in tris.iter().enumerate() {
            for k in 0..3 {
                let (a, b) = (t[k], t[(k + 1) % 3]);
                edges
                    .entry((a.min(b), a.max(b)))
                    .or_default()
                    .push(i as u32);
            }
        }
        let mut chart = vec![u32::MAX; tris.len()];
        let mut charts = 0u32;
        let mut stack = Vec::new();
        for seed in 0..tris.len() {
            if chart[seed] != u32::MAX {
                continue;
            }
            chart[seed] = charts;
            stack.push(seed as u32);
            while let Some(i) = stack.pop() {
                let t = tris[i as usize];
                for k in 0..3 {
                    let (a, b) = (t[k], t[(k + 1) % 3]);
                    for &j in &edges[&(a.min(b), a.max(b))] {
                        if chart[j as usize] == u32::MAX && axes[j as usize] == axes[i as usize] {
                            chart[j as usize] = charts;
                            stack.push(j);
                        }
                    }
                }
            }
            charts += 1;
        }
        // Each chart's flat coordinates' range along its axis's plane.
        let flat = |axis: u8, q: V3| -> [f32; 2] {
            match axis / 2 {
                0 => [q[2], q[1]],
                1 => [q[0], q[2]],
                _ => [q[0], q[1]],
            }
        };
        let mut ranges = vec![([f32::MAX; 2], [f32::MIN; 2]); charts as usize];
        for (i, t) in tris.iter().enumerate() {
            let r = &mut ranges[chart[i] as usize];
            for &v in t {
                let f = flat(axes[i], p(v));
                r.0 = [r.0[0].min(f[0]), r.0[1].min(f[1])];
                r.1 = [r.1[0].max(f[0]), r.1[1].max(f[1])];
            }
        }
        // Pack them, coarser until they fit.
        let most = most.max(8);
        let mut texel = texel.max(1e-6);
        let mut tries = 0;
        let (places, size) = loop {
            let (places, size) = pack(&ranges, texel);
            let side = size[0].max(size[1]);
            // So many charts their gutters alone pass it: as small as it goes.
            tries += 1;
            if side <= most || tries == 32 {
                break (places, size);
            }
            texel *= side as f32 / most as f32 * 1.02;
        };
        // Split each vertex once a chart it is in.
        let mut vertices: Vec<SceneVertex> = Vec::new();
        let mut extras = Vec::new();
        let mut seen: HashMap<(u32, u32), u32> = HashMap::new();
        let mut indices = Vec::with_capacity(self.indices.len());
        for (i, t) in tris.iter().enumerate() {
            let c = chart[i];
            for &v in t {
                let at = *seen.entry((c, v)).or_insert_with(|| {
                    let f = flat(axes[i], p(v));
                    let (lo, place) = (ranges[c as usize].0, places[c as usize]);
                    let u = (f[0] - lo[0]) / texel + place[0];
                    let w = (f[1] - lo[1]) / texel + place[1];
                    let mut extra = self.extras[v as usize];
                    extra.uv1 = [u / size[0] as f32, w / size[1] as f32];
                    vertices.push(self.vertices[v as usize]);
                    extras.push(extra);
                    vertices.len() as u32 - 1
                });
                indices.push(at);
            }
        }
        Unwrapped {
            mesh: SceneMesh {
                vertices,
                extras,
                indices,
                lightmap: None,
            },
            size,
            charts: charts as usize,
        }
    }
}

/// Where each chart of flat `ranges` lands at `texel` units a texel, in
/// texels (its range's low corner, past the gutter), and the size they take.
fn pack(ranges: &[([f32; 2], [f32; 2])], texel: f32) -> (Vec<[f32; 2]>, [u32; 2]) {
    let sizes: Vec<[u32; 2]> = ranges
        .iter()
        .map(|(lo, hi)| {
            let side = |k: usize| ((hi[k] - lo[k]) / texel).ceil() as u32 + 1 + 2 * GUTTER as u32;
            [side(0), side(1)]
        })
        .collect();
    let area: u64 = sizes
        .iter()
        .map(|s| u64::from(s[0]) * u64::from(s[1]))
        .sum();
    let widest = sizes.iter().map(|s| s[0]).max().unwrap_or(1);
    let width = ((area as f64 * 1.1).sqrt().ceil() as u32).max(widest);
    let mut by_height: Vec<usize> = (0..sizes.len()).collect();
    by_height.sort_by(|&a, &b| sizes[b][1].cmp(&sizes[a][1]).then(a.cmp(&b)));
    let mut places = vec![[0.0; 2]; sizes.len()];
    let (mut x, mut y, mut shelf) = (0u32, 0u32, 0u32);
    for i in by_height {
        let [cw, ch] = sizes[i];
        if x + cw > width {
            (x, y, shelf) = (0, y + shelf, 0);
        }
        places[i] = [x as f32 + GUTTER + 0.5, y as f32 + GUTTER + 0.5];
        x += cw;
        shelf = shelf.max(ch);
    }
    (places, [width.max(1), (y + shelf).max(1)])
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
    /// has (an [`Unwrapped`] mesh's).
    pub fn with_lightmap(mut self, lightmap: Lightmap) -> SceneMesh {
        self.lightmap = Some(lightmap);
        self
    }
}

#[cfg(test)]
mod tests {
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
        let scene = BakeScene::of(tris.clone(), vec![[1.0; 3]; 400]);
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
