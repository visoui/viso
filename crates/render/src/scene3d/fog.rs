//! Fog volumes: boxes of thicker air the light shafts' march passes
//! through, mist or smoke.

use viso_gpu::scene::FOG_VOLUMES;

use super::{Vec3, Wind};

/// How fast smoke rises, in world units a second.
const RISE: f64 = 0.25;

/// A box of thicker air: it takes the light passing through it and
/// scatters the sun, the sky and the point and spot lights in its color.
/// Drawn by the light shafts' march: with [`Post::shafts`] off it shows
/// nothing, and the shafts' strength scales the light it scatters too.
///
/// [`Post::shafts`]: super::Post::shafts
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct FogVolume {
    /// The centre of its box.
    pub centre: Vec3,
    /// Its box's half size along each axis.
    pub half: Vec3,
    /// How much of the light it takes per world unit at its thickest.
    pub density: f32,
    /// The share of its half size over which it thins out toward its
    /// box's faces, `0.0` (a hard box) to `1.0` (a soft blob).
    pub edge: f32,
    /// The linear color it scatters the light in, `0.0` to `1.0` each.
    pub color: [f32; 3],
    /// How much a drifting noise breaks it up, `0.0` (even) to `1.0`
    /// (in wisps).
    pub noise: f32,
    /// The noise's features' size, in world units.
    pub noise_size: f32,
}

impl FogVolume {
    /// A soft bank of white mist.
    pub fn mist(centre: Vec3, half: Vec3) -> FogVolume {
        FogVolume {
            centre,
            half,
            density: 0.25,
            edge: 0.6,
            color: [0.9, 0.9, 0.9],
            noise: 0.0,
            noise_size: 2.0,
        }
    }

    /// Gray smoke in wisps, drifting with the wind and rising.
    pub fn smoke(centre: Vec3, half: Vec3) -> FogVolume {
        FogVolume {
            density: 1.2,
            edge: 0.5,
            color: [0.4, 0.4, 0.42],
            noise: 0.9,
            noise_size: 0.8,
            ..FogVolume::mist(centre, half)
        }
    }
}

/// The first [`FOG_VOLUMES`] of `volumes` as the light shafts' block holds
/// them, their noise drifted by `wind` to its time, and how many.
pub(crate) fn volume_rows(
    volumes: &[FogVolume],
    wind: &Wind,
) -> (usize, [[f32; 4]; 4 * FOG_VOLUMES]) {
    let mut rows = [[0.0f32; 4]; 4 * FOG_VOLUMES];
    let len = wind.direction[0].hypot(wind.direction[1]);
    let speed = f64::from(wind.gust_speed.max(0.0) * wind.strength.max(0.0));
    let along = if len > 0.0 {
        [wind.direction[0] / len, wind.direction[1] / len]
    } else {
        [0.0; 2]
    };
    let drift = [
        f64::from(along[0]) * speed * wind.time,
        RISE * wind.time,
        f64::from(along[1]) * speed * wind.time,
    ];
    let mut n = 0;
    for v in volumes.iter().filter(|v| v.density > 0.0).take(FOG_VOLUMES) {
        let size = f64::from(v.noise_size.max(1e-3));
        // The noise read where it was before it drifted, in its lattice's
        // units modulo the 256 it repeats over.
        let back = drift.map(|d| (-d / size).rem_euclid(256.0) as f32);
        let half = [v.half.x, v.half.y, v.half.z].map(|h| h.max(1e-3));
        rows[n * 4] = [v.centre.x, v.centre.y, v.centre.z, v.density];
        rows[n * 4 + 1] = [half[0], half[1], half[2], v.edge.clamp(0.0, 1.0)];
        rows[n * 4 + 2] = [
            v.color[0].clamp(0.0, 1.0),
            v.color[1].clamp(0.0, 1.0),
            v.color[2].clamp(0.0, 1.0),
            v.noise.clamp(0.0, 1.0),
        ];
        rows[n * 4 + 3] = [(1.0 / size) as f32, back[0], back[1], back[2]];
        n += 1;
    }
    (n, rows)
}
