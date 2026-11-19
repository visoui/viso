//! Culling on the GPU, entered for a frame that asks
//! ([`SceneFrame::gpu_cull`]) on a backend that dispatches and draws
//! indirectly (`viso_shader::kernel`):
//!
//! - a body bucket of at least [`GPU_CULL_ROWS`] rows is culled a row at a
//!   time: a kernel tests each row's sphere against the view's frustum,
//!   appends the rows it sees to a compacted buffer and counts them into an
//!   indirect draw's arguments;
//! - a mesh of at least [`CLUSTER_MESH_TRIANGLES`] triangles placed at most
//!   [`CLUSTER_ROWS`] times is culled a cluster at a time, each placement
//!   on its own: a kernel tests each cluster's sphere against the frustum and
//!   its normal cone against the eye, and appends the indices of those it
//!   keeps past the arguments, counted into the draw's index count.
//!
//! Any other draw is culled on the CPU.
//!
//! [`SceneFrame::gpu_cull`]: super::SceneFrame::gpu_cull

use viso_gpu::BufferId;
use viso_shader::kernel::{CLUSTER_TRIANGLES, CLUSTER_WORDS, JOB_BYTES};

/// The rows a bucket holds at least before it is culled on the GPU: below
/// it the pages' boxes cull it for less than a dispatch costs (the
/// `scene_gpu_cull` bench: a frame of 1024 slower on the GPU, of 4096 on a
/// par or faster).
pub const GPU_CULL_ROWS: u32 = 4096;

/// The triangles a mesh holds at least before it is cut into clusters:
/// below it a draw of the whole costs no more than a dispatch (the
/// `scene_gpu_cull` bench: a mesh of 4096 slower clustered, of 16 384 on a
/// par, of 65 536 faster).
pub const CLUSTER_MESH_TRIANGLES: usize = 65536;

/// The most placements of a clustered mesh in one draw culled by clusters,
/// each a job of its own; a draw placing it more is culled on the CPU.
pub const CLUSTER_ROWS: u32 = 4;

/// What a job culls.
#[derive(Debug, Clone, Copy)]
pub(super) enum Cull {
    /// A bucket's `rows` from row `from` of its source, kept from `first`
    /// in the slot's kept rows; its mesh's sphere in the mesh's space.
    Rows {
        rows: u32,
        first: u32,
        from: u32,
        sphere: [f32; 4],
    },
    /// One placement's clusters: the mesh's `clusters` in their buffer,
    /// placed by row `row` of the source, the indices kept from `out`
    /// words into the slot's index region; the cone test off for a mesh
    /// drawn from both sides.
    Clusters {
        mesh: BufferId,
        clusters: u32,
        row: u32,
        out: u32,
        cone: bool,
    },
}

/// One job: its rows' buffer (the slot's instances where `None`), what it
/// culls, and its mesh's index count.
#[derive(Debug, Clone, Copy)]
pub(super) struct CullJob {
    pub source: Option<BufferId>,
    pub cull: Cull,
    pub indices: u32,
}

impl CullJob {
    /// Its record, as the kernels read it: the frustum's `planes`, the
    /// `lag`, the `eye`, its arguments `args`, and where the slot's index
    /// region starts, `index_base` words in.
    pub(super) fn record(
        &self,
        planes: &[[f32; 4]; 6],
        lag: f32,
        eye: [f32; 3],
        args: u32,
        index_base: u32,
    ) -> [u8; JOB_BYTES] {
        let (sphere, counts, init) = match self.cull {
            Cull::Rows {
                rows,
                first,
                from,
                sphere,
            } => (
                sphere,
                [rows, first, args, from],
                [self.indices, 0, 0, 0, 0],
            ),
            Cull::Clusters {
                clusters,
                row,
                out,
                cone,
                ..
            } => {
                let at = index_base + out;
                (
                    [eye[0], eye[1], eye[2], if cone { 1.0 } else { 0.0 }],
                    [clusters, row, args, at],
                    [0, 1, at, 0, 0],
                )
            }
        };
        let mut out = [0u8; JOB_BYTES];
        let words = planes
            .iter()
            .flatten()
            .copied()
            .chain([lag, 0.0, 0.0, 0.0])
            .chain(sphere)
            .map(f32::to_bits)
            .chain(counts)
            .chain(init);
        for (at, w) in words.enumerate() {
            out[at * 4..at * 4 + 4].copy_from_slice(&w.to_le_bytes());
        }
        out
    }
}

/// A mesh cut into clusters: `count` records of [`CLUSTER_WORDS`] words,
/// then the clusters' indices one after another, all as the kernel reads
/// them.
pub(super) struct Clusters {
    pub words: Vec<u32>,
    pub count: u32,
}

/// `indices` over `positions` cut into clusters of up to
/// [`CLUSTER_TRIANGLES`] triangles near each other: the triangles ordered
/// along a Morton curve through their centres, each cluster's sphere about
/// its vertices and its cone about its triangles' normals.
///
/// A cluster's cone holds its axis and the sine of the widest angle a
/// normal makes with it; a cluster whose normals spread a right angle or
/// more keeps `1`, which no view culls.
pub(super) fn clusters(positions: &[[f32; 3]], indices: &[u32]) -> Clusters {
    let tris = indices.len() / 3;
    let at = |i: u32| positions.get(i as usize).copied().unwrap_or_default();
    let centre = |t: usize| {
        let [a, b, c] = [0, 1, 2].map(|k| at(indices[t * 3 + k]));
        core::array::from_fn::<f32, 3, _>(|k| (a[k] + b[k] + c[k]) / 3.0)
    };
    let (mut lo, mut hi) = ([f32::MAX; 3], [f32::MIN; 3]);
    for t in 0..tris {
        let c = centre(t);
        for k in 0..3 {
            lo[k] = lo[k].min(c[k]);
            hi[k] = hi[k].max(c[k]);
        }
    }
    let mut order: Vec<(u32, u32)> = (0..tris)
        .map(|t| {
            let c = centre(t);
            let q = core::array::from_fn::<u32, 3, _>(|k| {
                let span = (hi[k] - lo[k]).max(f32::MIN_POSITIVE);
                (((c[k] - lo[k]) / span) * 1023.0) as u32
            });
            (morton(q), t as u32)
        })
        .collect();
    order.sort_unstable();
    let count = tris.div_ceil(CLUSTER_TRIANGLES);
    let mut words = vec![0u32; count * CLUSTER_WORDS];
    words.reserve(tris * 3);
    for (k, run) in order.chunks(CLUSTER_TRIANGLES).enumerate() {
        let first = words.len() - count * CLUSTER_WORDS;
        let (mut lo, mut hi) = ([f32::MAX; 3], [f32::MIN; 3]);
        let mut normals = Vec::with_capacity(run.len());
        for &(_, t) in run {
            let t = t as usize;
            let tri = [0, 1, 2].map(|k| indices[t * 3 + k]);
            words.extend(tri);
            let [a, b, c] = tri.map(at);
            for p in [a, b, c] {
                for k in 0..3 {
                    lo[k] = lo[k].min(p[k]);
                    hi[k] = hi[k].max(p[k]);
                }
            }
            let n = cross(sub(b, a), sub(c, a));
            let len = dot(n, n).sqrt();
            if len > 1e-12 {
                normals.push(n.map(|v| v / len));
            }
        }
        let mid: [f32; 3] = core::array::from_fn(|k| (lo[k] + hi[k]) * 0.5);
        let radius = run
            .iter()
            .flat_map(|&(_, t)| (0..3).map(move |k| indices[t as usize * 3 + k]))
            .map(|i| {
                let d = sub(at(i), mid);
                dot(d, d)
            })
            .fold(0.0f32, f32::max)
            .sqrt();
        let sum = normals
            .iter()
            .fold([0.0f32; 3], |s, n| core::array::from_fn(|k| s[k] + n[k]));
        let len = dot(sum, sum).sqrt();
        let (axis, cutoff) = if len > 1e-6 {
            let axis = sum.map(|v| v / len);
            let cos = normals.iter().map(|n| dot(*n, axis)).fold(1.0f32, f32::min);
            // Rounding keeps the cone a hair wider than its normals.
            let cutoff = if cos <= 1e-3 {
                1.0
            } else {
                ((1.0 - cos * cos).max(0.0).sqrt() + 1e-3).min(1.0)
            };
            (axis, cutoff)
        } else {
            ([0.0, 0.0, 1.0], 1.0)
        };
        let record = &mut words[k * CLUSTER_WORDS..(k + 1) * CLUSTER_WORDS];
        let floats = [
            mid[0], mid[1], mid[2], radius, axis[0], axis[1], axis[2], cutoff,
        ];
        for (w, f) in record.iter_mut().zip(floats) {
            *w = f.to_bits();
        }
        record[8] = first as u32;
        record[9] = run.len() as u32;
    }
    Clusters {
        words,
        count: count as u32,
    }
}

/// The Morton code of a point quantized to ten bits an axis.
pub(super) fn morton(q: [u32; 3]) -> u32 {
    let spread = |mut v: u32| {
        v &= 0x3ff;
        v = (v | (v << 16)) & 0x0300_00ff;
        v = (v | (v << 8)) & 0x0300_f00f;
        v = (v | (v << 4)) & 0x030c_30c3;
        (v | (v << 2)) & 0x0924_9249
    };
    spread(q[0]) | (spread(q[1]) << 1) | (spread(q[2]) << 2)
}

fn sub(a: [f32; 3], b: [f32; 3]) -> [f32; 3] {
    [a[0] - b[0], a[1] - b[1], a[2] - b[2]]
}

fn dot(a: [f32; 3], b: [f32; 3]) -> f32 {
    a[0] * b[0] + a[1] * b[1] + a[2] * b[2]
}

fn cross(a: [f32; 3], b: [f32; 3]) -> [f32; 3] {
    [
        a[1] * b[2] - a[2] * b[1],
        a[2] * b[0] - a[0] * b[2],
        a[0] * b[1] - a[1] * b[0],
    ]
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A grid of `n × n` cells in the plane `y = 0`, facing up.
    fn grid(n: u32) -> (Vec<[f32; 3]>, Vec<u32>) {
        let positions = (0..=n)
            .flat_map(|z| (0..=n).map(move |x| [x as f32, 0.0, z as f32]))
            .collect();
        let at = |x: u32, z: u32| z * (n + 1) + x;
        let indices = (0..n)
            .flat_map(|z| (0..n).map(move |x| (x, z)))
            .flat_map(|(x, z)| {
                [
                    at(x, z),
                    at(x, z + 1),
                    at(x + 1, z),
                    at(x + 1, z),
                    at(x, z + 1),
                    at(x + 1, z + 1),
                ]
            })
            .collect();
        (positions, indices)
    }

    fn floats(words: &[u32]) -> Vec<f32> {
        words.iter().map(|w| f32::from_bits(*w)).collect()
    }

    #[test]
    fn every_triangle_lands_in_one_cluster_near_its_neighbours() {
        let (positions, indices) = grid(64);
        let c = clusters(&positions, &indices);
        let tris = indices.len() / 3;
        assert_eq!(c.count as usize, tris.div_ceil(CLUSTER_TRIANGLES));
        let head = c.count as usize * CLUSTER_WORDS;
        assert_eq!(c.words.len(), head + indices.len());
        let mut seen: Vec<[u32; 3]> = c.words[head..]
            .chunks(3)
            .map(|t| [t[0], t[1], t[2]])
            .collect();
        let mut all: Vec<[u32; 3]> = indices.chunks(3).map(|t| [t[0], t[1], t[2]]).collect();
        seen.sort_unstable();
        all.sort_unstable();
        assert_eq!(seen, all, "each triangle once, winding kept");
        for k in 0..c.count as usize {
            let r = &c.words[k * CLUSTER_WORDS..(k + 1) * CLUSTER_WORDS];
            let f = floats(r);
            let (first, n) = (r[8] as usize, r[9] as usize);
            assert!(n <= CLUSTER_TRIANGLES);
            for &i in &c.words[head + first..head + first + n * 3] {
                let p = positions[i as usize];
                let d = sub(p, [f[0], f[1], f[2]]);
                assert!(
                    dot(d, d).sqrt() <= f[3] + 1e-4,
                    "the sphere holds its vertices"
                );
            }
            // Sixty-four triangles of a grid along a Morton curve cover a
            // patch, not a strip: a sphere well short of the grid's side.
            assert!(f[3] < 12.0, "cluster {k}: radius {}", f[3]);
        }
    }

    #[test]
    fn a_flat_patch_cones_tight_about_its_normal_and_a_fold_does_not_cull() {
        let (positions, indices) = grid(8);
        let c = clusters(&positions, &indices);
        let f = floats(&c.words[..CLUSTER_WORDS]);
        assert!((f[5] - 1.0).abs() < 1e-5, "the grid faces up: {f:?}");
        assert!(f[7] < 0.01, "every normal on the axis");

        // Two triangles facing opposite ways: no view sees neither.
        let positions = [
            [0.0, 0.0, 0.0],
            [0.0, 0.0, 1.0],
            [1.0, 0.0, 0.0],
            [0.0, 0.0, 0.0],
            [1.0, 0.0, 0.0],
            [0.0, 0.0, 1.0],
        ];
        let c = clusters(&positions, &[0, 1, 2, 3, 4, 5]);
        assert_eq!(f32::from_bits(c.words[7]), 1.0);
    }

    #[test]
    fn a_cluster_job_starts_its_arguments_at_its_index_region() {
        let job = CullJob {
            source: None,
            cull: Cull::Clusters {
                mesh: BufferId::new(0),
                clusters: 9,
                row: 2,
                out: 300,
                cone: true,
            },
            indices: 1536,
        };
        let r = job.record(&[[0.0; 4]; 6], 0.5, [1.0, 2.0, 3.0], 4, 80);
        let word = |k: usize| u32::from_le_bytes(r[k * 4..k * 4 + 4].try_into().unwrap());
        assert_eq!(f32::from_bits(word(24)), 0.5);
        assert_eq!(f32::from_bits(word(28)), 1.0);
        assert_eq!(f32::from_bits(word(31)), 1.0, "the cone test on");
        assert_eq!([word(32), word(33), word(34), word(35)], [9, 2, 4, 380]);
        // No indices yet, one instance, from the job's first index word.
        assert_eq!(
            [word(36), word(37), word(38), word(39), word(40)],
            [0, 1, 380, 0, 0]
        );
    }
}
