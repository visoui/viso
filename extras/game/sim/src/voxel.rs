//! Voxel terrain: a signed distance field on a grid of cells, kept in
//! chunks of [`CHUNK`] samples a side (a byte of distance and a byte of
//! material each, the distance held to two cells either side of the
//! surface), edited by brushes that add, carve or paint, and meshed chunk
//! by chunk by dual contouring: a vertex in each cell the surface crosses,
//! where the planes of its crossings meet (so a box keeps its edges and a
//! hill stays smooth), and a quad about each edge the surface crosses.
//! Afar, coarser chunks mesh every `2^l`th sample, closed where they meet
//! finer ones ([`LodChunk`]).
//!
//! Where no chunk is held the field reads as its ground: air above a plane
//! at `ground`, solid below, or air everywhere. Chunks hold what edits made
//! of it. Every operation is IEEE arithmetic on single floats, so a field
//! edited alike meshes alike on every target, and a chunk's mesh meets its
//! neighbours' along their faces vertex for vertex.

use alloc::collections::{BTreeMap, BTreeSet};
use alloc::vec;
use alloc::vec::Vec;

/// Samples along a side of a chunk.
pub const CHUNK: usize = 32;

/// A sample's distance steps a cell: a byte holds two cells either side.
const STEPS: f32 = 64.0;

/// The distance a byte holds, in steps.
const MOST: i32 = 127;

fn sqrt(x: f32) -> f32 {
    libm::sqrtf(x)
}

fn floor(x: f32) -> f32 {
    libm::floorf(x)
}

/// A chunk's key: its position in chunks.
pub type ChunkKey = [i32; 3];

/// What a brush does where it reaches.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum BrushOp {
    /// Solid within it, of its material.
    Add,
    /// Air within it.
    Carve,
    /// The solid within it turned to its material.
    Paint,
}

/// A brush's shape, in metres.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum BrushShape {
    Sphere {
        centre: [f32; 3],
        radius: f32,
    },
    /// A box along the axes.
    Box {
        centre: [f32; 3],
        half: [f32; 3],
    },
    /// The points within `radius` of the segment `a`..`b`.
    Capsule {
        a: [f32; 3],
        b: [f32; 3],
        radius: f32,
    },
}

impl BrushShape {
    /// Its signed distance at `p`: below zero within.
    pub fn distance(&self, p: [f32; 3]) -> f32 {
        let len = |v: [f32; 3]| sqrt(v[0] * v[0] + v[1] * v[1] + v[2] * v[2]);
        match *self {
            BrushShape::Sphere { centre, radius } => len(sub(p, centre)) - radius,
            BrushShape::Box { centre, half } => {
                let q: [f32; 3] = core::array::from_fn(|i| (p[i] - centre[i]).abs() - half[i]);
                let out = len(q.map(|v| v.max(0.0)));
                out + q[0].max(q[1]).max(q[2]).min(0.0)
            }
            BrushShape::Capsule { a, b, radius } => {
                let (pa, ba) = (sub(p, a), sub(b, a));
                let bb = dot(ba, ba);
                let h = if bb > 0.0 {
                    (dot(pa, ba) / bb).clamp(0.0, 1.0)
                } else {
                    0.0
                };
                len(sub(pa, ba.map(|v| v * h))) - radius
            }
        }
    }

    /// The box it fills: its least and most corner.
    fn bounds(&self) -> ([f32; 3], [f32; 3]) {
        match *self {
            BrushShape::Sphere { centre, radius } => {
                (centre.map(|c| c - radius), centre.map(|c| c + radius))
            }
            BrushShape::Box { centre, half } => (
                core::array::from_fn(|i| centre[i] - half[i]),
                core::array::from_fn(|i| centre[i] + half[i]),
            ),
            BrushShape::Capsule { a, b, radius } => (
                core::array::from_fn(|i| a[i].min(b[i]) - radius),
                core::array::from_fn(|i| a[i].max(b[i]) + radius),
            ),
        }
    }
}

/// An edit of a field: `op` over `shape`, of `material`.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Brush {
    pub shape: BrushShape,
    pub op: BrushOp,
    pub material: u8,
}

/// A chunk's mesh, in metres: each vertex's position, normal and material,
/// and counter-clockwise triangles facing out of the solid.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct VoxelMesh {
    pub positions: Vec<[f32; 3]>,
    pub normals: Vec<[f32; 3]>,
    pub materials: Vec<u8>,
    pub indices: Vec<u32>,
}

/// A chunk's samples: distance in steps and material, `x` fastest.
#[derive(Debug, Clone, PartialEq)]
struct Chunk {
    distance: Vec<i8>,
    material: Vec<u8>,
}

/// A signed distance field of terrain.
#[derive(Debug, Clone, PartialEq)]
pub struct VoxelField {
    cell: f32,
    ground: Option<f32>,
    ground_material: u8,
    chunks: BTreeMap<ChunkKey, Chunk>,
    dirty: BTreeSet<ChunkKey>,
}

impl VoxelField {
    /// A field of cells `cell` metres wide (at least a millimetre), read
    /// where no chunk holds it as solid of material 0 below `ground`
    /// metres up, or as air everywhere without one.
    pub fn new(cell: f32, ground: Option<f32>) -> VoxelField {
        VoxelField {
            cell: cell.max(1e-3),
            ground,
            ground_material: 0,
            chunks: BTreeMap::new(),
            dirty: BTreeSet::new(),
        }
    }

    /// The width of a cell, in metres.
    pub fn cell(&self) -> f32 {
        self.cell
    }

    /// The chunks it holds.
    pub fn chunks(&self) -> impl Iterator<Item = ChunkKey> + '_ {
        self.chunks.keys().copied()
    }

    /// How many chunks it holds: an edit holds more, never fewer.
    pub fn held(&self) -> usize {
        self.chunks.len()
    }

    /// The chunks whose meshes changed since this was last asked, each
    /// once, in order.
    pub fn take_dirty(&mut self) -> Vec<ChunkKey> {
        core::mem::take(&mut self.dirty).into_iter().collect()
    }

    /// The chunks within `radius` metres of `at` (across, by their boxes)
    /// the surface may cross: those it holds, and those the ground's plane
    /// passes through.
    pub fn chunks_near(&self, at: [f32; 3], radius: f32) -> Vec<ChunkKey> {
        let side = self.cell * CHUNK as f32;
        let near = |k: ChunkKey| {
            let d: [f32; 3] = core::array::from_fn(|i| {
                let lo = k[i] as f32 * side;
                (lo - at[i]).max(at[i] - lo - side).max(0.0)
            });
            d[0] * d[0] + d[1] * d[1] + d[2] * d[2] <= radius * radius
        };
        let mut out: BTreeSet<ChunkKey> =
            self.chunks.keys().copied().filter(|&k| near(k)).collect();
        if let Some(g) = self.ground {
            let y = floor(g / side) as i32;
            let (x0, x1) = (
                floor((at[0] - radius) / side) as i32,
                floor((at[0] + radius) / side) as i32,
            );
            let (z0, z1) = (
                floor((at[2] - radius) / side) as i32,
                floor((at[2] + radius) / side) as i32,
            );
            // The plane's chunk row, and the one below where it lies on a
            // chunk's floor (its samples there read the cell under it).
            for cy in [y - 1, y] {
                for cz in z0..=z1 {
                    for cx in x0..=x1 {
                        let k = [cx, cy, cz];
                        if near(k) {
                            out.insert(k);
                        }
                    }
                }
            }
        }
        out.into_iter().collect()
    }

    /// The ground's distance at sample `s`, in steps.
    fn ground_steps(&self, s: [i32; 3]) -> i8 {
        match self.ground {
            Some(g) => {
                let d = (s[1] as f32 * self.cell - g) / self.cell * STEPS;
                quantize(d)
            }
            None => MOST as i8,
        }
    }

    /// Sample `s`'s distance in steps and material.
    fn at(&self, s: [i32; 3]) -> (i8, u8) {
        let (key, i) = split(s);
        match self.chunks.get(&key) {
            Some(c) => (c.distance[i], c.material[i]),
            None => (self.ground_steps(s), self.ground_material),
        }
    }

    /// Sample `s`'s signed distance in metres (held to two cells).
    pub fn distance_at(&self, s: [i32; 3]) -> f32 {
        f32::from(self.at(s).0) / STEPS * self.cell
    }

    /// Sample `s`'s material.
    pub fn material_at(&self, s: [i32; 3]) -> u8 {
        self.at(s).1
    }

    /// The signed distance at `p`, in metres, between its samples.
    pub fn distance(&self, p: [f32; 3]) -> f32 {
        let q = p.map(|v| v / self.cell);
        let base = q.map(floor);
        let f: [f32; 3] = core::array::from_fn(|i| q[i] - base[i]);
        let b = base.map(|v| v as i32);
        let d = |x: i32, y: i32, z: i32| self.distance_at([b[0] + x, b[1] + y, b[2] + z]);
        let lerp = |a: f32, b: f32, t: f32| a + (b - a) * t;
        let x00 = lerp(d(0, 0, 0), d(1, 0, 0), f[0]);
        let x10 = lerp(d(0, 1, 0), d(1, 1, 0), f[0]);
        let x01 = lerp(d(0, 0, 1), d(1, 0, 1), f[0]);
        let x11 = lerp(d(0, 1, 1), d(1, 1, 1), f[0]);
        lerp(lerp(x00, x10, f[1]), lerp(x01, x11, f[1]), f[2])
    }

    /// The chunk at `key`, made from the ground where it is not held.
    fn chunk_mut(&mut self, key: ChunkKey) -> &mut Chunk {
        if !self.chunks.contains_key(&key) {
            let n = CHUNK * CHUNK * CHUNK;
            let mut distance = vec![0i8; n];
            for (i, d) in distance.iter_mut().enumerate() {
                *d = self.ground_steps(join(key, i));
            }
            let chunk = Chunk {
                distance,
                material: vec![self.ground_material; n],
            };
            self.chunks.insert(key, chunk);
        }
        self.chunks.get_mut(&key).expect("made above")
    }

    /// The samples from `lo` to `hi` (inclusive) each set by `f` from its
    /// distance in metres and material and its position; the chunks it
    /// changed marked, and their neighbours below whose meshes read them.
    fn edit(
        &mut self,
        lo: [i32; 3],
        hi: [i32; 3],
        mut f: impl FnMut([f32; 3], f32, u8) -> (f32, u8),
    ) {
        let n = CHUNK as i32;
        let (k0, k1) = (lo.map(|v| v.div_euclid(n)), hi.map(|v| v.div_euclid(n)));
        for kz in k0[2]..=k1[2] {
            for ky in k0[1]..=k1[1] {
                for kx in k0[0]..=k1[0] {
                    let key = [kx, ky, kz];
                    let cell = self.cell;
                    let held = self.chunks.contains_key(&key);
                    let chunk = self.chunk_mut(key);
                    let mut changed = false;
                    let from: [i32; 3] = core::array::from_fn(|i| lo[i].max(key[i] * n));
                    let to: [i32; 3] = core::array::from_fn(|i| hi[i].min(key[i] * n + n - 1));
                    for z in from[2]..=to[2] {
                        for y in from[1]..=to[1] {
                            for x in from[0]..=to[0] {
                                let (_, i) = split([x, y, z]);
                                let p = [x as f32 * cell, y as f32 * cell, z as f32 * cell];
                                let d = f32::from(chunk.distance[i]) / STEPS * cell;
                                let (d, m) = f(p, d, chunk.material[i]);
                                let q = quantize(d / cell * STEPS);
                                if q != chunk.distance[i] || m != chunk.material[i] {
                                    chunk.distance[i] = q;
                                    chunk.material[i] = m;
                                    changed = true;
                                }
                            }
                        }
                    }
                    if !changed {
                        if !held {
                            self.chunks.remove(&key);
                        }
                        continue;
                    }
                    // A chunk's mesh reads two samples past its faces: the
                    // neighbours whose meshes read what changed too.
                    let reach = |i: usize| {
                        let lo = i32::from(from[i] <= key[i] * n + 2);
                        let hi = i32::from(to[i] >= key[i] * n + n - 2);
                        -lo..=hi
                    };
                    for dz in reach(2) {
                        for dy in reach(1) {
                            for dx in reach(0) {
                                self.dirty.insert([kx + dx, ky + dy, kz + dz]);
                            }
                        }
                    }
                }
            }
        }
    }

    /// `brush` applied: the samples it reaches (and two cells about it,
    /// where its distance still tells) changed.
    pub fn apply(&mut self, brush: &Brush) {
        let (lo, hi) = brush.shape.bounds();
        let pad = 2.0 * self.cell;
        let lo = lo.map(|v| floor((v - pad) / self.cell) as i32);
        let hi = hi.map(|v| floor((v + pad) / self.cell) as i32 + 1);
        let shape = brush.shape;
        let (op, material) = (brush.op, brush.material);
        self.edit(lo, hi, |p, d, m| {
            let b = shape.distance(p);
            match op {
                BrushOp::Add => {
                    if b < d {
                        (b, material)
                    } else {
                        (d, m)
                    }
                }
                BrushOp::Carve => (d.max(-b), m),
                BrushOp::Paint => (d, if b < 0.0 && d < 0.0 { material } else { m }),
            }
        });
    }

    /// The samples within `lo`..`hi` (metres) set by `f`, each from its
    /// position: its distance and material.
    pub fn fill(&mut self, lo: [f32; 3], hi: [f32; 3], mut f: impl FnMut([f32; 3]) -> (f32, u8)) {
        let lo = lo.map(|v| floor(v / self.cell) as i32);
        let hi = hi.map(|v| floor(v / self.cell) as i32);
        self.edit(lo, hi, |p, _, _| f(p));
    }

    /// The way out of the solid at `p`: the field's gradient there, by its
    /// differences half a cell either side, a unit vector (up where it is
    /// flat).
    pub fn normal(&self, p: [f32; 3]) -> [f32; 3] {
        let h = 0.5 * self.cell;
        let g: [f32; 3] = core::array::from_fn(|i| {
            let (mut a, mut b) = (p, p);
            a[i] += h;
            b[i] -= h;
            self.distance(a) - self.distance(b)
        });
        let l = sqrt(g[0] * g[0] + g[1] * g[1] + g[2] * g[2]);
        if l > 1e-9 {
            g.map(|v| v / l)
        } else {
            [0.0, 1.0, 0.0]
        }
    }

    /// How far along `dir` (a unit vector) from `from` the ray first meets
    /// the solid, within `far` metres.
    pub fn raycast(&self, from: [f32; 3], dir: [f32; 3], far: f32) -> Option<f32> {
        self.sphere_cast(from, dir, 0.0, far)
    }

    /// How far along `dir` (a unit vector) from `from` a ball `radius`
    /// metres across comes within its radius of the solid, within `far`
    /// metres.
    pub fn sphere_cast(&self, from: [f32; 3], dir: [f32; 3], radius: f32, far: f32) -> Option<f32> {
        let mut t = 0.0f32;
        let near = 0.02 * self.cell;
        let least = 0.1 * self.cell;
        let at = |t: f32| core::array::from_fn(|i| from[i] + dir[i] * t);
        let field = |p: [f32; 3]| self.distance(p) - radius;
        let mut d = field(at(t));
        if d < 0.0 {
            return Some(0.0);
        }
        while t < far {
            if d < near {
                return Some(t);
            }
            let step = d.max(least);
            let next = field(at(t + step));
            if next < 0.0 {
                // Between the two: where the line through them crosses.
                let k = d / (d - next);
                return Some(t + step * k);
            }
            t += step;
            d = next;
        }
        None
    }

    /// Chunk `key`'s mesh, by dual contouring: for each edge from one of
    /// its samples along an axis that the surface crosses, a quad of the
    /// vertices of the four cells about it.
    pub fn mesh(&self, key: ChunkKey) -> VoxelMesh {
        self.samples(key).mesh()
    }

    /// The samples chunk `key`'s mesh reads, its own and its neighbours'
    /// next to it: what meshes it away from the field, on another thread
    /// while the field takes more edits.
    pub fn samples(&self, key: ChunkKey) -> ChunkSamples {
        self.lod_samples(LodChunk {
            level: 0,
            key,
            around: [0; 27],
        })
    }

    /// The samples a chunk of a level of detail meshes from: its own, every
    /// `2^level`th, and where a neighbour is coarser, that neighbour's cells
    /// along their faces, so the seam between them closes.
    pub fn lod_samples(&self, chunk: LodChunk) -> ChunkSamples {
        let n = CHUNK as i32;
        let stride = 1i32 << chunk.level;
        let lo = chunk.key.map(|k| k * n * stride);
        let coarse = chunk.around.iter().any(|&r| r > 0);
        // What its blocks read: two samples about it, or two of the next
        // level's.
        let pad = if coarse { 4 * stride } else { 2 * stride };
        let hi = lo.map(|v| v + n * stride + pad);
        if !self.holds_any(lo.map(|v| v - pad), hi) {
            // All ground: read where it is meshed.
            return ChunkSamples {
                chunk,
                cell: self.cell,
                read: Read::Ground {
                    ground: self.ground,
                    material: self.ground_material,
                },
            };
        }
        let coarse = coarse.then(|| Block::read(self, lo, stride * 2, CHUNK / 2));
        ChunkSamples {
            chunk,
            cell: self.cell,
            read: Read::Blocks {
                block: Block::read(self, lo, stride, CHUNK),
                coarse,
            },
        }
    }

    /// Whether it holds a chunk with samples from `lo` to `hi` (inclusive).
    fn holds_any(&self, lo: [i32; 3], hi: [i32; 3]) -> bool {
        let n = CHUNK as i32;
        let (k0, k1) = (lo.map(|v| v.div_euclid(n)), hi.map(|v| v.div_euclid(n)));
        self.chunks
            .range([k0[0], i32::MIN, i32::MIN]..=[k1[0], i32::MAX, i32::MAX])
            .any(|(k, _)| (1..3).all(|i| (k0[i]..=k1[i]).contains(&k[i])))
    }
}

/// The samples a chunk meshes from, as taken.
#[derive(Debug, Clone, PartialEq)]
enum Read {
    /// Its own and, where a neighbour is coarser, the next level's.
    Blocks { block: Block, coarse: Option<Block> },
    /// None held: all of them the ground's.
    Ground { ground: Option<f32>, material: u8 },
}

/// A chunk's samples and those next to it, as [`VoxelField::samples`]
/// took them.
#[derive(Debug, Clone, PartialEq)]
pub struct ChunkSamples {
    chunk: LodChunk,
    cell: f32,
    read: Read,
}

impl ChunkSamples {
    /// The chunk they are of, at level 0.
    pub fn key(&self) -> ChunkKey {
        self.chunk.key
    }

    /// The chunk they are of, its level and its neighbours'.
    pub fn chunk(&self) -> LodChunk {
        self.chunk
    }

    /// The chunk's mesh, as [`VoxelField::mesh`] makes it: a quad about
    /// each edge the surface crosses whose cells are of its level or
    /// coarser, where the first of its finest cells is its own. Where a
    /// cell is a coarser neighbour's, its vertex is that neighbour's (the
    /// same samples, the same arithmetic), and a quad two of whose cells
    /// are one is a triangle: the seam closes, as an octree's contour does.
    pub fn mesh(&self) -> VoxelMesh {
        match &self.read {
            Read::Blocks { block, coarse } => self.mesh_of(block, coarse.as_ref()),
            &Read::Ground { ground, material } => {
                let mut field = VoxelField::new(self.cell, ground);
                field.ground_material = material;
                let chunk = self.chunk;
                let n = CHUNK as i32;
                let stride = 1i32 << chunk.level;
                let lo = chunk.key.map(|k| k * n * stride);
                let coarse = chunk
                    .around
                    .iter()
                    .any(|&r| r > 0)
                    .then(|| Block::read(&field, lo, stride * 2, CHUNK / 2));
                self.mesh_of(&Block::read(&field, lo, stride, CHUNK), coarse.as_ref())
            }
        }
    }

    fn mesh_of(&self, block: &Block, coarse: Option<&Block>) -> VoxelMesh {
        let chunk = self.chunk;
        let cell = self.cell * (1u32 << chunk.level) as f32;
        let mut mesh = VoxelMesh::default();
        let n = CHUNK as i32;
        let mut vertex = vec![u32::MAX; block.cells()];
        let mut coarse_vertex = vec![u32::MAX; coarse.map_or(0, Block::cells)];
        let origin = chunk.key.map(|k| k * n);
        let coarse_origin = origin.map(|o| o.div_euclid(2));
        let seams = chunk.around.iter().any(|&r| r != 0);
        // The level of cell `c`'s chunk against this one's: -1 finer, 0
        // the same, 1 coarser.
        let level = |c: [i32; 3]| -> i8 {
            let d = c.map(|v| {
                if v < 0 {
                    0
                } else if v >= n {
                    2
                } else {
                    1
                }
            });
            chunk.around[d[0] + 3 * d[1] + 9 * d[2]]
        };
        let inside = |c: [i32; 3]| c.iter().all(|&v| (0..n).contains(&v));
        let side = block.side();
        let step = [1, side, side * side];
        // Without seams, the edges from its own samples; with them, those
        // on its far faces too, where a coarser neighbour leaves them.
        let last = if seams { n } else { n - 1 };
        for z in 0..=last {
            for y in 0..=last {
                let row = block.index([0, y, z]);
                let solid = |i: usize| block.distance[i] < 0.0;
                // A row all of one side with its neighbours along `y` and
                // `z` holds no crossing.
                let ends = |i: usize| {
                    block.distance[i..=i + CHUNK]
                        .iter()
                        .all(|&d| (d < 0.0) == solid(row))
                };
                if ends(row) && ends(row + step[1]) && ends(row + step[2]) {
                    continue;
                }
                for x in 0..=last {
                    let s = [x, y, z];
                    let i = row + x as usize;
                    let d0 = block.distance[i];
                    for a in 0..3 {
                        if s[a] >= n {
                            continue;
                        }
                        let d1 = block.distance[i + step[a]];
                        if (d0 < 0.0) == (d1 < 0.0) {
                            continue;
                        }
                        // The four cells about the edge, counter-clockwise
                        // seen from along it.
                        let (b, c) = ((a + 1) % 3, (a + 2) % 3);
                        let mut cells = [s; 4];
                        cells[1][b] -= 1;
                        cells[2][b] -= 1;
                        cells[2][c] -= 1;
                        cells[3][c] -= 1;
                        let levels = if seams { cells.map(level) } else { [0; 4] };
                        if levels.iter().any(|&l| l < 0) {
                            continue;
                        }
                        match levels.iter().position(|&l| l == 0) {
                            Some(first) if inside(cells[first]) => {}
                            _ => continue,
                        }
                        let v: [u32; 4] = core::array::from_fn(|k| {
                            let at = cells[k];
                            if levels[k] == 0 {
                                let j = block.cell_index(at);
                                if vertex[j] == u32::MAX {
                                    vertex[j] = block.vertex(at, origin, cell, &mut mesh);
                                }
                                vertex[j]
                            } else {
                                let coarse = coarse.expect("a coarser neighbour");
                                let at = core::array::from_fn(|i| {
                                    (origin[i] + at[i]).div_euclid(2) - coarse_origin[i]
                                });
                                let j = coarse.cell_index(at);
                                if coarse_vertex[j] == u32::MAX {
                                    coarse_vertex[j] =
                                        coarse.vertex(at, coarse_origin, cell * 2.0, &mut mesh);
                                }
                                coarse_vertex[j]
                            }
                        });
                        // Facing out of the solid: along the axis where
                        // the edge leaves it.
                        let v = if d0 < 0.0 {
                            v
                        } else {
                            [v[0], v[3], v[2], v[1]]
                        };
                        let p = v.map(|i| mesh.positions[i as usize]);
                        let span = |i: usize, j: usize| {
                            let e = sub(p[i], p[j]);
                            dot(e, e)
                        };
                        let tris = if span(0, 2) <= span(1, 3) {
                            [[v[0], v[1], v[2]], [v[0], v[2], v[3]]]
                        } else {
                            [[v[0], v[1], v[3]], [v[1], v[2], v[3]]]
                        };
                        for t in tris {
                            if t[0] != t[1] && t[1] != t[2] && t[0] != t[2] {
                                mesh.indices.extend(t);
                            }
                        }
                    }
                }
            }
        }
        mesh
    }
}

/// A distance in steps, held to a byte.
fn quantize(steps: f32) -> i8 {
    let r = floor(steps + 0.5) as i32;
    r.clamp(-MOST, MOST) as i8
}

/// Sample `s`'s chunk and index within it.
fn split(s: [i32; 3]) -> (ChunkKey, usize) {
    let n = CHUNK as i32;
    let key = s.map(|v| v.div_euclid(n));
    let l = s.map(|v| v.rem_euclid(n) as usize);
    (key, (l[2] * CHUNK + l[1]) * CHUNK + l[0])
}

/// Index `i` of chunk `key`'s samples as a sample.
fn join(key: ChunkKey, i: usize) -> [i32; 3] {
    let n = CHUNK as i32;
    let l = [i % CHUNK, (i / CHUNK) % CHUNK, i / (CHUNK * CHUNK)];
    core::array::from_fn(|k| key[k] * n + l[k] as i32)
}

fn sub(a: [f32; 3], b: [f32; 3]) -> [f32; 3] {
    [a[0] - b[0], a[1] - b[1], a[2] - b[2]]
}

fn dot(a: [f32; 3], b: [f32; 3]) -> f32 {
    a[0] * b[0] + a[1] * b[1] + a[2] * b[2]
}

/// The samples a chunk's mesh reads: from two before its first to two past
/// its last along each axis, in metres, and their materials; of a level of
/// detail, every `stride`th.
#[derive(Debug, Clone, PartialEq)]
struct Block {
    /// Cells along a side.
    n: usize,
    distance: Vec<f32>,
    material: Vec<u8>,
}

impl Block {
    /// Samples along a side: the chunk's, two before and three after.
    fn side(&self) -> usize {
        self.n + 5
    }

    /// The cells whose vertices its mesh may have: one before its first
    /// sample's to its last's, a side.
    fn cells(&self) -> usize {
        let side = self.n + 2;
        side * side * side
    }

    /// The samples from `lo` (in samples), every `stride`th, `n` cells a
    /// side and two about them.
    fn read(field: &VoxelField, lo: [i32; 3], stride: i32, n: usize) -> Block {
        let side = n + 5;
        let base = lo.map(|v| v - 2 * stride);
        let mut distance = Vec::with_capacity(side * side * side);
        let mut material = Vec::with_capacity(side * side * side);
        let metres = |d: i8| f32::from(d) / STEPS * field.cell;
        for z in 0..side as i32 {
            for y in 0..side as i32 {
                if stride > 1 {
                    // Every `stride`th: the chunk each is in looked up
                    // again only where it changes.
                    let mut held: Option<(ChunkKey, Option<&Chunk>)> = None;
                    for x in 0..side as i32 {
                        let s = [
                            base[0] + x * stride,
                            base[1] + y * stride,
                            base[2] + z * stride,
                        ];
                        let (k, i) = split(s);
                        let chunk = match held {
                            Some((was, c)) if was == k => c,
                            _ => {
                                let c = field.chunks.get(&k);
                                held = Some((k, c));
                                c
                            }
                        };
                        match chunk {
                            Some(c) => {
                                distance.push(metres(c.distance[i]));
                                material.push(c.material[i]);
                            }
                            None => {
                                distance.push(metres(field.ground_steps(s)));
                                material.push(field.ground_material);
                            }
                        }
                    }
                    continue;
                }
                // A run along `x` read from each chunk it crosses at once.
                let n = CHUNK as i32;
                let mut x = 0;
                while x < side as i32 {
                    let s = [base[0] + x, base[1] + y, base[2] + z];
                    let (k, i) = split(s);
                    let run = (CHUNK as i32 - s[0].rem_euclid(n)).min(side as i32 - x) as usize;
                    match field.chunks.get(&k) {
                        Some(c) => {
                            distance.extend(c.distance[i..i + run].iter().map(|&d| metres(d)));
                            material.extend_from_slice(&c.material[i..i + run]);
                        }
                        None => {
                            let d = metres(field.ground_steps(s));
                            distance.extend(core::iter::repeat_n(d, run));
                            material.extend(core::iter::repeat_n(field.ground_material, run));
                        }
                    }
                    x += run as i32;
                }
            }
        }
        Block {
            n,
            distance,
            material,
        }
    }

    /// The index of local sample `s` (from -2 to `n + 2`).
    fn index(&self, s: [i32; 3]) -> usize {
        let side = self.side();
        let l = s.map(|v| (v + 2) as usize);
        (l[2] * side + l[1]) * side + l[0]
    }

    fn d(&self, s: [i32; 3]) -> f32 {
        self.distance[self.index(s)]
    }

    /// The field's gradient at sample `s`, per sample: along each axis by
    /// central differences where both neighbours lie on its side of the
    /// surface, else by the one-sided difference toward the neighbour that
    /// does, so a sample beside an edge or a corner reads the side it is
    /// on, not a blend of the faces about it.
    fn gradient(&self, s: [i32; 3]) -> [f32; 3] {
        let d = self.d(s);
        let solid = d < 0.0;
        core::array::from_fn(|a| {
            let (mut p, mut m) = (s, s);
            p[a] += 1;
            m[a] -= 1;
            let (dp, dm) = (self.d(p), self.d(m));
            match ((dp < 0.0) == solid, (dm < 0.0) == solid) {
                (true, false) => dp - d,
                (false, true) => d - dm,
                _ => (dp - dm) * 0.5,
            }
        })
    }

    /// The index of local cell `c` (from -1 to `n`).
    fn cell_index(&self, c: [i32; 3]) -> usize {
        let side = self.n + 2;
        let l = c.map(|v| (v + 1) as usize);
        (l[2] * side + l[1]) * side + l[0]
    }

    /// Cell `c`'s vertex added to `mesh`: where the planes of the surface's
    /// crossings of its edges meet nearest their mean (each crossing's
    /// plane through it, across the field's gradient there), held within
    /// the cell; its normal their normals' mean, its material the most of
    /// its solid corners'.
    fn vertex(&self, c: [i32; 3], origin: [i32; 3], cell: f32, mesh: &mut VoxelMesh) -> u32 {
        // The normal equations of the crossings' planes, in the cell's own
        // units from its least corner, and their mean.
        let mut ata = [0.0f32; 6];
        let mut atb = [0.0f32; 3];
        let mut mass = [0.0f32; 3];
        let mut normal = [0.0f32; 3];
        let mut count = 0.0f32;
        let corner = |k: usize| {
            [
                c[0] + (k & 1) as i32,
                c[1] + ((k >> 1) & 1) as i32,
                c[2] + (k >> 2) as i32,
            ]
        };
        let ds: [f32; 8] = core::array::from_fn(|k| self.d(corner(k)));
        // Each corner's gradient, worked out the first time it is wanted.
        let mut grads = [None::<[f32; 3]>; 8];
        let mut grad = |k: usize| *grads[k].get_or_insert_with(|| self.gradient(corner(k)));
        for k in 0..8 {
            for a in 0..3 {
                if (k >> a) & 1 != 0 {
                    continue;
                }
                let k1 = k | 1 << a;
                let (s0, d0, d1) = (corner(k), ds[k], ds[k1]);
                if (d0 < 0.0) == (d1 < 0.0) {
                    continue;
                }
                // Of a distance field the gradient is of unit length; where
                // an end's is not, its distance is to a face across a
                // ridge, not the one the edge crosses. Where one end's is
                // nearer unit length, the crossing is where its plane
                // meets the edge, and the normal its; else between them.
                let (g0, g1) = (grad(k), grad(k1));
                let off = |g: [f32; 3]| (sqrt(dot(g, g)) / cell - 1.0).abs();
                let (o0, o1) = (off(g0), off(g1));
                let along = |d: f32, g: [f32; 3], toward: f32| {
                    let ga = g[a] * toward;
                    (ga < -0.5 * cell).then(|| (d / -ga).clamp(0.0, 1.0))
                };
                let linear = d0 / (d0 - d1);
                let (t, g) = if (o0 - o1).abs() < 0.05 {
                    (
                        linear,
                        core::array::from_fn(|i| g0[i] + (g1[i] - g0[i]) * linear),
                    )
                } else if o0 < o1 {
                    // From s0, toward s1: its distance falls by -g·e per sample.
                    match along(d0.abs(), g0.map(|v| v * d0.signum()), 1.0) {
                        Some(t) => (t, g0),
                        None => (linear, g0),
                    }
                } else {
                    match along(d1.abs(), g1.map(|v| v * d1.signum()), -1.0) {
                        Some(t) => (1.0 - t, g1),
                        None => (linear, g1),
                    }
                };
                let mut p = [0.0f32; 3];
                for i in 0..3 {
                    p[i] = (s0[i] - c[i]) as f32;
                }
                p[a] += t;
                let len = sqrt(dot(g, g));
                if len <= 0.0 {
                    continue;
                }
                let n = g.map(|v| v / len);
                let b = dot(n, p);
                ata[0] += n[0] * n[0];
                ata[1] += n[0] * n[1];
                ata[2] += n[0] * n[2];
                ata[3] += n[1] * n[1];
                ata[4] += n[1] * n[2];
                ata[5] += n[2] * n[2];
                for i in 0..3 {
                    atb[i] += n[i] * b;
                    mass[i] += p[i];
                    normal[i] += n[i];
                }
                count += 1.0;
            }
        }
        let mut x = [0.5f32; 3];
        if count > 0.0 {
            mass = mass.map(|v| v / count);
            x = solve(ata, atb, mass);
        }
        let at = mesh.positions.len() as u32;
        mesh.positions.push(core::array::from_fn(|i| {
            (origin[i] + c[i]) as f32 * cell + x[i].clamp(0.0, 1.0) * cell
        }));
        let len = sqrt(dot(normal, normal));
        mesh.normals.push(if len > 0.0 {
            normal.map(|v| v / len)
        } else {
            [0.0, 1.0, 0.0]
        });
        // The material most of its solid corners are of; the least such.
        let ms: [u8; 8] = core::array::from_fn(|k| self.material[self.index(corner(k))]);
        let mut best = (0u32, u8::MAX);
        for k in 0..8 {
            if ds[k] >= 0.0 {
                continue;
            }
            let m = ms[k];
            let n = (0..8).filter(|&j| ds[j] < 0.0 && ms[j] == m).count() as u32;
            if n > best.0 || (n == best.0 && m < best.1) {
                best = (n, m);
            }
        }
        mesh.materials.push(if best.0 > 0 { best.1 } else { 0 });
        at
    }
}

/// The point nearest `mass` of those that best meet the planes whose
/// normal equations are `ata` (its upper triangle, `xx xy xz yy yz zz`) and
/// `atb`: a little of the distance from `mass` weighed in, so a cell of
/// one plane, or of planes along one line, keeps its vertex at the mean.
fn solve(ata: [f32; 6], atb: [f32; 3], mass: [f32; 3]) -> [f32; 3] {
    const PULL: f32 = 0.05;
    let [xx, xy, xz, yy, yz, zz] = ata;
    // About the mean: (AᵀA + kI) y = Aᵀb - AᵀA m.
    let am = [
        xx * mass[0] + xy * mass[1] + xz * mass[2],
        xy * mass[0] + yy * mass[1] + yz * mass[2],
        xz * mass[0] + yz * mass[1] + zz * mass[2],
    ];
    let r = [atb[0] - am[0], atb[1] - am[1], atb[2] - am[2]];
    let m = [
        [xx + PULL, xy, xz],
        [xy, yy + PULL, yz],
        [xz, yz, zz + PULL],
    ];
    let det = m[0][0] * (m[1][1] * m[2][2] - m[1][2] * m[2][1])
        - m[0][1] * (m[1][0] * m[2][2] - m[1][2] * m[2][0])
        + m[0][2] * (m[1][0] * m[2][1] - m[1][1] * m[2][0]);
    if det.abs() < 1e-12 {
        return mass;
    }
    let col = |k: usize| -> [[f32; 3]; 3] {
        let mut c = m;
        for (row, v) in c.iter_mut().zip(r) {
            row[k] = v;
        }
        c
    };
    let d3 = |c: [[f32; 3]; 3]| {
        c[0][0] * (c[1][1] * c[2][2] - c[1][2] * c[2][1])
            - c[0][1] * (c[1][0] * c[2][2] - c[1][2] * c[2][0])
            + c[0][2] * (c[1][0] * c[2][1] - c[1][1] * c[2][0])
    };
    core::array::from_fn(|k| mass[k] + d3(col(k)) / det)
}

mod lod;

pub use lod::{LEVELS, LodChunk};

#[cfg(test)]
mod tests;
