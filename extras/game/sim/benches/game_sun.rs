//! A fixed sun's lightmaps: the bake of a terrain of the most cells a side
//! (256) as one tile and cut into 32-metre cells, without and with a sun,
//! and the shadows of static boxes laid on its tiles when a level loads,
//! beside the sky occlusion the same boxes take.
//!
//! Run release (`cargo bench -p viso-game --bench game_sun`).

use std::hint::black_box;
use std::time::{Duration, Instant};

use viso_game::level::{Bounds, HeightTile};

const SIDE: u32 = 257;
const SPACING: f32 = 1.0;
const RELIEF: f32 = 20.0;
const TOWARD: [f32; 3] = [-0.6, 0.5, 0.3];

/// Rolling hills up to `RELIEF` metres.
fn field() -> Vec<f32> {
    (0..SIDE * SIDE)
        .map(|k| {
            let (x, z) = ((k % SIDE) as f32, (k / SIDE) as f32);
            let h = (x * 0.05).sin() * (z * 0.04).cos() + 0.5 * (x * 0.13 + z * 0.07).sin();
            (h * 0.5 + 0.75) * RELIEF * 0.5
        })
        .collect()
}

/// `n` boxes of a few metres, scattered over the field.
fn boxes(n: u32, heights: &[f32]) -> Vec<Bounds> {
    (0..n)
        .map(|k| {
            let x = (k.wrapping_mul(2_654_435_761) % (SIDE - 9)) as f32 + 4.0;
            let z = (k.wrapping_mul(40_503).wrapping_add(17) % (SIDE - 9)) as f32 + 4.0;
            let ground = heights[(z as u32 * SIDE + x as u32) as usize];
            let (half, tall) = (1.0 + (k % 3) as f32, 3.0 + (k % 5) as f32 * 2.0);
            Bounds {
                min: [x - half, ground, z - half],
                max: [x + half, ground + tall, z + half],
            }
        })
        .collect()
}

/// The ranges of samples of each `cell`-metre cell, neighbours sharing their
/// edge samples.
fn cells(cell: u32) -> Vec<(core::ops::Range<u32>, core::ops::Range<u32>)> {
    let n = (SIDE - 1) / cell;
    let span = |c: u32| c * cell..(c + 1) * cell + 1;
    (0..n * n).map(|c| (span(c % n), span(c / n))).collect()
}

fn bake(
    heights: &[f32],
    parts: &[(core::ops::Range<u32>, core::ops::Range<u32>)],
    sun: bool,
) -> Vec<HeightTile> {
    parts
        .iter()
        .map(|(cols, rows)| {
            HeightTile::of_field_lit(
                heights,
                SIDE,
                SPACING,
                [0.0, 0.0],
                cols.clone(),
                rows.clone(),
                RELIEF,
                sun.then_some(TOWARD),
            )
        })
        .collect()
}

/// The least of a few runs of `f`.
fn best<T>(runs: u32, mut f: impl FnMut() -> T) -> Duration {
    (0..runs)
        .map(|_| {
            let at = Instant::now();
            black_box(f());
            at.elapsed()
        })
        .min()
        .unwrap_or_default()
}

fn ms(d: Duration) -> f64 {
    d.as_secs_f64() * 1e3
}

fn main() {
    let heights = field();
    let whole = vec![(0..SIDE, 0..SIDE)];
    let cut = cells(32);
    println!("terrain {SIDE}×{SIDE} samples, {SPACING} m apart; best of 5, ms");
    for (label, parts) in [("one tile", &whole), ("64 cells of 32 m", &cut)] {
        let plain = best(5, || bake(&heights, parts, false));
        let lit = best(5, || bake(&heights, parts, true));
        println!(
            "  bake, {label:<18} without a sun {:>8.2}   with {:>8.2}   the sun {:>8.2}",
            ms(plain),
            ms(lit),
            ms(lit.saturating_sub(plain)),
        );
    }
    let tiles = bake(&heights, &cut, true);
    for n in [0u32, 100, 1000, 4000] {
        let occluders = boxes(n, &heights);
        let sky = best(5, || {
            tiles
                .iter()
                .map(|t| t.occlusion_by(&occluders))
                .collect::<Vec<_>>()
        });
        let sun = best(5, || {
            tiles
                .iter()
                .map(|t| t.sun_by(&occluders))
                .collect::<Vec<_>>()
        });
        println!(
            "  load, 64 cells, {n:>4} boxes   sky occlusion {:>8.2}   sun shadows {:>8.2}",
            ms(sky),
            ms(sun),
        );
    }
}
