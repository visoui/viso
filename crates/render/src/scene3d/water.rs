//! Water: a level surface moved by a swell of Gerstner waves and turned by
//! the wind's ripples, drawn over a ring mesh about the camera that reaches
//! the horizon; its color what it lets through of what lies under it, by
//! the depth the view passes through, and the light it mirrors and
//! scatters; foam where it shoals and where its crests fold.

use core::f32::consts::TAU;
use core::f64::consts::TAU as TAU64;

use viso_gpu::scene::{
    SceneVertex, WATER_SWELLS, WATER_WAVES, WaterUniforms, water_normal, water_swell,
};

use super::Vec3;

/// The pull that speeds the waves, in world units per second squared.
const GRAVITY: f64 = 9.81;

/// One of a swell's Gerstner waves.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Wave {
    /// The direction it travels in, `x` and `z`; any length but zero.
    pub direction: [f32; 2],
    /// Crest to crest, in world units; `0.0` for no wave.
    pub length: f32,
    /// Its crests' height over the level, in world units.
    pub height: f32,
    /// How far its crests gather to points, `0.0` (a sine) to `1.0`
    /// (where the swell's four of it fold).
    pub sharpness: f32,
}

impl Wave {
    /// No wave.
    pub const NONE: Wave = Wave {
        direction: [1.0, 0.0],
        length: 0.0,
        height: 0.0,
        sharpness: 0.0,
    };
}

/// A water: its surface at `level` and the swell and ripples that move it,
/// how it colors what lies under it and how far it reaches about the
/// camera. Its waves move by [`time`](Self::time); a body floating on it
/// reads [`surface_at`](Self::surface_at).
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Water {
    /// The height of its surface at rest.
    pub level: f32,
    /// The swell: the waves that move the surface.
    pub swell: [Wave; WATER_SWELLS],
    /// How steep the wind's ripples are, the slope of the steepest; they
    /// turn the surface's normal and move nothing.
    pub ripples: f32,
    /// The longest ripple's length, in world units; the others shorter.
    pub ripple_length: f32,
    /// The linear color it scatters back of the light reaching it: what
    /// deep water shows.
    pub scatter: [f32; 3],
    /// How much of each of red, green and blue it takes per world unit the
    /// view passes through it: how deep under it the view still sees, and
    /// in what tint.
    pub absorption: [f32; 3],
    /// How much foam it whips up where it shoals and where its crests
    /// fold, `0.0` to `1.0`.
    pub foam: f32,
    /// How strongly its surface focuses the sun into caustics on what lies
    /// under it: `1.0` as its curvature refracts the light, more to show
    /// them over shallower water or gentler waves, `0.0` none.
    pub caustics: f32,
    /// How far about the camera its mesh holds the waves, in world units;
    /// past it the mesh reaches the horizon, its waves only turning the
    /// normal.
    pub reach: f32,
    /// How many steps its reflections take through the view's depth to
    /// find what stands over it (at most 32); `0` mirrors only the sky.
    pub reflection_steps: u32,
    /// How far those steps reach, in world units.
    pub reflection_reach: f32,
    /// The time its waves are at, in seconds.
    pub time: f64,
}

impl Water {
    /// A lake on a still day: a low swell, light ripples, clear water.
    pub const CALM: Water = Water {
        level: 0.0,
        swell: [
            Wave {
                direction: [1.0, 0.3],
                length: 9.0,
                height: 0.04,
                sharpness: 0.3,
            },
            Wave {
                direction: [0.7, -0.6],
                length: 5.3,
                height: 0.025,
                sharpness: 0.3,
            },
            Wave {
                direction: [0.2, 1.0],
                length: 3.1,
                height: 0.015,
                sharpness: 0.3,
            },
            Wave::NONE,
        ],
        ripples: 0.06,
        ripple_length: 1.2,
        scatter: [0.02, 0.06, 0.06],
        absorption: [0.45, 0.09, 0.07],
        foam: 0.4,
        caustics: 4.0,
        reach: 400.0,
        reflection_steps: 16,
        reflection_reach: 40.0,
        time: 0.0,
    };

    /// The open sea: a long swell with sharp crests, a choppy wind, deep
    /// blue water.
    pub const OCEAN: Water = Water {
        level: 0.0,
        swell: [
            Wave {
                direction: [1.0, 0.2],
                length: 60.0,
                height: 0.9,
                sharpness: 0.6,
            },
            Wave {
                direction: [0.8, -0.5],
                length: 31.0,
                height: 0.45,
                sharpness: 0.6,
            },
            Wave {
                direction: [0.6, 0.8],
                length: 17.0,
                height: 0.22,
                sharpness: 0.5,
            },
            Wave {
                direction: [1.0, -0.1],
                length: 9.0,
                height: 0.1,
                sharpness: 0.5,
            },
        ],
        ripples: 0.12,
        ripple_length: 3.0,
        scatter: [0.004, 0.03, 0.05],
        absorption: [0.6, 0.12, 0.06],
        foam: 0.8,
        caustics: 2.0,
        reach: 600.0,
        reflection_steps: 16,
        reflection_reach: 80.0,
        time: 0.0,
    };

    /// The height of its surface over world point `x`, `z` and the
    /// surface's unit normal there, as drawn where the mesh holds every
    /// wave: where a floating body rides.
    pub fn surface_at(&self, x: f32, z: f32) -> (f32, Vec3) {
        let w = self.uniforms_at([0.0, 0.0]);
        // The swell moves points across: find the one it moves to here.
        let mut base = [x, z];
        for _ in 0..4 {
            let (across, _) = water_swell(&w, base, 0.0);
            base = [x - across[0], z - across[1]];
        }
        let (_, up) = water_swell(&w, base, 0.0);
        let (n, _, _) = water_normal(&w, base, 0.0);
        (self.level + up, Vec3::new(n[0], n[1], n[2]))
    }

    /// Its waves as the frame's block holds them for what lies under it:
    /// each one's wavevector, its phase now and its height.
    pub(crate) fn waves_seen(&self) -> [[f32; 4]; WATER_WAVES] {
        let w = self.uniforms_at([0.0, 0.0]);
        core::array::from_fn(|i| {
            let [dx, dz, k, a] = w.waves[i];
            [dx * k, dz * k, w.motion[i][1], a]
        })
    }

    /// Its block with its mesh about the eye at `eye`, its centre held to
    /// the mesh's core spacing so its vertices stay put as the eye moves;
    /// the view's parts left for the lane to fill.
    pub(crate) fn uniforms_for(&self, eye: [f32; 3]) -> WaterUniforms {
        let step = INNER_SPACING * self.reach.max(1.0);
        self.uniforms_at([
            (eye[0] / step).round() * step,
            (eye[2] / step).round() * step,
        ])
    }

    /// Its block with its mesh about `centre` (world `x` and `z`), the
    /// view's parts left for the lane to fill.
    pub(crate) fn uniforms_at(&self, centre: [f32; 2]) -> WaterUniforms {
        let mut w = WaterUniforms::default();
        let phase = |k: f32| ((GRAVITY * f64::from(k)).sqrt() * self.time).rem_euclid(TAU64);
        for (i, wave) in self.swell.iter().enumerate() {
            let len = wave.direction[0].hypot(wave.direction[1]);
            if wave.length <= 0.0 || len <= 0.0 {
                continue;
            }
            let k = TAU / wave.length;
            let sharp = wave.sharpness.clamp(0.0, 1.0) / WATER_SWELLS as f32;
            w.waves[i] = [
                wave.direction[0] / len,
                wave.direction[1] / len,
                k,
                wave.height.max(0.0),
            ];
            w.motion[i] = [sharp / k, phase(k) as f32, sharp, 0.0];
        }
        // The ripples: four shorter waves fanned about the wind, the
        // swell's first direction.
        const TURNS: [f32; 4] = [0.45, -0.7, 1.3, -1.9];
        const LENGTHS: [f32; 4] = [1.0, 0.62, 0.38, 0.24];
        const SLOPES: [f32; 4] = [1.0, 0.8, 0.6, 0.45];
        let wind = self.swell[0].direction;
        let wind_angle = wind[1].atan2(wind[0]);
        let ripples = WATER_WAVES - WATER_SWELLS;
        for j in 0..ripples {
            let length = self.ripple_length * LENGTHS[j];
            if length <= 0.0 || self.ripples <= 0.0 {
                continue;
            }
            let k = TAU / length;
            let (s, c) = (wind_angle + TURNS[j]).sin_cos();
            w.waves[WATER_SWELLS + j] = [c, s, k, self.ripples * SLOPES[j] / k];
            w.motion[WATER_SWELLS + j] = [0.0, phase(k) as f32, 0.0, 0.0];
        }
        let reach = self.reach.max(1.0);
        w.place = [centre[0], centre[1], self.level, reach];
        w.mesh = [
            RING_GROWTH,
            INNER_SPACING * reach,
            // The foam's pattern repeats every 20π seconds.
            self.time.rem_euclid(20.0 * core::f64::consts::PI) as f32,
            self.reflection_reach.max(0.0),
        ];
        w.scatter = [
            self.scatter[0].max(0.0),
            self.scatter[1].max(0.0),
            self.scatter[2].max(0.0),
            self.foam.clamp(0.0, 1.0),
        ];
        w.absorb = [
            self.absorption[0].max(0.0),
            self.absorption[1].max(0.0),
            self.absorption[2].max(0.0),
            self.reflection_steps
                .min(viso_gpu::scene::WATER_TRACE_STEPS) as f32,
        ];
        w
    }
}

/// The water mesh's segments about its centre.
const SEGMENTS: u32 = 96;

/// How far apart its rings are past its core, per unit of distance from
/// its centre: a segment's arc, so its cells are square.
const RING_GROWTH: f32 = TAU / SEGMENTS as f32;

/// How far apart its core's rings are, in its units.
const INNER_SPACING: f32 = 1.0 / 1024.0;

/// The rings past its unit reaching to the horizon, in its units.
const SKIRT: [f32; 3] = [4.0, 16.0, 64.0];

/// The ring mesh the water is drawn over, in its units about its centre:
/// a fan about the centre, rings a core's spacing apart while that is wider
/// than a segment's arc, then each its arc farther out to one unit, then a
/// skirt to the horizon. Its triangles wind counter-clockwise seen from
/// above.
pub(crate) fn water_mesh() -> (Vec<SceneVertex>, Vec<u32>) {
    let mut radii = Vec::new();
    let mut r = INNER_SPACING;
    while r < 1.0 {
        radii.push(r);
        r = (r + INNER_SPACING).max(r * (1.0 + RING_GROWTH));
    }
    radii.push(1.0);
    radii.extend(SKIRT);
    let vertex = |x: f32, z: f32| SceneVertex {
        position: [x, 0.0, z],
        normal: [0.0, 1.0, 0.0],
        ..SceneVertex::default()
    };
    let mut vertices = vec![vertex(0.0, 0.0)];
    for &r in &radii {
        for s in 0..SEGMENTS {
            let (sin, cos) = (s as f32 * RING_GROWTH).sin_cos();
            vertices.push(vertex(r * cos, r * sin));
        }
    }
    let at = |ring: u32, s: u32| 1 + ring * SEGMENTS + s % SEGMENTS;
    let mut indices = Vec::new();
    for s in 0..SEGMENTS {
        indices.extend([0, at(0, s + 1), at(0, s)]);
    }
    for ring in 0..radii.len() as u32 - 1 {
        for s in 0..SEGMENTS {
            let (a, b) = (at(ring, s), at(ring, s + 1));
            let (c, d) = (at(ring + 1, s), at(ring + 1, s + 1));
            indices.extend([a, b, d, a, d, c]);
        }
    }
    (vertices, indices)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_floating_point_rides_the_drawn_surface() {
        let mut water = Water::OCEAN;
        water.time = 3.7;
        let w = water.uniforms_at([0.0, 0.0]);
        for (x, z) in [(0.0f32, 0.0f32), (12.5, -3.0), (-40.0, 21.0)] {
            let (h, n) = water.surface_at(x, z);
            // The surface the mesh draws there: the point that moves to it.
            let mut base = [x, z];
            for _ in 0..8 {
                let (across, _) = water_swell(&w, base, 0.0);
                base = [x - across[0], z - across[1]];
            }
            let (across, up) = water_swell(&w, base, 0.0);
            assert!((base[0] + across[0] - x).abs() < 1e-3);
            assert!((h - up).abs() < 1e-3, "{h} against {up}");
            assert!(h.abs() < 2.0 && n.y > 0.5, "{h} {n:?}");
        }
        // Still water is level.
        let still = Water {
            swell: [Wave::NONE; 4],
            level: 1.5,
            ..Water::CALM
        };
        assert_eq!(still.surface_at(3.0, 4.0).0, 1.5);
    }

    #[test]
    fn the_mesh_reaches_the_horizon_in_square_cells() {
        let (vertices, indices) = water_mesh();
        assert!(vertices.len() < 65536 / 4, "{} vertices", vertices.len());
        assert_eq!(indices.len() % 3, 0);
        let far = vertices
            .iter()
            .map(|v| v.position[0].hypot(v.position[2]))
            .fold(0.0f32, f32::max);
        assert_eq!(far, 64.0);
        // Every triangle faces up: counter-clockwise from above is
        // clockwise in x and z.
        for t in indices.as_chunks::<3>().0 {
            let [a, b, c] = t.map(|i| vertices[i as usize].position);
            let cross = (b[0] - a[0]) * (c[2] - a[2]) - (b[2] - a[2]) * (c[0] - a[0]);
            assert!(cross < 0.0);
        }
    }
}
