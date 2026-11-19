//! Particles the device draws from their emitters alone: each in a closed
//! form of its emitter's time, so a frame sends one instance a chunk of
//! them and nothing of their state, and any moment draws on its own.

use core::f32::consts::PI;

use viso_gpu::scene::{PARTICLE_CHUNK, PARTICLE_WIND_SPEED, ParticleUniforms, SceneVertex};
use viso_gpu::{AddressMode, FilterMode, GpuBackend, SamplerDesc};
use viso_math::{LinearStraight, Vec3};

use super::MaterialId;
use super::lane::SceneLane;
use super::model::ModelImage;
use super::terrain::maps_on_device;

/// The most particles one emitter keeps alive.
pub const MAX_EMITTER_PARTICLES: u32 = 65536;

/// How many of its cycles an emitter's time runs through before it starts
/// over, so a long run keeps its precision: its particles change at that
/// moment, after hours.
const CYCLES: f64 = 4096.0;

/// A flipbook: an image of `columns × rows` frames, left to right and top
/// to bottom, of which the first `frames` play.
#[derive(Debug, Clone, PartialEq)]
pub struct Flipbook {
    /// Straight alpha, its colors sRGB.
    pub image: ModelImage,
    pub columns: u32,
    pub rows: u32,
    pub frames: u32,
    /// Frames a second, looped from a random one; `0.0` plays them once
    /// over a particle's life.
    pub fps: f32,
}

/// How particles are born, move and look: data, made a material by
/// [`Renderer::create_scene_particles`](crate::Renderer::create_scene_particles)
/// and drawn wherever a frame pushes a [`ParticleEmitter`] of it.
///
/// Each is born at its emitter, launched in a cone about its direction,
/// and moves under gravity with a drag toward the wind's speed; its color
/// and size run from their birth's to their death's over its life. It is a
/// billboard facing the eye, turning, or stretched along its motion: a
/// soft disc or a flipbook's frame, faded where it nears what lies behind
/// it, a share of it lit by the sun and the sky as a ball is, glowing past
/// white by `emission`.
#[derive(Debug, Clone, PartialEq)]
pub struct Particles {
    /// How many are born a second.
    pub rate: f32,
    /// A burst: this many, all born when the emitter starts, `rate`
    /// unread; `0` emits at `rate`.
    pub burst: u32,
    /// How long one lives, in seconds.
    pub life: f32,
    /// How much shorter one lives at most, a share of `life`.
    pub life_spread: f32,
    /// The shares of its life it fades in over and out over.
    pub fade_in: f32,
    pub fade_out: f32,
    /// Its launch speed, in world units a second.
    pub speed: f32,
    /// How much slower at most, a share of `speed`.
    pub speed_spread: f32,
    /// The half-angle of the cone it is launched in, in radians: `0.0`
    /// straight along the emitter's direction, `PI` any way.
    pub spread: f32,
    /// How fast it turns, in radians a second, either way.
    pub spin: f32,
    /// Gravity's pull, in world units a second squared: negative rises.
    pub gravity: f32,
    /// How quickly the air slows it toward the wind's speed, per second.
    pub drag: f32,
    /// How much of the frame's [`Wind`](super::Wind) it drifts with.
    pub wind: f32,
    /// Its size at birth and at death, half across, in world units.
    pub size: [f32; 2],
    /// How much smaller one is at most, a share of its size.
    pub size_spread: f32,
    /// How far it stretches along its motion across the view, in world
    /// units per unit of speed: sparks and rain. `0.0` turns instead.
    pub stretch: f32,
    /// Its color at birth and at death, linear, straight.
    pub birth: LinearStraight,
    pub death: LinearStraight,
    /// How bright it glows, a factor of its color: past `1.0` it blooms.
    pub emission: f32,
    /// The share of it lit by the sun and the sky, `0.0` to `1.0`; the
    /// rest glows by its own color.
    pub lit: f32,
    /// How far from what lies behind it it fades, in world units: `0.0`
    /// shows its edge where it cuts the ground.
    pub soft: f32,
    /// The share of its light it adds rather than covers what lies
    /// behind it, `0.0` to `1.0`: fire and sparks add.
    pub additive: f32,
    pub flipbook: Option<Flipbook>,
}

impl Default for Particles {
    /// [`Particles::smoke`].
    fn default() -> Particles {
        Particles::smoke()
    }
}

impl Particles {
    /// Gray smoke rising and spreading, drifting with the wind, lit.
    pub fn smoke() -> Particles {
        Particles {
            rate: 12.0,
            burst: 0,
            life: 4.0,
            life_spread: 0.3,
            fade_in: 0.1,
            fade_out: 0.5,
            speed: 0.6,
            speed_spread: 0.5,
            spread: 0.35,
            spin: 0.4,
            gravity: -0.4,
            drag: 0.6,
            wind: 0.8,
            size: [0.3, 1.6],
            size_spread: 0.3,
            stretch: 0.0,
            birth: LinearStraight::new(0.45, 0.45, 0.45, 0.6),
            death: LinearStraight::new(0.6, 0.6, 0.6, 0.0),
            emission: 1.0,
            lit: 1.0,
            soft: 0.5,
            additive: 0.0,
            flipbook: None,
        }
    }

    /// Flames licking up, yellow to deep red, glowing past white.
    pub fn fire() -> Particles {
        Particles {
            rate: 40.0,
            life: 0.9,
            life_spread: 0.4,
            fade_in: 0.1,
            fade_out: 0.4,
            speed: 1.2,
            speed_spread: 0.5,
            spread: 0.3,
            spin: 1.0,
            gravity: -2.5,
            drag: 1.5,
            wind: 0.3,
            size: [0.35, 0.1],
            size_spread: 0.3,
            birth: LinearStraight::new(1.0, 0.55, 0.15, 0.9),
            death: LinearStraight::new(0.8, 0.1, 0.02, 0.0),
            emission: 6.0,
            lit: 0.0,
            soft: 0.3,
            additive: 0.8,
            ..Particles::smoke()
        }
    }

    /// Sparks thrown up and falling, streaked along their way, bright.
    pub fn sparks() -> Particles {
        Particles {
            rate: 60.0,
            life: 1.2,
            life_spread: 0.5,
            fade_in: 0.0,
            fade_out: 0.3,
            speed: 6.0,
            speed_spread: 0.6,
            spread: 0.6,
            spin: 0.0,
            gravity: 9.8,
            drag: 0.3,
            wind: 0.1,
            size: [0.03, 0.015],
            size_spread: 0.4,
            stretch: 0.04,
            birth: LinearStraight::new(1.0, 0.7, 0.3, 1.0),
            death: LinearStraight::new(1.0, 0.3, 0.05, 0.0),
            emission: 12.0,
            lit: 0.0,
            soft: 0.0,
            additive: 1.0,
            ..Particles::smoke()
        }
    }

    /// Motes of dust hanging in the air, drifting with the wind, lit.
    pub fn dust() -> Particles {
        Particles {
            rate: 6.0,
            life: 6.0,
            life_spread: 0.5,
            fade_in: 0.3,
            fade_out: 0.3,
            speed: 0.2,
            speed_spread: 0.8,
            spread: PI,
            spin: 0.0,
            gravity: 0.05,
            drag: 1.0,
            wind: 1.0,
            size: [0.04, 0.05],
            size_spread: 0.5,
            birth: LinearStraight::new(0.75, 0.7, 0.6, 0.5),
            death: LinearStraight::new(0.75, 0.7, 0.6, 0.5),
            soft: 0.2,
            ..Particles::smoke()
        }
    }

    /// How many it keeps: its burst, or as many as are alive at once at
    /// its rate.
    pub fn count(&self) -> u32 {
        let n = if self.burst > 0 {
            f64::from(self.burst)
        } else if self.rate > 0.0 {
            (f64::from(self.rate) * f64::from(self.life.max(0.0))).ceil()
        } else {
            0.0
        };
        n.min(f64::from(MAX_EMITTER_PARTICLES)) as u32
    }

    /// How far from its emitter one reaches at most, the emitter still.
    pub(crate) fn reach(&self) -> f32 {
        let life = self.life.max(0.0);
        let speed = self.speed.abs() + self.wind.abs() * PARTICLE_WIND_SPEED;
        let fall = 0.5 * self.gravity.abs() * life * life;
        let size = self.size[0].abs().max(self.size[1].abs());
        speed * life + fall + size + self.stretch * (speed + self.gravity.abs() * life)
    }

    /// Its block, as the particle program reads it.
    pub(crate) fn uniforms(&self) -> ParticleUniforms {
        let c = |c: LinearStraight| [c.r, c.g, c.b, c.a];
        let flipbook = self.flipbook.as_ref().map_or([0.0; 4], |f| {
            let (columns, rows) = (f.columns.max(1), f.rows.max(1));
            [
                columns as f32,
                rows as f32,
                f.frames.clamp(1, columns * rows) as f32,
                f.fps.max(0.0),
            ]
        });
        ParticleUniforms {
            birth: c(self.birth),
            death: c(self.death),
            life: [
                self.life.max(1e-3),
                self.life_spread.clamp(0.0, 0.95),
                self.fade_in.clamp(0.0, 1.0),
                self.fade_out.clamp(0.0, 1.0),
            ],
            launch: [
                self.speed,
                self.speed_spread.clamp(0.0, 1.0),
                self.spread.clamp(0.0, PI),
                self.spin,
            ],
            forces: [self.gravity, self.drag.max(0.0), self.wind, 0.0],
            size: [
                self.size[0].max(0.0),
                self.size[1].max(0.0),
                self.size_spread.clamp(0.0, 1.0),
                self.stretch.max(0.0),
            ],
            look: [
                self.emission.max(0.0),
                self.lit.clamp(0.0, 1.0),
                self.soft.max(0.0),
                self.additive.clamp(0.0, 1.0),
            ],
            flipbook,
            emit: [
                self.rate.max(0.0),
                self.count() as f32,
                if self.burst > 0 { 1.0 } else { 0.0 },
                0.0,
            ],
            spare: [0.0; 4],
        }
    }
}

/// One frame's emitter of [`Particles`]: where it is and which way it
/// launches them, how fast it moves (its particles left behind where it
/// stood as each was born), and how far into its run it is.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct ParticleEmitter {
    /// The material [`Renderer::create_scene_particles`](crate::Renderer::create_scene_particles)
    /// made of them.
    pub particles: MaterialId,
    pub origin: Vec3,
    /// The way they are launched about; any length but zero.
    pub direction: Vec3,
    /// How fast it moves, in world units a second.
    pub velocity: Vec3,
    /// How long it has run, in seconds: what moves its particles.
    pub time: f64,
    /// When it stops giving birth, in its time; those alive live on.
    pub stop: Option<f64>,
    /// Which particles it draws: emitters of one look with seeds apart
    /// differ.
    pub seed: u32,
    /// What its particles' colors are multiplied by, linear, straight.
    pub tint: LinearStraight,
}

impl ParticleEmitter {
    /// An emitter of `particles` at `origin`, launching them up, still,
    /// `time` seconds into its run.
    pub fn new(particles: MaterialId, origin: Vec3, time: f64) -> ParticleEmitter {
        ParticleEmitter {
            particles,
            origin,
            direction: Vec3::new(0.0, 1.0, 0.0),
            velocity: Vec3::ZERO,
            time,
            stop: None,
            seed: 0,
            tint: LinearStraight::new(1.0, 1.0, 1.0, 1.0),
        }
    }
}

/// What the lane keeps of a particles material to place its emitters.
#[derive(Debug, Clone, Copy, PartialEq)]
pub(crate) struct ParticleLook {
    pub count: u32,
    pub burst: bool,
    pub rate: f32,
    pub life: f32,
    pub reach: f32,
    pub soft: bool,
}

impl ParticleLook {
    /// The time `emitter`'s particles are drawn at, and when it stops in
    /// that time; `None` where none of them is alive.
    pub(crate) fn times(&self, emitter: &ParticleEmitter) -> Option<(f32, f32)> {
        let life = f64::from(self.life);
        if self.count == 0 || emitter.time < 0.0 {
            return None;
        }
        if self.burst {
            return (emitter.time < life).then_some((emitter.time as f32, f32::MAX));
        }
        if emitter.stop.is_some_and(|s| emitter.time > s + life) {
            return None;
        }
        let period = f64::from(self.count) / f64::from(self.rate);
        let time = emitter.time.rem_euclid(period * CYCLES);
        let stop = emitter
            .stop
            .map_or(viso_gpu::scene::PARTICLES_NEVER_STOP, |s| {
                (s - (emitter.time - time)) as f32
            });
        Some((time as f32, stop))
    }
}

/// The particle program's template: [`PARTICLE_CHUNK`] quads, each
/// vertex's position its corner's `x` and `y` and its quad's index.
pub(crate) fn particle_mesh() -> (Vec<SceneVertex>, Vec<u32>) {
    let mut vertices = Vec::with_capacity(PARTICLE_CHUNK as usize * 4);
    let mut indices = Vec::with_capacity(PARTICLE_CHUNK as usize * 6);
    for k in 0..PARTICLE_CHUNK {
        let first = vertices.len() as u32;
        for (x, y) in [(-1.0, -1.0), (1.0, -1.0), (1.0, 1.0), (-1.0, 1.0)] {
            vertices.push(SceneVertex {
                position: [x, y, k as f32],
                normal: [0.0, 0.0, 1.0],
                tangent: [1.0, 0.0, 0.0, 1.0],
                uv: [(x + 1.0) * 0.5, (1.0 - y) * 0.5],
            });
        }
        indices.extend([first, first + 1, first + 2, first, first + 2, first + 3]);
    }
    (vertices, indices)
}

/// Make `particles` a material on `backend`, owning its flipbook; `None`
/// where the flipbook does not decode on the device.
pub(crate) fn create<B: GpuBackend>(
    lane: &mut SceneLane,
    backend: &mut B,
    particles: &Particles,
) -> Option<MaterialId> {
    let maps = maps_on_device(
        backend,
        [
            particles.flipbook.as_ref().map(|f| (&f.image, true)),
            None,
            None,
            None,
            None,
        ],
        "scene-particles",
    )?;
    let look = ParticleLook {
        count: particles.count(),
        burst: particles.burst > 0,
        rate: particles.rate.max(0.0),
        life: particles.life.max(1e-3),
        reach: particles.reach(),
        soft: particles.soft > 0.0,
    };
    let sampler = SamplerDesc {
        filter: FilterMode::Linear,
        address: AddressMode::ClampToEdge,
    };
    Some(lane.create_particles(backend, &particles.uniforms(), look, maps[0], sampler))
}
