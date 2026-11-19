//! Debris: bursts of chunks flung from a point that fall, tumble, bounce on
//! the ground beneath and come to rest, then shrink away. Each chunk's
//! flight is worked out whole as the burst starts (its arcs between bounces,
//! in closed form), so where a chunk is at any moment is a function of the
//! time since the burst alone: the same on every frame rate, and a burst can
//! be shown at any age at once, as a seek into a sequence does.
//!
//! A burst is Presentation: nothing in the Simulation reads it, and the
//! ground it bounces on is what the world has under its point when it
//! starts, flat.

use alloc::format;
use alloc::vec::Vec;

use viso_behavior::native::{NativeError, Vec3};

#[cfg(not(feature = "std"))]
use viso_behavior::FloatMath as _;

/// The most chunks the stage holds; a burst past them is cut short.
pub const MAX_DEBRIS: usize = 1024;
/// The most chunks one burst flings.
pub const MAX_BURST: usize = 256;
/// The most bounces a chunk makes before it rests.
const MAX_ARCS: usize = 6;
/// What a bounce keeps of a chunk's speed into the ground, along it, and of
/// its spin.
const BOUNCE: f32 = 0.35;
const SLIDE: f32 = 0.6;
const SPIN_KEPT: f32 = 0.5;
/// Under this speed into the ground, in m/s, a chunk rests.
const SETTLE: f32 = 0.8;
/// How long a chunk lies at rest, and how long it takes to shrink away.
const LINGER: f32 = 2.0;
const SHRINK: f32 = 0.5;
/// How long a chunk with no ground under it falls before it is gone.
const FALL: f32 = 3.0;
/// Gravity, in m/s².
const G: f32 = 9.81;
/// How far down from its point a burst looks for its ground, in metres.
pub const GROUND_REACH: f32 = 64.0;
/// How long a burst finding no ground waits for one, in seconds: the
/// physics knows nothing of a world before its first step.
const GROUND_WAIT: f32 = 0.25;

/// A chunk as the frame draws it: a box of `half` extents at `at`, turned
/// by the quaternion `turn` (`x`, `y`, `z`, `w`), in linear `color`.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct DebrisChunk {
    pub at: [f32; 3],
    pub turn: [f32; 4],
    pub half: [f32; 3],
    pub color: [f32; 3],
}

/// What a burst flings: `count` chunks about `size` metres across, at up to
/// `speed` m/s, in `color`.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct BurstSpec {
    pub at: [f32; 3],
    pub count: u16,
    pub size: f32,
    pub speed: f32,
    pub color: [f32; 3],
}

/// The burst a game asks for, checked: `count` from 1 to [`MAX_BURST`],
/// a size above 0, a speed not negative, a color not negative.
pub fn spec(
    at: Vec3,
    count: i64,
    size: f64,
    speed: f64,
    color: Vec3,
) -> Result<BurstSpec, NativeError> {
    let at = at.to_array();
    let color = color.to_array();
    let (size, speed) = (size as f32, speed as f32);
    if !at.iter().all(|c| c.is_finite()) {
        return Err(NativeError::new(format!(
            "a burst's place is finite, not {at:?}"
        )));
    }
    if !(1..=MAX_BURST as i64).contains(&count) {
        return Err(NativeError::new(format!(
            "a burst flings from 1 to {MAX_BURST} chunks, not {count}"
        )));
    }
    if !(size.is_finite() && size > 0.0 && speed.is_finite() && speed >= 0.0) {
        return Err(NativeError::new(format!(
            "a burst's chunks are above 0 across and fly no slower than 0, not {size} and {speed}"
        )));
    }
    if !color.iter().all(|c| c.is_finite() && *c >= 0.0) {
        return Err(NativeError::new(format!(
            "a burst's color is finite and not negative, not {color:?}"
        )));
    }
    Ok(BurstSpec {
        at,
        count: count as u16,
        size,
        speed,
        color,
    })
}

/// One flight between bounces: from `start` seconds into the burst, at `p`
/// going `v`, turned `angle` and spinning at `spin` radians a second.
#[derive(Debug, Clone, Copy, Default)]
struct Arc {
    start: f32,
    p: [f32; 3],
    v: [f32; 3],
    angle: f32,
    spin: f32,
}

#[derive(Debug, Clone)]
struct Chunk {
    half: [f32; 3],
    color: [f32; 3],
    axis: [f32; 3],
    arcs: [Arc; MAX_ARCS],
    len: u8,
    /// When it rests (its last arc's start), and where; `None` for one
    /// that falls with no ground under it.
    rest: Option<f32>,
    rest_at: [f32; 3],
}

/// A burst: its chunks and how old it is.
#[derive(Debug, Clone)]
struct Burst {
    age: f32,
    chunks: Vec<Chunk>,
    /// When its last chunk is gone.
    end: f32,
}

/// A small deterministic generator: SplitMix64.
struct Rng(u64);

impl Rng {
    fn next(&mut self) -> f32 {
        self.0 = self.0.wrapping_add(0x9e37_79b9_7f4a_7c15);
        let mut z = self.0;
        z = (z ^ (z >> 30)).wrapping_mul(0xbf58_476d_1ce4_e5b9);
        z = (z ^ (z >> 27)).wrapping_mul(0x94d0_49bb_1331_11eb);
        z ^= z >> 31;
        (z >> 40) as f32 / (1u64 << 24) as f32
    }

    fn signed(&mut self) -> f32 {
        self.next() * 2.0 - 1.0
    }
}

fn normal(v: [f32; 3]) -> [f32; 3] {
    let l = (v[0] * v[0] + v[1] * v[1] + v[2] * v[2]).sqrt();
    if l > 1e-6 {
        v.map(|c| c / l)
    } else {
        [0.0, 1.0, 0.0]
    }
}

/// The quaternion turning `angle` radians about unit `axis`.
fn turn(axis: [f32; 3], angle: f32) -> [f32; 4] {
    let (s, c) = (angle * 0.5).sin_cos();
    [axis[0] * s, axis[1] * s, axis[2] * s, c]
}

/// How far below its centre a box of `half` turned by `q` reaches.
fn support(half: [f32; 3], q: [f32; 4]) -> f32 {
    let [x, y, z, w] = q;
    // The world's up in the box's own frame: the third column of the
    // rotation's transpose, its second row.
    let up = [
        2.0 * (x * y + w * z),
        1.0 - 2.0 * (x * x + z * z),
        2.0 * (y * z - w * x),
    ];
    (0..3).map(|i| up[i].abs() * half[i]).sum()
}

impl Chunk {
    /// A chunk from `at` going `v`, its ground at `ground`.
    fn fly(
        at: [f32; 3],
        v: [f32; 3],
        half: [f32; 3],
        color: [f32; 3],
        axis: [f32; 3],
        spin: f32,
        ground: Option<f32>,
    ) -> Chunk {
        let mut c = Chunk {
            half,
            color,
            axis,
            arcs: [Arc::default(); MAX_ARCS],
            len: 1,
            rest: None,
            rest_at: at,
        };
        c.arcs[0] = Arc {
            start: 0.0,
            p: at,
            v,
            angle: 0.0,
            spin,
        };
        let Some(ground) = ground else {
            return c;
        };
        // It meets the ground as its mean half reaches it.
        let reach = (half[0] + half[1] + half[2]) / 3.0;
        let floor = ground + reach;
        loop {
            let a = c.arcs[c.len as usize - 1];
            let y0 = a.p[1].max(floor);
            let vy = a.v[1];
            let t = (vy + (vy * vy + 2.0 * G * (y0 - floor)).sqrt()) / G;
            let hit = [a.p[0] + a.v[0] * t, floor, a.p[2] + a.v[2] * t];
            let into = vy - G * t;
            let next = Arc {
                start: a.start + t,
                p: hit,
                v: [a.v[0] * SLIDE, -into * BOUNCE, a.v[2] * SLIDE],
                angle: a.angle + a.spin * t,
                spin: a.spin * SPIN_KEPT,
            };
            // Too slow to bounce again, or out of arcs: it rests there.
            if -into * BOUNCE < SETTLE || c.len as usize + 1 == MAX_ARCS {
                let q = turn(axis, next.angle);
                c.rest = Some(next.start);
                c.rest_at = [hit[0], ground + support(half, q), hit[2]];
                c.arcs[c.len as usize] = Arc {
                    v: [0.0; 3],
                    spin: 0.0,
                    ..next
                };
                c.len += 1;
                return c;
            }
            c.arcs[c.len as usize] = next;
            c.len += 1;
        }
    }

    /// When it is gone.
    fn end(&self) -> f32 {
        match self.rest {
            Some(rest) => rest + LINGER + SHRINK,
            None => FALL,
        }
    }

    /// Where it is `t` seconds into its burst, and how large; `None` once
    /// gone.
    fn at(&self, t: f32) -> Option<DebrisChunk> {
        if !(0.0..self.end()).contains(&t) {
            return None;
        }
        let arcs = &self.arcs[..self.len as usize];
        let (at, angle) = match self.rest {
            Some(rest) if t >= rest => (self.rest_at, arcs[arcs.len() - 1].angle),
            _ => {
                let k = arcs.partition_point(|a| a.start <= t).saturating_sub(1);
                let a = &arcs[k];
                let d = t - a.start;
                (
                    [
                        a.p[0] + a.v[0] * d,
                        a.p[1] + a.v[1] * d - 0.5 * G * d * d,
                        a.p[2] + a.v[2] * d,
                    ],
                    a.angle + a.spin * d,
                )
            }
        };
        let shrink = ((self.end() - t) / SHRINK).clamp(0.0, 1.0);
        let faded = match self.rest {
            Some(_) => shrink,
            None => ((FALL - t) / SHRINK).clamp(0.0, 1.0),
        };
        Some(DebrisChunk {
            at,
            turn: turn(self.axis, angle),
            half: self.half.map(|h| h * faded),
            color: self.color,
        })
    }
}

/// The stage's bursts.
#[derive(Debug, Clone, Default)]
pub(super) struct Debris {
    bursts: Vec<Burst>,
    chunks: usize,
    /// Bursts asked for, their seeds, how old they start and how long
    /// they have waited, waiting for the frame to find their ground.
    pending: Vec<(BurstSpec, u64, f32, f32)>,
}

impl Debris {
    /// Asks for a burst of `spec` from seed `seed`, `age` seconds old.
    pub(super) fn ask(&mut self, spec: BurstSpec, seed: u64, age: f32) {
        if self.pending.len() < 64 {
            self.pending.push((spec, seed, age.max(0.0), 0.0));
        }
    }

    /// Starts the bursts asked for, each on the ground `ground` finds under
    /// its point; one finding none waits a little for it, its clock running,
    /// `dt` seconds this frame.
    pub(super) fn start(&mut self, dt: f32, ground: impl Fn([f32; 3]) -> Option<f32>) {
        let dt = if dt.is_finite() { dt.max(0.0) } else { 0.0 };
        let mut waiting = core::mem::take(&mut self.pending);
        waiting.retain_mut(|(spec, seed, age, waited)| {
            let room = MAX_DEBRIS.saturating_sub(self.chunks);
            let count = usize::from(spec.count).min(MAX_BURST).min(room);
            if count == 0 {
                return false;
            }
            let floor = ground(spec.at);
            if floor.is_none() && *waited < GROUND_WAIT {
                *waited += dt;
                *age += dt;
                return true;
            }
            let burst = burst(spec, count, *seed, floor, *age);
            self.chunks += burst.chunks.len();
            self.bursts.push(burst);
            false
        });
        self.pending = waiting;
    }

    /// Ages the bursts `dt` seconds, dropping those gone.
    pub(super) fn advance(&mut self, dt: f32) {
        let dt = if dt.is_finite() { dt.max(0.0) } else { 0.0 };
        for b in &mut self.bursts {
            b.age += dt;
        }
        self.bursts.retain(|b| b.age < b.end);
        self.chunks = self.bursts.iter().map(|b| b.chunks.len()).sum();
    }

    pub(super) fn shift(&mut self, by: [f32; 3]) {
        for b in &mut self.bursts {
            for c in &mut b.chunks {
                for a in &mut c.arcs[..c.len as usize] {
                    for i in 0..3 {
                        a.p[i] += by[i];
                    }
                }
                for i in 0..3 {
                    c.rest_at[i] += by[i];
                }
            }
        }
        for (spec, ..) in &mut self.pending {
            for i in 0..3 {
                spec.at[i] += by[i];
            }
        }
    }

    pub(super) fn clear(&mut self) {
        self.bursts.clear();
        self.pending.clear();
        self.chunks = 0;
    }

    /// The chunks as the frame draws them.
    pub(super) fn chunks(&self) -> impl Iterator<Item = DebrisChunk> + '_ {
        self.bursts
            .iter()
            .flat_map(|b| b.chunks.iter().filter_map(move |c| c.at(b.age)))
    }

    pub(super) fn len(&self) -> usize {
        self.chunks
    }
}

/// `count` chunks of `spec` from `seed`, on `ground`, `age` seconds old.
fn burst(spec: &BurstSpec, count: usize, seed: u64, ground: Option<f32>, age: f32) -> Burst {
    let mut rng = Rng(seed ^ 0x005e_edd3_b125_u64);
    let size = spec.size.max(0.01);
    let speed = spec.speed.max(0.0);
    let chunks: Vec<Chunk> = (0..count)
        .map(|_| {
            let half: [f32; 3] = core::array::from_fn(|_| size * 0.5 * (0.6 + 0.8 * rng.next()));
            // Up and out: a point in the ball, lifted.
            let dir = normal([rng.signed(), rng.signed() + 1.2, rng.signed()]);
            let v = dir.map(|d| d * speed * (0.5 + 0.5 * rng.next()));
            let axis = normal([rng.signed(), rng.signed(), rng.signed()]);
            let spin = 4.0 + 8.0 * rng.next();
            let shade = 0.8 + 0.4 * rng.next();
            let color = spec.color.map(|c| c * shade);
            Chunk::fly(spec.at, v, half, color, axis, spin, ground)
        })
        .collect();
    let end = chunks.iter().map(Chunk::end).fold(0.0, f32::max);
    Burst { age, chunks, end }
}

#[cfg(test)]
mod tests;
