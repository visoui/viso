//! A splat cloud's shadow casters: its splats, then merged cell by cell
//! into levels each coarser than the one before, so a shadow tile whose
//! texels are wide casts a level of as many splats as it can tell apart,
//! not every splat. Each merged splat keeps its cell's mean, spread and the
//! cover its splats give together: a cell its splats fill grows to fill it
//! so its neighbours leave no gaps between them. Each level's splats are
//! in the order of their cells along a Morton curve, in chunks a few
//! thousand long with their bounds, so a tile draws only the chunks that
//! reach it.

use viso_gpu::scene::{SPLAT_LEAST_CAST, SceneInstance};

/// A level: the size of the cells it merged, in the cloud's units (zero
/// for none merged), and its chunks.
#[derive(Debug, Clone, PartialEq)]
pub(crate) struct Level {
    pub cell: f32,
    pub chunks: Vec<Chunk>,
}

/// A run of a level's splats, `first..first + count` of the casters', and
/// the box their reach fills in the cloud.
#[derive(Debug, Clone, Copy, PartialEq)]
pub(crate) struct Chunk {
    pub first: u32,
    pub count: u32,
    pub centre: [f32; 3],
    pub half: [f32; 3],
}

/// The most splats a chunk holds.
const CHUNK: usize = 2048;

/// A level coarser than the one kept before it is kept where it has at
/// most this share of its splats.
const THINNER: f32 = 0.6;

/// No level coarser than one of so few splats.
const FEWEST: usize = 256;

/// The most levels.
const MOST_LEVELS: usize = 12;

/// How much a merged splat may grow to spend the cover its cell's splats
/// give past its own: its spread's area at most this many times its
/// splats'.
const MOST_GROWTH: f32 = 3.0;

/// `splats`' casters: each level's splats one after another, and the
/// levels, the splats themselves first. Splats too faint to cast are left
/// out; `None` where none is left.
pub(crate) fn casters(splats: &[SceneInstance]) -> Option<(Vec<SceneInstance>, Vec<Level>)> {
    let faint = |s: &&SceneInstance| s.rows[0][3] >= SPLAT_LEAST_CAST;
    let mut widths: Vec<f32> = splats.iter().filter(faint).map(widest).collect();
    if widths.is_empty() {
        return None;
    }
    // The finest cells twice the typical splat's widest deviation, each
    // level's twice the one's before: a cell's key at a level its key at
    // the one before shifted down by three, so the splats sorted once by
    // their finest cells' keys are in order at every level.
    let mid = widths.len() / 2;
    let typical = *widths.select_nth_unstable_by(mid, f32::total_cmp).1;
    let finest = (2.0 * typical).max(1e-6);
    let mut lo = [f32::MAX; 3];
    for s in splats.iter().filter(faint) {
        for k in 0..3 {
            lo[k] = lo[k].min(s.rows[0][k]);
        }
    }
    let mut keys: Vec<(u64, u32)> = splats
        .iter()
        .enumerate()
        .filter(|(_, s)| faint(s))
        .map(|(i, s)| {
            let at = |k: usize| (((s.rows[0][k] - lo[k]) / finest) as u64).min((1 << 21) - 1);
            (morton(at(0), at(1), at(2)), i as u32)
        })
        .collect();
    keys.sort_unstable();
    let mut all: Vec<SceneInstance> = keys.iter().map(|&(_, i)| splats[i as usize]).collect();
    let mut levels = vec![Level {
        cell: 0.0,
        chunks: chunks(&all, 0),
    }];
    let (mut cell, mut kept) = (finest, all.len());
    let mut level = merge(keys.iter().map(|k| k.0).zip(all.iter().copied()), 0);
    // A key's 63 bits, three a level: past 21 levels, one cell.
    for _ in 0..21 {
        if level.len() as f32 <= kept as f32 * THINNER {
            kept = level.len();
            let first = all.len() as u32;
            all.extend(level.iter().map(|k| k.1));
            levels.push(Level {
                cell,
                chunks: chunks(&all[first as usize..], first),
            });
        }
        if level.len() <= FEWEST || levels.len() == MOST_LEVELS {
            break;
        }
        cell *= 2.0;
        level = merge(level.into_iter(), 3);
    }
    Some((all, levels))
}

/// Its widest deviation along an axis.
fn widest(s: &SceneInstance) -> f32 {
    let [_, r1, r2] = s.rows;
    r1[0].max(r1[3]).max(r2[1]).max(0.0).sqrt()
}

/// Its covariance, `xx xy xz yy yz zz`.
fn covariance(s: &SceneInstance) -> [f32; 6] {
    let [_, r1, r2] = s.rows;
    [r1[0], r1[1], r1[2], r1[3], r2[0], r2[1]]
}

/// The area a covariance spreads over seen from any side, alike for
/// alike shapes: the root of the sum of its eigenvalues' pairwise
/// products.
fn area(c: [f32; 6]) -> f32 {
    let [xx, xy, xz, yy, yz, zz] = c;
    (xx * yy + xx * zz + yy * zz - xy * xy - xz * xz - yz * yz)
        .max(0.0)
        .sqrt()
}

/// `level`, keyed splats in their keys' order, merged by their keys
/// shifted down by `shift`: each run of one key one splat, its own where
/// it is alone; keyed by the shifted key, in the same order.
fn merge(
    level: impl Iterator<Item = (u64, SceneInstance)>,
    shift: u32,
) -> Vec<(u64, SceneInstance)> {
    let mut out: Vec<(u64, SceneInstance)> = Vec::new();
    let mut run: Vec<SceneInstance> = Vec::new();
    let mut key = u64::MAX;
    let flush = |key: u64, run: &mut Vec<SceneInstance>, out: &mut Vec<_>| {
        match run.len() {
            0 => {}
            1 => out.push((key, run[0])),
            _ => out.extend(merged(run.iter()).map(|s| (key, s))),
        }
        run.clear();
    };
    for (k, s) in level {
        let k = k >> shift;
        if k != key {
            flush(key, &mut run, &mut out);
            key = k;
        }
        run.push(s);
    }
    flush(key, &mut run, &mut out);
    out
}

/// One splat standing for `group`: weighed by their cover, its centre
/// their mean, its covariance theirs about it, its color their mean, its
/// opacity the cover they give over its area; grown up to
/// [`MOST_GROWTH`] where they give more than it can hold.
fn merged<'a>(group: impl Iterator<Item = &'a SceneInstance> + Clone) -> Option<SceneInstance> {
    let mut weight = 0.0f32;
    let mut mean = [0.0f32; 3];
    let mut color = [0.0f32; 3];
    for s in group.clone() {
        let w = s.rows[0][3] * area(covariance(s)).max(1e-12);
        weight += w;
        for k in 0..3 {
            mean[k] += w * s.rows[0][k];
            color[k] += w * s.color[k];
        }
    }
    if weight <= 0.0 {
        return None;
    }
    mean = mean.map(|m| m / weight);
    color = color.map(|c| c / weight);
    let mut cov = [0.0f32; 6];
    for s in group {
        let w = s.rows[0][3] * area(covariance(s)).max(1e-12) / weight;
        let c = covariance(s);
        let d: [f32; 3] = core::array::from_fn(|k| s.rows[0][k] - mean[k]);
        let outer = [
            d[0] * d[0],
            d[0] * d[1],
            d[0] * d[2],
            d[1] * d[1],
            d[1] * d[2],
            d[2] * d[2],
        ];
        for k in 0..6 {
            cov[k] += w * (c[k] + outer[k]);
        }
    }
    let own = area(cov).max(1e-12);
    let cover = weight / own;
    let growth = cover.clamp(1.0, MOST_GROWTH);
    cov = cov.map(|c| c * growth);
    let opacity = (cover / growth).min(1.0);
    Some(SceneInstance {
        rows: [
            [mean[0], mean[1], mean[2], opacity],
            [cov[0], cov[1], cov[2], cov[3]],
            [cov[4], cov[5], 0.0, 0.0],
        ],
        color: [color[0], color[1], color[2], 1.0],
        motion: [0.0; 4],
    })
}

/// The Morton code of a cell: its coordinates' bits interleaved.
fn morton(x: u64, y: u64, z: u64) -> u64 {
    let spread = |mut v: u64| {
        v &= 0x1f_ffff;
        v = (v | v << 32) & 0x1f_0000_0000_ffff;
        v = (v | v << 16) & 0x1f_0000_ff00_00ff;
        v = (v | v << 8) & 0x100f_00f0_0f00_f00f;
        v = (v | v << 4) & 0x10c3_0c30_c30c_30c3;
        (v | v << 2) & 0x1249_2492_4924_9249
    };
    spread(x) | spread(y) << 1 | spread(z) << 2
}

/// `level`'s chunks, its first splat `first` of the casters'.
fn chunks(level: &[SceneInstance], first: u32) -> Vec<Chunk> {
    level
        .chunks(CHUNK)
        .enumerate()
        .map(|(k, run)| {
            let (mut lo, mut hi) = ([f32::MAX; 3], [f32::MIN; 3]);
            for s in run {
                let c = covariance(s);
                let spread = [c[0], c[3], c[5]];
                for i in 0..3 {
                    let reach = 3.0 * spread[i].max(0.0).sqrt();
                    lo[i] = lo[i].min(s.rows[0][i] - reach);
                    hi[i] = hi[i].max(s.rows[0][i] + reach);
                }
            }
            Chunk {
                first: first + (k * CHUNK) as u32,
                count: run.len() as u32,
                centre: core::array::from_fn(|i| (lo[i] + hi[i]) * 0.5),
                half: core::array::from_fn(|i| (hi[i] - lo[i]) * 0.5),
            }
        })
        .collect()
}

#[cfg(test)]
mod tests;
