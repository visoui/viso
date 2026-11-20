//! Levels of detail about an eye: a chunk of level `l` spans `2^l` chunks
//! a side and meshes every `2^l`th sample. A chunk is split into the eight
//! of the level below while it lies within `reach·2^(l-1)` of the eye, so
//! the chunks drawn cover the field near it finely and further out ever
//! more coarsely, and two that touch are a level apart at most.

use alloc::collections::BTreeSet;
use alloc::vec::Vec;

use super::{CHUNK, ChunkKey, VoxelField, floor};

/// The levels of detail a field is meshed at: 0 to `LEVELS - 1`.
pub const LEVELS: u8 = 4;

/// A chunk of a level of detail: its level, its key in chunks of that
/// level, and its 27 neighbours' levels against its own (-1 finer, 0 the
/// same, 1 coarser; `x` fastest, from -1 to 1 each way, itself at 13).
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct LodChunk {
    pub level: u8,
    pub key: ChunkKey,
    pub around: [i8; 27],
}

impl LodChunk {
    /// Whether its mesh may read the samples of level-0 chunk `key`: those
    /// it covers and two about them, or two of the next level's where a
    /// neighbour is of it.
    pub fn reads(&self, key: ChunkKey) -> bool {
        let n = CHUNK as i32;
        let stride = 1i32 << self.level;
        let pad = if self.around.iter().any(|&r| r > 0) {
            4 * stride
        } else {
            2 * stride
        };
        (0..3).all(|i| {
            let lo = self.key[i] * n * stride;
            key[i] * n + n > lo - pad && key[i] * n <= lo + n * stride + pad
        })
    }
}

/// The layout of the levels about an eye.
struct Layout {
    /// The eye, at the middle of its level-0 chunk.
    eye: [f32; 3],
    /// A level-0 chunk's side, in metres.
    side: f32,
    /// How near a level-1 chunk is split, in metres.
    reach: f32,
}

impl Layout {
    /// How far chunk `key` of `level` lies from the eye, by its box.
    fn distance(&self, level: u8, key: ChunkKey) -> f32 {
        let side = self.side * (1u32 << level) as f32;
        let d: [f32; 3] = core::array::from_fn(|i| {
            let lo = key[i] as f32 * side;
            (lo - self.eye[i]).max(self.eye[i] - lo - side).max(0.0)
        });
        libm::sqrtf(d[0] * d[0] + d[1] * d[1] + d[2] * d[2])
    }

    /// Whether chunk `key` of `level` is drawn as the eight below it.
    fn split(&self, level: u8, key: ChunkKey) -> bool {
        level > 0 && self.distance(level, key) < self.reach * (1u32 << (level - 1)) as f32
    }

    /// The level of the chunk drawn where chunk `key` of `level` lies,
    /// against `level`: coarser where its parent is not split, finer where
    /// it is.
    fn against(&self, level: u8, key: ChunkKey) -> i8 {
        if level + 1 < LEVELS && !self.split(level + 1, key.map(|k| k.div_euclid(2))) {
            1
        } else if self.split(level, key) {
            -1
        } else {
            0
        }
    }
}

impl VoxelField {
    /// The chunks of every level of detail to draw from `eye` that the
    /// surface may cross, each with its neighbours' levels: level 0 within
    /// `reach` metres (at least four chunks), each level up twice as far,
    /// the coarsest out to twice its reach; the chunks edits made are drawn
    /// however far, at the coarsest level past it. In order.
    pub fn lod_chunks(&self, eye: [f32; 3], reach: f32) -> Vec<LodChunk> {
        let side = self.cell * CHUNK as f32;
        let layout = Layout {
            eye: eye.map(|v| (floor(v / side) + 0.5) * side),
            side,
            reach: reach.max(4.0 * side),
        };
        let top = LEVELS - 1;
        let top_side = side * (1u32 << top) as f32;
        // The held chunks, and grown a chunk each way: a chunk finer than a
        // neighbour meshes the faces they share, so beside a held chunk of
        // a coarser one it is drawn, though it holds no surface itself.
        let held: BTreeSet<ChunkKey> = self.chunks.keys().copied().collect();
        let mut grown: BTreeSet<ChunkKey> = BTreeSet::new();
        for k in &held {
            for dz in -1..=1 {
                for dy in -1..=1 {
                    for dx in -1..=1 {
                        grown.insert([k[0] + dx, k[1] + dy, k[2] + dz]);
                    }
                }
            }
        }
        // The ground's level-0 chunk rows: its plane's and the one below.
        let ground = self.ground.map(|g| floor(g / side) as i32);
        let may_cross = |level: u8, key: ChunkKey, held: &BTreeSet<ChunkKey>| {
            let span = 1i32 << level;
            let lo = key.map(|k| k * span);
            ground.is_some_and(|y| lo[1] <= y && y - 1 < lo[1] + span)
                || held
                    .range([lo[0], i32::MIN, i32::MIN]..=[lo[0] + span - 1, i32::MAX, i32::MAX])
                    .any(|k| (0..3).all(|i| (lo[i]..lo[i] + span).contains(&k[i])))
        };
        // The coarsest chunks: those the ground's rows hold out to twice
        // the coarsest reach, and those of the edits.
        let far = 2.0 * layout.reach * (1u32 << (top - 1)) as f32;
        let mut roots: BTreeSet<ChunkKey> = grown.iter().map(|k| k.map(|v| v >> top)).collect();
        if let Some(y) = ground {
            let (x0, x1) = (
                floor((layout.eye[0] - far) / top_side) as i32,
                floor((layout.eye[0] + far) / top_side) as i32,
            );
            let (z0, z1) = (
                floor((layout.eye[2] - far) / top_side) as i32,
                floor((layout.eye[2] + far) / top_side) as i32,
            );
            for cy in [(y - 1) >> top, y >> top] {
                for cz in z0..=z1 {
                    for cx in x0..=x1 {
                        if layout.distance(top, [cx, cy, cz]) <= far {
                            roots.insert([cx, cy, cz]);
                        }
                    }
                }
            }
        }
        let mut out = Vec::new();
        let mut stack: Vec<(u8, ChunkKey)> = roots.into_iter().rev().map(|k| (top, k)).collect();
        while let Some((level, key)) = stack.pop() {
            if !may_cross(level, key, &grown) {
                continue;
            }
            if layout.split(level, key) {
                for i in (0..8).rev() {
                    let child = core::array::from_fn(|a| key[a] * 2 + ((i >> a) & 1));
                    stack.push((level - 1, child));
                }
                continue;
            }
            let around = core::array::from_fn(|i| {
                let d = [i as i32 % 3 - 1, (i as i32 / 3) % 3 - 1, i as i32 / 9 - 1];
                if d == [0, 0, 0] {
                    return 0;
                }
                layout.against(level, core::array::from_fn(|a| key[a] + d[a]))
            });
            if around.iter().all(|&r| r <= 0) && !may_cross(level, key, &held) {
                continue;
            }
            out.push(LodChunk { level, key, around });
        }
        out
    }
}
