//! Particles as every backend's particle program draws them: each in a
//! closed form of its emitter's time, so the device keeps no state of
//! them and any moment can be drawn on its own; then shaded as soft,
//! flipbooked, lit or glowing billboards. Every backend computes these
//! expressions, in the same order.

use core::f32::consts::TAU;

use super::glass::depth_at;
use super::post::sun_reach;
use super::shade::{fog_amount, sh_irradiance, tonemap};
use super::{
    FrameUniforms, MeshFragment, ParticleUniforms, SceneInstance, SceneTextures, add, cross, dot,
    length, normalize, scale, sub,
};
use crate::scene::shade::PAST_WHITE;

/// How many particles one instance of the particle program draws: its
/// template's quads.
pub const PARTICLE_CHUNK: u32 = 64;

/// How fast the strongest wind carries a particle that drifts with it all,
/// in world units a second.
pub const PARTICLE_WIND_SPEED: f32 = 6.0;

/// How many pixels across a particle is drawn at least: one smaller is
/// drawn this size, fainter by the ratio of their areas.
pub const MIN_PARTICLE_PIXELS: f32 = 1.5;

/// The emitter time past which none is born: never.
pub const PARTICLES_NEVER_STOP: f32 = 1e30;

/// The texture slot of the flipbook.
const FLIPBOOK_SLOT: usize = 0;

/// The texture slot of the shadow atlas.
const SHADOW_SLOT: usize = 6;

/// One instance of the particle program: particles `first` to
/// `first + PARTICLE_CHUNK` of an emitter at `origin` launching them about
/// `axis` while it moves at `velocity`, `time` seconds into its run, its
/// particles drawn from `seed`, none born past `stop`, tinted by `tint`
/// (premultiplied).
#[allow(clippy::too_many_arguments)]
pub fn particle_chunk(
    origin: [f32; 3],
    axis: [f32; 3],
    velocity: [f32; 3],
    time: f32,
    seed: u32,
    first: u32,
    stop: f32,
    tint: [f32; 4],
) -> SceneInstance {
    SceneInstance {
        rows: [
            [axis[0], axis[1], axis[2], origin[0]],
            [velocity[0], velocity[1], velocity[2], origin[1]],
            [time, first as f32, (seed & 0xff_ffff) as f32, origin[2]],
        ],
        color: tint,
        motion: [0.0, 0.0, 0.0, stop],
    }
}

/// A template vertex of a particle, placed: where it is in the world, its
/// corner of the quad (`0` to `1` across and down), the quad's right axis,
/// and how far through its life the particle is, its flipbook frame and
/// how much of it shows.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct ParticleVertex {
    pub world: [f32; 3],
    pub corner: [f32; 2],
    pub right: [f32; 3],
    pub life: [f32; 4],
}

/// One round of the particles' integer hash.
#[inline]
fn mix(mut h: u32) -> u32 {
    h ^= h >> 16;
    h = h.wrapping_mul(0x7feb_352d);
    h ^= h >> 15;
    h = h.wrapping_mul(0x846c_a68b);
    h ^= h >> 16;
    h
}

/// `x` less the whole `y`s in it, `x` and `y` positive.
#[inline]
fn wrap(x: f32, y: f32) -> f32 {
    x - (x / y).floor() * y
}

/// The `k`th of a particle's random numbers in `[0, 1)`, from its hash.
#[inline]
fn random(h: u32, k: u32) -> f32 {
    (mix(h.wrapping_add(k.wrapping_mul(0x9e37_79b9))) >> 8) as f32 / 16_777_216.0
}

/// Template vertex `local` (its corner's `x` and `y`, each `-1` or `1`, and
/// its particle's index in the chunk) of particle chunk `inst`
/// ([`particle_chunk`]) of particles `p` under `frame`; `None` where its
/// particle is not alive.
///
/// A burst's particles are all born at time `0`. An emitter's are born
/// `1 / rate` apart, each of its `count` reborn every `count / rate`
/// seconds, so as many live at once as its rate and life allow; the cycle
/// a particle is in picks its random numbers with its index and the seed.
/// Launched in the cone of `spread` about the axis, it moves under gravity
/// with a drag toward the wind's speed, in closed form, from where the
/// emitter stood when it was born; it faces the eye, turning, or is
/// stretched along its motion.
pub fn particle_vertex(
    frame: &FrameUniforms,
    p: &ParticleUniforms,
    inst: &SceneInstance,
    local: [f32; 3],
) -> Option<ParticleVertex> {
    let [r0, r1, r2] = inst.rows;
    let [time, first, seed, _] = r2;
    let i = first as u32 + local[2] as u32;
    let [rate, count, burst, _] = p.emit;
    let count = count as u32;
    if i >= count {
        return None;
    }
    let (age, cycle) = if burst > 0.5 {
        (time, 0)
    } else {
        let since = time - i as f32 / rate;
        let period = count as f32 / rate;
        let m = (since / period).floor();
        let age = since - m * period;
        if since < 0.0 || time - age > inst.motion[3] {
            return None;
        }
        (age, m as u32)
    };
    let h = mix(i.wrapping_mul(0x9e37_79b1)
        ^ cycle.wrapping_mul(0x85eb_ca77)
        ^ (seed as u32).wrapping_mul(0xc2b2_ae3d));
    let life = p.life[0] * (1.0 - p.life[1] * random(h, 0));
    if age < 0.0 || age >= life {
        return None;
    }
    let t = age / life;
    // Its launch, in the cone about the axis.
    let axis = [r0[0], r0[1], r0[2]];
    let a = if length(axis) > 1e-6 {
        normalize(axis)
    } else {
        [0.0, 1.0, 0.0]
    };
    let side = if a[1].abs() < 0.99 {
        [0.0, 1.0, 0.0]
    } else {
        [1.0, 0.0, 0.0]
    };
    let b = normalize(cross(a, side));
    let c = cross(a, b);
    let [speed, speed_spread, spread, spin] = p.launch;
    let cos_t = 1.0 - (1.0 - spread.cos()) * random(h, 1);
    let sin_t = (1.0 - cos_t * cos_t).max(0.0).sqrt();
    let phi = TAU * random(h, 2);
    let dir = add(
        scale(a, cos_t),
        scale(add(scale(b, phi.cos()), scale(c, phi.sin())), sin_t),
    );
    let v0 = scale(dir, speed * (1.0 - speed_spread * random(h, 3)));
    // Where it is: gravity, and a drag toward the wind's speed.
    let [gravity, drag, drift, _] = p.forces;
    let g = [0.0, -gravity, 0.0];
    let wind = frame.wind[0];
    let w = scale(
        [wind[0], 0.0, wind[1]],
        wind[2] * drift * PARTICLE_WIND_SPEED,
    );
    let origin = [r0[3], r1[3], r2[3]];
    let from = sub(origin, scale([r1[0], r1[1], r1[2]], age));
    let (pos, vel) = if drag > 1e-4 {
        let e = (-drag * age).exp();
        let term = add(scale(g, 1.0 / drag), w);
        (
            add(
                add(from, scale(term, age)),
                scale(sub(v0, term), (1.0 - e) / drag),
            ),
            add(term, scale(sub(v0, term), e)),
        )
    } else {
        (
            add(add(from, scale(v0, age)), scale(g, 0.5 * age * age)),
            add(v0, scale(g, age)),
        )
    };
    let [size0, size1, size_spread, stretch] = p.size;
    let mut size = (size0 + (size1 - size0) * t) * (1.0 - size_spread * random(h, 4));
    // It faces the eye.
    let eye = [frame.camera[0], frame.camera[1], frame.camera[2]];
    let to = sub(eye, pos);
    let to_eye = if length(to) > 1e-6 {
        normalize(to)
    } else {
        [0.0, 0.0, 1.0]
    };
    let across = cross([0.0, 1.0, 0.0], to_eye);
    let right0 = if length(across) > 1e-4 {
        normalize(across)
    } else {
        [1.0, 0.0, 0.0]
    };
    let up0 = cross(to_eye, right0);
    // At least so many pixels across, fainter.
    let c0 = frame.clip(pos);
    if c0[3] <= 1e-6 {
        return None;
    }
    let c1 = frame.clip(add(pos, scale(up0, size)));
    let mut shown = 1.0;
    if c1[3] > 1e-6 {
        let pixels = (c1[1] / c1[3] - c0[1] / c0[3]).abs() * 0.5 / frame.occlusion[2];
        if pixels < MIN_PARTICLE_PIXELS && pixels > 0.0 {
            let k = MIN_PARTICLE_PIXELS / pixels;
            size *= k;
            shown = 1.0 / (k * k);
        }
    }
    // Stretched along its motion across the view, or turning.
    let across_view = sub(vel, scale(to_eye, dot(vel, to_eye)));
    let moving = length(across_view);
    let (right, up, tall) = if stretch > 0.0 && moving > 1e-4 {
        let up = scale(across_view, 1.0 / moving);
        (cross(up, to_eye), up, size + stretch * moving)
    } else {
        let turn = if random(h, 6) < 0.5 { -1.0 } else { 1.0 };
        let angle = TAU * random(h, 5) + spin * age * turn;
        let (s, k) = angle.sin_cos();
        (
            add(scale(right0, k), scale(up0, s)),
            sub(scale(up0, k), scale(right0, s)),
            size,
        )
    };
    let world = add(
        add(pos, scale(right, local[0] * size)),
        scale(up, local[1] * tall),
    );
    // Its flipbook frame: over its life, or looped at a rate from a random
    // one.
    let [_, _, frames, fps] = p.flipbook;
    let frame_at = if fps > 0.0 {
        wrap(age * fps + (random(h, 7) * frames).floor(), frames.max(1.0))
    } else {
        t * (frames - 1.0).max(0.0)
    };
    // Faded in and out.
    let [_, _, fade_in, fade_out] = p.life;
    let rise = if fade_in > 0.0 {
        (t / fade_in).min(1.0)
    } else {
        1.0
    };
    let fall = if fade_out > 0.0 {
        ((1.0 - t) / fade_out).min(1.0)
    } else {
        1.0
    };
    Some(ParticleVertex {
        world,
        corner: [(local[0] + 1.0) * 0.5, (1.0 - local[1]) * 0.5],
        right,
        life: [t, frame_at, shown * rise.min(fall), 0.0],
    })
}

/// How far from the eye along `v` (toward it, a unit vector) the view's
/// depth at the texel holding `here` lies; `None` where nothing lies
/// there.
pub(super) fn depth_along(
    frame: &FrameUniforms,
    tex: &dyn SceneTextures,
    here: [f32; 2],
    texel: [f32; 2],
    eye: [f32; 3],
    v: [f32; 3],
) -> Option<f32> {
    let held = depth_at(tex, here, texel);
    let ce = frame.clip(eye);
    let ahead = frame.clip(sub(eye, v));
    let vd: [f32; 4] = core::array::from_fn(|i| ahead[i] - ce[i]);
    let den = vd[2] - held * vd[3];
    (held > 1e-7 && den.abs() > 1e-12).then(|| (held * ce[3] - ce[2]) / den)
}

/// The color of particle fragment `f` of particles `p`, premultiplied:
/// `f.uv` its corner, `f.normal` its quad's right axis, `f.tangent` its
/// life ([`ParticleVertex::life`]), `f.color` its emitter's tint.
///
/// Its color runs from its birth's to its death's over its life, times its
/// flipbook's frame (texture slot 0, the two frames about it mixed), or a
/// soft disc without one; it fades where it nears what lies behind it
/// within `soft` (the view's depth, slot 9). A lit share is lit as a ball
/// facing the eye by the sun (one tap of the shadow atlas, slot 6, wrapped)
/// and the sky, the rest glows; all of it times `emission`, exposed,
/// tone mapped and fogged as a mesh is; tone mapped, what it glows past
/// white raises its coverage instead. An additive share adds its light
/// without covering what lies behind.
pub fn shade_particle(
    frame: &FrameUniforms,
    p: &ParticleUniforms,
    f: &MeshFragment,
    tex: &dyn SceneTextures,
) -> Option<[f32; 4]> {
    let [t, frame_at, shown, _] = f.tangent;
    let q = [f.uv[0] * 2.0 - 1.0, 1.0 - f.uv[1] * 2.0];
    let r2 = q[0] * q[0] + q[1] * q[1];
    let [columns, rows, frames, fps] = p.flipbook;
    let texel = if columns > 0.0 {
        let f0 = frame_at.floor();
        let blend = frame_at - f0;
        let f1 = if fps > 0.0 {
            wrap(f0 + 1.0, frames.max(1.0))
        } else {
            (f0 + 1.0).min((frames - 1.0).max(0.0))
        };
        let cell = |k: f32| {
            let column = wrap(k, columns);
            let row = (k / columns).floor();
            [(column + f.uv[0]) / columns, (row + f.uv[1]) / rows]
        };
        let a = tex.sample(FLIPBOOK_SLOT, cell(f0), [0.0; 2], [0.0; 2]);
        let b = tex.sample(FLIPBOOK_SLOT, cell(f1), [0.0; 2], [0.0; 2]);
        core::array::from_fn(|i| a[i] + (b[i] - a[i]) * blend)
    } else {
        let s = (1.0 - r2).clamp(0.0, 1.0);
        [1.0, 1.0, 1.0, s * s]
    };
    let tint_a = f.color[3];
    if tint_a <= 0.0 {
        return None;
    }
    let color: [f32; 4] = core::array::from_fn(|i| p.birth[i] + (p.death[i] - p.birth[i]) * t);
    let mut alpha = color[3] * texel[3] * shown * tint_a;
    let eye = [frame.camera[0], frame.camera[1], frame.camera[2]];
    let to = sub(eye, f.world);
    let dist = length(to).max(1e-6);
    let to_eye = scale(to, 1.0 / dist);
    let [emission, lit, soft, additive] = p.look;
    if soft > 0.0 {
        let texel = [frame.occlusion[1], frame.occlusion[2]];
        let here = [f.pixel[0] * texel[0], f.pixel[1] * texel[1]];
        if let Some(behind) = depth_along(frame, tex, here, texel, eye, to_eye) {
            alpha *= ((behind - dist) / soft).clamp(0.0, 1.0);
        }
    }
    if alpha <= 0.0 {
        return None;
    }
    let mut rgb: [f32; 3] =
        core::array::from_fn(|i| color[i] * texel[i] * (f.color[i] / tint_a) * emission);
    if lit > 0.0 {
        let right = normalize(f.normal);
        let up = cross(to_eye, right);
        let z = (1.0 - r2).max(0.0).sqrt();
        let n = normalize(add(
            add(scale(right, q[0]), scale(up, q[1])),
            scale(to_eye, z),
        ));
        let l = [frame.light_dir[0], frame.light_dir[1], frame.light_dir[2]];
        let sun = frame.light_dir[3];
        let shadow = if sun > 0.0 {
            sun_reach(frame, f.world, tex, SHADOW_SLOT)
        } else {
            0.0
        };
        let wrap = ((dot(n, l) + 0.5) / 1.5).max(0.0);
        let sky = sh_irradiance(&frame.sh, n);
        for (i, c) in rgb.iter_mut().enumerate() {
            let light = frame.light_color[i] * sun * shadow * wrap + sky[i] * frame.ambient[0];
            *c *= 1.0 - lit + lit * light;
        }
    }
    let hdr = frame.past_white();
    let exposed = rgb.map(|v| v * frame.camera[3]);
    let mut c = exposed;
    if !hdr {
        // A picture that cannot hold past white spends a glow's excess on
        // its coverage, so a small bright spark keeps its light.
        c = tonemap(c);
        let peak = exposed[0].max(exposed[1]).max(exposed[2]);
        let held = c[0].max(c[1]).max(c[2]);
        if peak > held && held > 1e-4 {
            alpha = (alpha * peak / held).min(1.0);
        }
    }
    let fog = fog_amount(frame, dist, eye[1], f.world[1]);
    for (i, v) in c.iter_mut().enumerate() {
        *v += (frame.fog[i] - *v) * fog;
    }
    let c = c.map(|v| v.clamp(0.0, if hdr { PAST_WHITE } else { 1.0 }));
    Some([
        c[0] * alpha,
        c[1] * alpha,
        c[2] * alpha,
        alpha * (1.0 - additive),
    ])
}
