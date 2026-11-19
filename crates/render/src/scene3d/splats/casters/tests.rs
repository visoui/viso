use viso_gpu::scene::splat_instance;

use super::*;

/// A square of `side` metres of opaque disc-like splats on the ground, two
/// deviations apart.
fn ground(side: f32, deviation: f32) -> Vec<SceneInstance> {
    let n = (side / (2.0 * deviation)) as i32;
    (0..n * n)
        .map(|k| {
            let (i, j) = (k % n, k / n);
            splat_instance(
                [
                    (i as f32 + 0.5) * 2.0 * deviation,
                    0.0,
                    (j as f32 + 0.5) * 2.0 * deviation,
                ],
                [deviation, deviation * 0.1, deviation],
                [0.0, 0.0, 0.0, 1.0],
                [0.5, 0.5, 0.5, 1.0],
            )
        })
        .collect()
}

/// How much of the light down onto `x`, `z` `splats` stop.
fn cover(splats: &[SceneInstance], x: f32, z: f32) -> f32 {
    let mut through = 1.0f32;
    for s in splats {
        let [xx, _, xz, _, _, zz] = covariance(s);
        let det = xx * zz - xz * xz;
        if det <= 0.0 {
            continue;
        }
        let (dx, dz) = (x - s.rows[0][0], z - s.rows[0][2]);
        let q = (zz * dx * dx - 2.0 * xz * dx * dz + xx * dz * dz) / det;
        if q < 25.0 {
            through *= 1.0 - (s.rows[0][3] * (-0.5 * q).exp()).min(1.0);
        }
    }
    1.0 - through
}

#[test]
fn each_level_is_thinner_and_its_chunks_hold_it_in_turn() {
    let splats = ground(8.0, 0.02);
    let (all, levels) = casters(&splats).unwrap();
    assert!(levels.len() >= 4, "{} levels", levels.len());
    let mut next = 0;
    let mut had = usize::MAX;
    for l in &levels {
        let count: u32 = l.chunks.iter().map(|c| c.count).sum();
        assert!((count as f32) <= had as f32 * THINNER || had == usize::MAX);
        had = count as usize;
        for c in &l.chunks {
            assert_eq!(c.first, next);
            next += c.count;
            for s in &all[c.first as usize..(c.first + c.count) as usize] {
                for k in 0..3 {
                    assert!((s.rows[0][k] - c.centre[k]).abs() <= c.half[k] + 1e-4);
                }
            }
        }
    }
    assert_eq!(next as usize, all.len());
    assert!(had <= FEWEST, "the coarsest of {had}");
}

#[test]
fn every_level_covers_the_ground_its_splats_do_to_a_cell() {
    let splats = ground(4.0, 0.05);
    let (all, levels) = casters(&splats).unwrap();
    for l in &levels {
        let first = l.chunks[0].first as usize;
        let level = &all[first..first + l.chunks.iter().map(|c| c.count as usize).sum::<usize>()];
        let (mut inside, mut gaps) = (0, 0);
        // Within: a cell (or the splats' own spacing) from the edge on,
        // sampled through its cells.
        let step = (l.cell * 0.37).max(0.05);
        let edge = l.cell.max(0.1);
        let mut x = edge;
        while x < 4.0 - edge {
            let mut z = edge;
            while z < 4.0 - edge {
                inside += 1;
                if cover(level, x, z) < 0.75 {
                    gaps += 1;
                }
                z += step;
            }
            x += step;
        }
        assert!(
            gaps * 50 < inside,
            "{gaps} of {inside} open at cells of {}",
            l.cell
        );
        // Without: nothing two cells past the edge.
        for p in [-2.0 * l.cell - 0.1, 4.0 + 2.0 * l.cell + 0.1] {
            assert!(
                cover(level, p, 2.0) < 0.05,
                "{} at {p}",
                cover(level, p, 2.0)
            );
        }
    }
}

#[test]
fn faint_splats_cast_nothing() {
    let faint = splat_instance(
        [0.0; 3],
        [1.0; 3],
        [0.0, 0.0, 0.0, 1.0],
        [1.0, 1.0, 1.0, 0.01],
    );
    assert!(casters(&[faint]).is_none());
    let solid = splat_instance([1.0; 3], [1.0; 3], [0.0, 0.0, 0.0, 1.0], [1.0; 4]);
    let (all, levels) = casters(&[faint, solid]).unwrap();
    assert_eq!(all, vec![solid]);
    assert_eq!(levels.len(), 1);
}

#[test]
fn cells_follow_a_morton_curve() {
    assert_eq!(morton(0, 0, 0), 0);
    assert_eq!(morton(1, 0, 0), 1);
    assert_eq!(morton(0, 1, 0), 2);
    assert_eq!(morton(0, 0, 1), 4);
    assert_eq!(morton(3, 3, 3), 63);
    assert_eq!(morton((1 << 21) - 1, 0, 0), 0x1249_2492_4924_9249);
}
