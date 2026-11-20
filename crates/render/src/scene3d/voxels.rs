//! A voxel clipmap of the world about the eye, for the probes to trace a
//! world too large for a [`BakeScene`](super::BakeScene) or one whose
//! objects move: levels of voxels each twice the last's size, every one the
//! same count of them across, following the eye a brick (8³ voxels) at a
//! time. Each voxel holds the mean color and normal of the triangles
//! crossing it.
//!
//! The scene is given as a list of placed meshes every update; only the
//! bricks under an object that appeared, went, moved or changed are
//! voxelized again, and their boxes are handed back to make the probes
//! about them stale ([`Probes::touch`](super::Probes::touch)). A move of the
//! eye voxelizes only the bricks a level's window newly covers.

use std::collections::HashMap;
use std::hash::{Hash, Hasher};

use viso_math::Mat4;

use super::SceneMesh;
use super::bake::{normal as turned, parallel, point};
use super::probes::{ProbeHit, ProbeWorld};

type V3 = [f32; 3];

/// Voxels along a brick's edge: what a window moves by, and what an edit
/// voxelizes again.
const BRICK: i32 = 8;

/// Voxels a brick holds.
const BRICK_VOXELS: usize = (BRICK * BRICK * BRICK) as usize;

/// A window not yet placed.
const NOWHERE: i32 = i32::MIN / 2;

/// One voxel: the mean linear color of the triangles crossing it and
/// whether any does (alpha), and their mean unit normal (zero where they
/// face both ways, a thin wall's two sides).
#[derive(Debug, Clone, Copy, Default, PartialEq)]
struct Voxel {
    color: [u8; 4],
    normal: [i8; 3],
}

impl Voxel {
    fn solid(&self) -> bool {
        self.color[3] != 0
    }

    fn normal(&self) -> Option<V3> {
        let n = self.normal.map(|v| f32::from(v) / 127.0);
        (n != [0.0; 3]).then(|| unit(n))
    }
}

#[derive(Debug, Clone)]
struct Level {
    /// A voxel's edge, in world units.
    size: f32,
    /// The window's least voxel, a whole brick; [`NOWHERE`] before the
    /// first update.
    lo: [i32; 3],
    /// Its voxels, each at its coordinates modulo the window's width.
    voxels: Vec<Voxel>,
    /// How many of each brick's voxels are solid, each at its brick
    /// coordinates modulo the window's bricks.
    bricks: Vec<u16>,
}

/// A placed mesh's triangles in the world, each with its color and face
/// normal.
#[derive(Debug, Clone)]
struct Placed {
    key: u64,
    lo: V3,
    hi: V3,
    tris: Vec<[V3; 3]>,
    shade: Vec<([f32; 3], V3)>,
}

/// A voxel clipmap of a world about the eye, for [`Probes`](super::Probes)
/// to trace ([`ProbeWorld`]); see the module's docs.
#[derive(Debug, Clone)]
pub struct VoxelScene {
    /// Voxels across a level's window, a whole count of bricks.
    dims: i32,
    levels: Vec<Level>,
    placed: HashMap<u64, Placed>,
    changed: Vec<(V3, V3)>,
    voxelized: usize,
}

impl VoxelScene {
    /// `levels` levels (one to four) of `dims` voxels across (16 to 256, a
    /// whole count of bricks), the finest `voxel` world units on an edge,
    /// each next twice as large. Empty until [`update`](Self::update)d.
    pub fn new(voxel: f32, dims: u32, levels: usize) -> VoxelScene {
        let dims = (dims.clamp(16, 256) as i32 / BRICK).max(2) * BRICK;
        let n = (dims * dims * dims) as usize;
        let bricks = n / BRICK_VOXELS;
        let voxel = voxel.max(1e-3);
        VoxelScene {
            dims,
            levels: (0..levels.clamp(1, 4))
                .map(|k| Level {
                    size: voxel * (1u32 << k) as f32,
                    lo: [NOWHERE; 3],
                    voxels: vec![Voxel::default(); n],
                    bricks: vec![0; bricks],
                })
                .collect(),
            placed: HashMap::new(),
            changed: Vec::new(),
            voxelized: 0,
        }
    }

    /// Brings it to the world of `meshes` (each a lasting id of the
    /// caller's, the mesh, where it is placed and its tint, linear, as
    /// [`BakeScene::tinted`](super::BakeScene::tinted) takes them) about
    /// `eye`; the boxes of what appeared, went, moved or changed since the
    /// last update, for [`Probes::touch`](super::Probes::touch). A mesh is
    /// the same while it stays at the same address and length.
    pub fn update<'a>(
        &mut self,
        eye: [f32; 3],
        meshes: impl IntoIterator<Item = (u64, &'a SceneMesh, Mat4, [f32; 3])>,
    ) -> &[([f32; 3], [f32; 3])] {
        self.changed.clear();
        let mut next = HashMap::with_capacity(self.placed.len());
        for (id, mesh, at, tint) in meshes {
            let key = key_of(mesh, &at, tint);
            match self.placed.remove(&id) {
                Some(old) if old.key == key => {
                    next.insert(id, old);
                }
                old => {
                    if let Some(old) = old {
                        self.changed.push((old.lo, old.hi));
                    }
                    let placed = place(mesh, &at, tint, key);
                    if !placed.tris.is_empty() {
                        self.changed.push((placed.lo, placed.hi));
                    }
                    next.insert(id, placed);
                }
            }
        }
        for (_, gone) in self.placed.drain() {
            self.changed.push((gone.lo, gone.hi));
        }
        self.placed = next;

        // The bricks to voxelize: those a window newly covers, and those
        // under a change.
        let (d, nb) = (self.dims, self.dims / BRICK);
        let mut todo: Vec<(usize, [i32; 3])> = Vec::new();
        let mut marked = vec![false; (nb * nb * nb) as usize];
        for (k, level) in self.levels.iter_mut().enumerate() {
            let lo: [i32; 3] = core::array::from_fn(|i| {
                let c = (eye[i] / level.size).floor() as i32 - d / 2;
                c.div_euclid(BRICK) * BRICK
            });
            let old = level.lo;
            level.lo = lo;
            marked.fill(false);
            let span = BRICK as f32 * level.size;
            for &(clo, chi) in &self.changed {
                let from: [i32; 3] =
                    core::array::from_fn(|i| ((clo[i] / span).floor() as i32).max(lo[i] / BRICK));
                let to: [i32; 3] = core::array::from_fn(|i| {
                    ((chi[i] / span).floor() as i32).min((lo[i] + d) / BRICK - 1)
                });
                for bz in from[2]..=to[2] {
                    for by in from[1]..=to[1] {
                        for bx in from[0]..=to[0] {
                            marked[brick_slot([bx, by, bz], nb)] = true;
                        }
                    }
                }
            }
            for bz in 0..nb {
                for by in 0..nb {
                    for bx in 0..nb {
                        let b = [lo[0] / BRICK + bx, lo[1] / BRICK + by, lo[2] / BRICK + bz];
                        let held = (0..3).all(|i| {
                            old[i] != NOWHERE && b[i] * BRICK >= old[i] && b[i] * BRICK < old[i] + d
                        });
                        if !held || marked[brick_slot(b, nb)] {
                            todo.push((k, b));
                        }
                    }
                }
            }
        }
        self.voxelized = todo.len();
        if todo.is_empty() {
            return &self.changed;
        }
        let mut made = vec![(Vec::new(), 0u16); todo.len()];
        let placed: Vec<&Placed> = self.placed.values().collect();
        let levels = &self.levels;
        parallel(&mut made, 1, |start, chunk| {
            for (j, out) in chunk.iter_mut().enumerate() {
                let (k, b) = todo[start + j];
                *out = voxelize(&placed, levels[k].size, b);
            }
        });
        for (&(k, b), (voxels, solid)) in todo.iter().zip(made) {
            let level = &mut self.levels[k];
            level.bricks[brick_slot(b, nb)] = solid;
            for z in 0..BRICK {
                for y in 0..BRICK {
                    for x in 0..BRICK {
                        let c = [b[0] * BRICK + x, b[1] * BRICK + y, b[2] * BRICK + z];
                        let v = voxels
                            .get(((z * BRICK + y) * BRICK + x) as usize)
                            .copied()
                            .unwrap_or_default();
                        level.voxels[voxel_slot(c, d)] = v;
                    }
                }
            }
        }
        &self.changed
    }

    /// How many bricks the last [`update`](Self::update) voxelized.
    pub fn bricks_voxelized(&self) -> usize {
        self.voxelized
    }

    /// The voxel at world point `p` of the finest level holding it, and
    /// that level's voxel size.
    fn at(&self, p: V3) -> Option<(Voxel, f32)> {
        self.levels.iter().find_map(|level| {
            let c = p.map(|v| (v / level.size).floor() as i32);
            level_holds(level, c, self.dims)
                .then(|| (level.voxels[voxel_slot(c, self.dims)], level.size))
        })
    }

    /// The first solid voxel along unit `dir` from `from`: how far, its
    /// level's voxel size and the voxel, and the face the ray entered it
    /// through (its outward normal), none for the voxel it starts in. A
    /// voxel it starts in counts only where its surface faces the ray.
    fn march(&self, from: V3, dir: V3) -> Option<(f32, f32, Voxel, Option<V3>)> {
        let d = self.dims;
        let nb = d / BRICK;
        let inv = dir.map(|v| if v.abs() > 1e-12 { 1.0 / v } else { 1e12 });
        let step = dir.map(|v| if v >= 0.0 { 1 } else { -1 });
        let mut t = 0.0f32;
        let mut start = true;
        let nudge = 1e-4 * self.levels[0].size;
        loop {
            // The finest level holding where the ray is, as far as it does
            // and no finer level takes the ray over.
            let p = add(from, scale(dir, t + nudge));
            let Some(k) = self
                .levels
                .iter()
                .position(|l| level_holds(l, p.map(|v| (v / l.size).floor() as i32), d))
            else {
                return None;
            };
            let level = &self.levels[k];
            let s = level.size;
            let (_, mut end) = slab(from, inv, window(level, d));
            for finer in &self.levels[..k] {
                if finer.lo[0] == NOWHERE {
                    continue;
                }
                let (t0, t1) = slab(from, inv, window(finer, d));
                if t0 > t && t0 < t1 {
                    end = end.min(t0);
                }
            }
            // Brick by brick, the empty ones passed whole, the voxel the ray
            // is in carried along rather than found again where it stands
            // (on a boundary, rounding would put it back).
            let entered_at = t;
            let p = add(from, scale(dir, t + 1e-4 * s));
            let mut c = p.map(|v| (v / s).floor() as i32);
            let mut face: Option<usize> = None;
            let delta = inv.map(|v| s * v.abs());
            'bricks: while t < end && level_holds(level, c, d) {
                let b = c.map(|v| v.div_euclid(BRICK));
                if level.bricks[brick_slot(b, nb)] == 0 {
                    let lo = b.map(|v| v as f32 * BRICK as f32 * s);
                    let (out, i) = exit(from, inv, (lo, lo.map(|v| v + BRICK as f32 * s)));
                    t = t.max(out);
                    let q = add(from, scale(dir, t));
                    for k in 0..3 {
                        c[k] = if k == i {
                            if step[k] > 0 {
                                (b[k] + 1) * BRICK
                            } else {
                                b[k] * BRICK - 1
                            }
                        } else {
                            ((q[k] / s).floor() as i32)
                                .clamp(b[k] * BRICK, b[k] * BRICK + BRICK - 1)
                        };
                    }
                    face = Some(i);
                    start = false;
                    continue;
                }
                // Voxel by voxel through the brick.
                let mut next: [f32; 3] = core::array::from_fn(|i| {
                    let edge = (c[i] + i32::from(step[i] > 0)) as f32 * s;
                    (edge - from[i]) * inv[i]
                });
                loop {
                    let v = level.voxels[voxel_slot(c, d)];
                    if v.solid() {
                        let entered = face.map(|i| {
                            let mut n = [0.0; 3];
                            n[i] = -step[i] as f32;
                            n
                        });
                        if !start || v.normal().is_some_and(|n| dot(n, dir) < 0.0) {
                            return Some((t, s, v, entered));
                        }
                    }
                    let i = if next[0] <= next[1] && next[0] <= next[2] {
                        0
                    } else if next[1] <= next[2] {
                        1
                    } else {
                        2
                    };
                    t = t.max(next[i]);
                    next[i] += delta[i];
                    c[i] += step[i];
                    face = Some(i);
                    start = false;
                    if t >= end {
                        break 'bricks;
                    }
                    if c[i].div_euclid(BRICK) != b[i] {
                        continue 'bricks;
                    }
                }
            }
            // On past the level, however little it held of the ray.
            t = t.max(end).max(entered_at + 1e-3 * s);
        }
    }
}

impl ProbeWorld for VoxelScene {
    fn hit(&self, from: [f32; 3], dir: [f32; 3]) -> Option<ProbeHit> {
        let (t, _, v, entered) = self.march(from, dir)?;
        let smooth = v.normal();
        Some(ProbeHit {
            distance: t,
            normal: smooth.or(entered).unwrap_or(scale(dir, -1.0)),
            albedo: v.color.map(|c| f32::from(c) / 255.0)[..3]
                .try_into()
                .expect("three"),
            back: smooth.is_some_and(|n| dot(n, dir) > 0.3),
        })
    }

    fn open(&self, at: [f32; 3], normal: [f32; 3], dir: [f32; 3]) -> bool {
        let size = self.at(at).map_or(self.levels[0].size, |(_, s)| s);
        self.march(add(at, scale(normal, 0.5 * size)), dir)
            .is_none()
    }
}

/// What identifies a placed mesh: where it lives, its size, its placement
/// and its tint.
fn key_of(mesh: &SceneMesh, at: &Mat4, tint: [f32; 3]) -> u64 {
    let mut h = std::collections::hash_map::DefaultHasher::new();
    (mesh as *const SceneMesh as usize).hash(&mut h);
    mesh.vertices.len().hash(&mut h);
    mesh.indices.len().hash(&mut h);
    for v in at.v.iter().chain(&tint) {
        v.to_bits().hash(&mut h);
    }
    h.finish()
}

/// `mesh`'s triangles placed by `at`, its colors its vertices' times
/// `tint`.
fn place(mesh: &SceneMesh, at: &Mat4, tint: [f32; 3], key: u64) -> Placed {
    let p: Vec<V3> = mesh
        .vertices
        .iter()
        .map(|v| point(at, v.position))
        .collect();
    let turn = at.invert().transpose();
    let color = |i: u32| {
        let c = mesh
            .extras
            .get(i as usize)
            .map_or([u32::MAX; 2], |e| e.color);
        let unit = |v: u32| (v & 0xffff) as f32 / 65535.0;
        [unit(c[0]), unit(c[0] >> 16), unit(c[1])]
    };
    let (mut lo, mut hi) = ([f32::MAX; 3], [f32::MIN; 3]);
    let mut tris = Vec::with_capacity(mesh.indices.len() / 3);
    let mut shade = Vec::with_capacity(mesh.indices.len() / 3);
    for t in mesh.indices.as_chunks::<3>().0 {
        let [a, b, c] = t.map(|i| p[i as usize]);
        let n = cross(sub(b, a), sub(c, a));
        if dot(n, n) <= 0.0 {
            continue;
        }
        for q in [a, b, c] {
            lo = core::array::from_fn(|k| lo[k].min(q[k]));
            hi = core::array::from_fn(|k| hi[k].max(q[k]));
        }
        let [ca, cb, cc] = t.map(color);
        let albedo = core::array::from_fn(|k| (ca[k] + cb[k] + cc[k]) / 3.0 * tint[k]);
        // The winding's normal, as the vertices' turned agree on its side.
        let vn = turned(&turn, mesh.vertices[t[0] as usize].normal);
        let n = unit(n);
        let n = if dot(n, vn) < 0.0 && dot(vn, vn) > 0.0 {
            scale(n, -1.0)
        } else {
            n
        };
        tris.push([a, b, c]);
        shade.push((albedo, n));
    }
    Placed {
        key,
        lo,
        hi,
        tris,
        shade,
    }
}

/// Brick `b` of a level of voxels `size` across: its voxels and how many
/// are solid.
fn voxelize(placed: &[&Placed], size: f32, b: [i32; 3]) -> (Vec<Voxel>, u16) {
    let span = BRICK as f32 * size;
    let lo = b.map(|v| v as f32 * span);
    let hi = lo.map(|v| v + span);
    let mut sum = [[0.0f32; 7]; BRICK_VOXELS];
    let mut any = false;
    let half = 0.5 * size;
    for p in placed {
        if (0..3).any(|k| p.lo[k] > hi[k] || p.hi[k] < lo[k]) {
            continue;
        }
        for (tri, &(albedo, n)) in p.tris.iter().zip(&p.shade) {
            let tlo: V3 = core::array::from_fn(|k| tri[0][k].min(tri[1][k]).min(tri[2][k]));
            let thi: V3 = core::array::from_fn(|k| tri[0][k].max(tri[1][k]).max(tri[2][k]));
            if (0..3).any(|k| tlo[k] > hi[k] || thi[k] < lo[k]) {
                continue;
            }
            let from: [i32; 3] = core::array::from_fn(|k| {
                (((tlo[k] - lo[k]) / size).floor() as i32).clamp(0, BRICK - 1)
            });
            let to: [i32; 3] = core::array::from_fn(|k| {
                (((thi[k] - lo[k]) / size).floor() as i32).clamp(0, BRICK - 1)
            });
            for z in from[2]..=to[2] {
                for y in from[1]..=to[1] {
                    for x in from[0]..=to[0] {
                        let centre = [
                            lo[0] + (x as f32 + 0.5) * size,
                            lo[1] + (y as f32 + 0.5) * size,
                            lo[2] + (z as f32 + 0.5) * size,
                        ];
                        if !overlaps(centre, half, tri) {
                            continue;
                        }
                        let s = &mut sum[((z * BRICK + y) * BRICK + x) as usize];
                        s[0] += albedo[0];
                        s[1] += albedo[1];
                        s[2] += albedo[2];
                        s[3] += n[0];
                        s[4] += n[1];
                        s[5] += n[2];
                        s[6] += 1.0;
                        any = true;
                    }
                }
            }
        }
    }
    if !any {
        return (Vec::new(), 0);
    }
    let mut solid = 0u16;
    let voxels = sum
        .iter()
        .map(|s| {
            if s[6] == 0.0 {
                return Voxel::default();
            }
            solid += 1;
            let k = 1.0 / s[6];
            let n = [s[3] * k, s[4] * k, s[5] * k];
            let len = dot(n, n).sqrt();
            let normal = if len > 0.5 {
                n.map(|v| (v / len * 127.0).round() as i8)
            } else {
                [0; 3]
            };
            let c = |v: f32| ((v * k).clamp(0.0, 1.0) * 255.0).round() as u8;
            Voxel {
                color: [c(s[0]), c(s[1]), c(s[2]), 255],
                normal,
            }
        })
        .collect();
    (voxels, solid)
}

/// Whether triangle `tri` crosses the cube about `centre` `half` across
/// each way: the separating axis test over the box's faces, the
/// triangle's plane and the nine edge crossings.
fn overlaps(centre: V3, half: f32, tri: &[V3; 3]) -> bool {
    let v = tri.map(|p| sub(p, centre));
    let e = [sub(v[1], v[0]), sub(v[2], v[1]), sub(v[0], v[2])];
    // The box's faces.
    for k in 0..3 {
        let lo = v[0][k].min(v[1][k]).min(v[2][k]);
        let hi = v[0][k].max(v[1][k]).max(v[2][k]);
        if lo > half || hi < -half {
            return false;
        }
    }
    // The triangle's plane.
    let n = cross(e[0], e[1]);
    let r = half * (n[0].abs() + n[1].abs() + n[2].abs());
    if dot(n, v[0]).abs() > r {
        return false;
    }
    // The axes across each edge and each of the box's.
    for edge in e {
        for k in 0..3 {
            let mut axis = [0.0; 3];
            axis[k] = 1.0;
            let a = cross(axis, edge);
            if dot(a, a) < 1e-20 {
                continue;
            }
            let p = v.map(|q| dot(a, q));
            let r = half * (a[0].abs() + a[1].abs() + a[2].abs());
            if p[0].min(p[1]).min(p[2]) > r || p[0].max(p[1]).max(p[2]) < -r {
                return false;
            }
        }
    }
    true
}

fn level_holds(level: &Level, c: [i32; 3], d: i32) -> bool {
    level.lo[0] != NOWHERE && (0..3).all(|i| c[i] >= level.lo[i] && c[i] < level.lo[i] + d)
}

fn window(level: &Level, d: i32) -> (V3, V3) {
    let lo = level.lo.map(|v| v as f32 * level.size);
    (lo, lo.map(|v| v + d as f32 * level.size))
}

fn voxel_slot(c: [i32; 3], d: i32) -> usize {
    let m = c.map(|v| v.rem_euclid(d));
    ((m[2] * d + m[1]) * d + m[0]) as usize
}

fn brick_slot(b: [i32; 3], nb: i32) -> usize {
    let m = b.map(|v| v.rem_euclid(nb));
    ((m[2] * nb + m[1]) * nb + m[0]) as usize
}

/// Where a ray from `from` of inverse direction `inv` leaves box `lo..hi`,
/// and through which axis's face.
fn exit(from: V3, inv: V3, (lo, hi): (V3, V3)) -> (f32, usize) {
    let mut best = (f32::MAX, 0);
    for k in 0..3 {
        let a = (lo[k] - from[k]) * inv[k];
        let b = (hi[k] - from[k]) * inv[k];
        if a.max(b) < best.0 {
            best = (a.max(b), k);
        }
    }
    best
}

/// Where a ray from `from` of inverse direction `inv` enters and leaves
/// box `lo..hi`.
fn slab(from: V3, inv: V3, (lo, hi): (V3, V3)) -> (f32, f32) {
    let (mut t0, mut t1) = (f32::MIN, f32::MAX);
    for k in 0..3 {
        let a = (lo[k] - from[k]) * inv[k];
        let b = (hi[k] - from[k]) * inv[k];
        t0 = t0.max(a.min(b));
        t1 = t1.min(a.max(b));
    }
    (t0, t1)
}

fn add(a: V3, b: V3) -> V3 {
    [a[0] + b[0], a[1] + b[1], a[2] + b[2]]
}

fn sub(a: V3, b: V3) -> V3 {
    [a[0] - b[0], a[1] - b[1], a[2] - b[2]]
}

fn scale(a: V3, k: f32) -> V3 {
    [a[0] * k, a[1] * k, a[2] * k]
}

fn dot(a: V3, b: V3) -> f32 {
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
    if l > 0.0 { scale(a, 1.0 / l) } else { a }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::scene3d::{BakeScene, ProbeLight, Probes, Shape};
    use viso_math::Vec3;

    fn cube() -> SceneMesh {
        let (vertices, indices) = Shape::Cube.geometry();
        let indices: Vec<u32> = indices.into_iter().map(u32::from).collect();
        SceneMesh::new(vertices, &[], &indices)
    }

    fn placed(at: [f32; 3], half: [f32; 3]) -> Mat4 {
        Mat4::from_translation(Vec3::new(at[0], at[1], at[2]))
            .mul(&Mat4::from_scale(Vec3::new(half[0], half[1], half[2])))
    }

    #[test]
    fn a_ray_meets_the_floor_where_it_is_in_its_color() {
        let floor = cube();
        let mut scene = VoxelScene::new(0.25, 32, 3);
        let changed = scene
            .update(
                [0.0, 1.0, 0.0],
                [(
                    1,
                    &floor,
                    placed([0.0, -0.5, 0.0], [20.0, 0.5, 20.0]),
                    [0.8, 0.2, 0.1],
                )],
            )
            .to_vec();
        assert_eq!(changed.len(), 1);
        // Down from two over it: met within a voxel of the top, in its
        // color, facing up.
        let hit = scene.hit([0.3, 2.0, 0.1], [0.0, -1.0, 0.0]).expect("met");
        assert!((hit.distance - 2.0).abs() <= 0.26, "{hit:?}");
        assert!(hit.normal[1] > 0.9 && !hit.back, "{hit:?}");
        assert!(
            (hit.albedo[0] - 0.8).abs() < 0.02 && hit.albedo[2] < 0.15,
            "{hit:?}"
        );
        // Up, nothing; off the floor toward the sky, open; along it from
        // under, closed.
        assert!(scene.hit([0.3, 2.0, 0.1], [0.0, 1.0, 0.0]).is_none());
        assert!(scene.open([0.3, 0.0, 0.1], [0.0, 1.0, 0.0], [0.6, 0.8, 0.0]));
        assert!(!scene.open([0.3, -2.0, 0.1], [0.0, -1.0, 0.0], [0.0, 1.0, 0.0]));
        // Far out, a coarser level's voxels meet it as well.
        let far = scene
            .hit([0.0, 3.0, 0.0], unit([1.0, -0.2, 0.0]))
            .expect("met afar");
        assert!((far.distance * 0.2 / 1.0198 - 3.0).abs() < 1.2, "{far:?}");
    }

    #[test]
    fn only_the_bricks_under_a_move_are_voxelized_again() {
        let (floor, block) = (cube(), cube());
        let mut scene = VoxelScene::new(0.25, 32, 2);
        let world = |x: f32| {
            [
                (
                    1,
                    &floor,
                    placed([0.0, -0.5, 0.0], [20.0, 0.5, 20.0]),
                    [0.8; 3],
                ),
                (2, &block, placed([x, 0.5, 0.0], [0.4, 0.4, 0.4]), [0.8; 3]),
            ]
        };
        scene.update([0.0, 1.0, 0.0], world(0.0));
        let all = scene.bricks_voxelized();
        assert_eq!(all, 2 * 4 * 4 * 4);
        // Still: nothing.
        assert!(scene.update([0.0, 1.0, 0.0], world(0.0)).is_empty());
        assert_eq!(scene.bricks_voxelized(), 0);
        // The block moved: where it was and where it is, a few bricks.
        let changed = scene.update([0.0, 1.0, 0.0], world(1.0)).to_vec();
        assert_eq!(changed.len(), 2);
        let again = scene.bricks_voxelized();
        assert!(again > 0 && again <= 16, "{again} of {all}");
        let hit = scene.hit([1.0, 3.0, 0.0], [0.0, -1.0, 0.0]).expect("met");
        assert!((hit.distance - 2.1).abs() < 0.3, "{hit:?}");
        let gone = scene.hit([0.0, 3.0, 0.0], [0.0, -1.0, 0.0]).expect("met");
        assert!((gone.distance - 3.0).abs() < 0.3, "{gone:?}");
        // The eye moved a brick of the finer level along x, half one of the
        // coarser: a slab of the finer's window.
        scene.update([2.0, 1.0, 0.0], world(1.0));
        assert_eq!(scene.bricks_voxelized(), 4 * 4);
    }

    #[test]
    fn probes_traced_through_the_voxels_see_as_through_the_triangles() {
        // A lit red floor under an open sky, and a block casting a shadow.
        let (floor, block) = (cube(), cube());
        let meshes = [
            (
                1,
                &floor,
                placed([0.0, -0.5, 0.0], [20.0, 0.5, 20.0]),
                [0.9, 0.1, 0.1],
            ),
            (
                2,
                &block,
                placed([1.0, 1.0, 0.0], [0.5, 1.0, 0.5]),
                [0.8, 0.8, 0.8],
            ),
        ];
        let triangles = BakeScene::tinted(meshes.iter().map(|(_, m, at, c)| (*m, *at, *c)));
        let mut voxels = VoxelScene::new(0.125, 64, 3);
        voxels.update([0.0, 1.0, 0.0], meshes);
        let mut sky = [[0.0; 4]; 9];
        sky[0] = [1.0, 1.0, 1.0, 0.0];
        let light = ProbeLight {
            toward: [0.0, 1.0, 0.0],
            sun: [2.0; 3],
            sky,
            ambient: 1.0,
        };
        let settle = |world: &dyn Fn(&mut Probes) -> usize| {
            let mut probes = Probes::new([8, 4, 8], 0.5, 1);
            probes.follow([0.0, 1.0, 0.0]);
            for _ in 0..64 {
                if world(&mut probes) == 0 {
                    break;
                }
            }
            probes
        };
        let by_tris = settle(&|p| p.trace(&triangles, &light, usize::MAX));
        let by_voxels = settle(&|p| p.trace(&voxels, &light, usize::MAX));
        for at in [[-1.0, 0.5, 0.5], [0.0, 1.0, -1.0], [1.0, 0.5, 1.0]] {
            let a = by_tris.irradiance(at, [0.0, -1.0, 0.0]).expect("held");
            let b = by_voxels.irradiance(at, [0.0, -1.0, 0.0]).expect("held");
            // The floor's red bounced up, alike.
            assert!(b[0] > 2.0 * b[2], "{b:?} through voxels at {at:?}");
            for k in 0..3 {
                assert!(
                    (a[k] - b[k]).abs() < 0.2 * a[k].max(0.1),
                    "{a:?} through triangles, {b:?} through voxels at {at:?}"
                );
            }
        }
    }
}
