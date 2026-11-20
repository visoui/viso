//! Irradiance probes traced on the device, a batch at a time, in three
//! passes over the world texture the traced view reads:
//!
//! 1. [`ProbeTrace`](super::super::SceneProgram::ProbeTrace): each ray of
//!    each probe of the batch, a texel each (`x` the ray, `y` the probe's
//!    row in the batch's list), its radiance and in alpha `1` where it met
//!    the back of a surface;
//! 2. [`ProbeGather`](super::super::SceneProgram::ProbeGather): each
//!    probe's state, [`PROBE_STATE_TEXELS`] texels (its four spherical
//!    harmonic terms, the three channels each; in the first one's alpha `1`
//!    where it counts), the batch's rays folded into the mean of its traces
//!    so far;
//! 3. [`ProbePack`](super::super::SceneProgram::ProbePack): the states as
//!    the light map's probe texels the mesh programs read
//!    ([`LIGHT_MAP_PROBE_ROW`]), into the probes' own copy (the next
//!    batch's bounce) and into each view's light map.
//!
//! What a probe gathers is what the CPU's probes gather: the same rays (by
//! [`bake_sample`]), the sky past what they meet, the sun and the probes'
//! own light on what they meet.
//!
//! The block ([`TraceUniforms`]) of each pass: `inv_view_proj` the probes'
//! uniforms ([`FrameUniforms::probes`](super::super::FrameUniforms::probes)),
//! `eye` the rays a probe and the coarsest cascade, `sun` the way toward
//! it, `light` its color and the sky's strength, `sky` the sky, `world` the
//! world's, `view` the target's size.

use super::super::{
    LIGHT_MAP_HEIGHT, LIGHT_MAP_PROBE_ROW, LIGHT_MAP_WIDTH, MAX_PROBES, PROBE_CASCADES,
    SceneTextures, light_map_uv, pack_probe_ratio, probe_irradiance, sh_irradiance,
};
use super::{
    LIGHTMAP_BAKED_SLOT, TRACE_TRIANGLE_TEXELS, TraceUniforms, V3, add, bake_sample, cast, cross,
    dot, fetch, pixel_of, scale, trace_frame, unit, xyz,
};

/// The texture slot of a batch's list, two texels a probe in a row each:
/// its place and cascade, then its slot in the cascade and the traces it
/// took before.
pub const PROBE_LIST_SLOT: usize = 0;
/// The texture slot of a batch's rays ([`shade_probe_trace`]'s target).
pub const PROBE_RAYS_SLOT: usize = 1;
/// The texture slot of what each probe does in a gather: its row in the
/// batch's list, `-1` where it holds nothing, `-2` where it keeps what it
/// holds; four probes a texel, [`LIGHT_MAP_WIDTH`] texels a row.
pub const PROBE_INFO_SLOT: usize = 2;
/// The texture slot the probes' states (to gather and to pack) or their
/// packed texels (to trace) are read from.
pub const PROBE_READ_SLOT: usize = LIGHTMAP_BAKED_SLOT;
/// The texels of one probe's state.
pub const PROBE_STATE_TEXELS: usize = 4;
/// The rows of the probes' states, [`LIGHT_MAP_WIDTH`] texels a row.
pub const PROBE_STATE_ROWS: u32 = (MAX_PROBES * PROBE_STATE_TEXELS) as u32 / LIGHT_MAP_WIDTH;
/// The rows of a gather's info.
pub const PROBE_INFO_ROWS: u32 = MAX_PROBES as u32 / 4 / LIGHT_MAP_WIDTH;
/// The most rays a probe takes a trace on the device.
pub const PROBE_MAX_RAYS: u32 = 1024;
/// The most probes one batch traces.
pub const PROBE_MAX_BATCH: u32 = 2048;
/// A gather's info for a probe that holds nothing, and for one that keeps
/// what it holds.
pub const PROBE_CLEARED: f32 = -1.0;
pub const PROBE_KEPT: f32 = -2.0;

const _: () = assert!(PROBE_STATE_ROWS == 32 && PROBE_INFO_ROWS == 2);

/// A spherical harmonic's first band constant and its second's.
const Y0: f32 = 0.282_095;
const Y1: f32 = 0.488_603;

/// The seed of the rays of probe `slot` of cascade `cascade` traced
/// `traces` times before.
#[inline]
pub fn probe_seed(slot: u32, cascade: u32, traces: u32) -> u32 {
    (slot ^ cascade << 20).wrapping_mul(0x2545_F491) ^ traces
}

/// The way ray `k` of a probe of `seed` goes: over the sphere evenly.
#[inline]
pub fn probe_ray(k: u32, seed: u32) -> V3 {
    let (u, v) = bake_sample(k, seed);
    let z = 1.0 - 2.0 * u;
    let r = (1.0 - z * z).max(0.0).sqrt();
    let (s, c) = (v * core::f32::consts::TAU).sin_cos();
    [r * c, r * s, z]
}

fn probes_of(t: &TraceUniforms) -> [[f32; 4]; PROBE_CASCADES + 1] {
    core::array::from_fn(|c| core::array::from_fn(|k| t.inv_view_proj[c * 4 + k]))
}

fn read(tex: &dyn SceneTextures, slot: usize, x: f32, y: f32, w: f32, h: f32) -> [f32; 4] {
    tex.sample(slot, [(x + 0.5) / w, (y + 0.5) / h], [0.0; 2], [0.0; 2])
}

/// The sky's light along unit `d`.
fn sky(t: &TraceUniforms, d: V3) -> V3 {
    sh_irradiance(&t.sky, d).map(|v| v * t.light[3])
}

/// Whether a ray off the surface at `at` facing `n` leaves the world along
/// `dir` unmet.
fn open(t: &TraceUniforms, tex: &dyn SceneTextures, at: V3, n: V3, dir: V3) -> bool {
    let lift = t.world[2];
    cast(
        t,
        tex,
        add(at, scale(n, lift)),
        dir,
        -0.5 * lift,
        f32::MAX,
        true,
    )
    .is_none()
}

/// A [`SceneProgram::ProbeTrace`](super::super::SceneProgram::ProbeTrace)
/// fragment at clip-space point `ndc` of a `t.view[0] × t.view[1]` target:
/// ray `x` of the probe in row `y` of the list in [`PROBE_LIST_SLOT`], the
/// light it brings (the sky's where it meets nothing; where it meets a
/// surface's front, the surface's albedo, at most 0.95, times the sun's
/// light on it and what the probes in [`PROBE_READ_SLOT`] hold there, the
/// sky's off it for the share past them) and `0`, or none and `1` where it
/// meets a back.
pub fn shade_probe_trace(t: &TraceUniforms, ndc: [f32; 2], tex: &dyn SceneTextures) -> [f32; 4] {
    let (w, h) = (t.view[0], t.view[1]);
    let (k, row) = pixel_of(ndc, w, h);
    let place = read(tex, PROBE_LIST_SLOT, 0.0, row, 2.0, h);
    let at = read(tex, PROBE_LIST_SLOT, 1.0, row, 2.0, h);
    let origin = xyz(place);
    let seed = probe_seed(at[0] as u32, place[3] as u32, at[1] as u32);
    let dir = probe_ray(k as u32, seed);
    let rows = t.world[3];
    let lift = t.world[2];
    let Some((d, tri, _, _)) = cast(t, tex, origin, dir, -0.5 * lift, f32::MAX, false) else {
        let s = sky(t, dir);
        return [s[0], s[1], s[2], 0.0];
    };
    let base = t.world[0] + tri * TRACE_TRIANGLE_TEXELS as f32;
    let t0 = fetch(tex, base, rows);
    let e1 = fetch(tex, base + 1.0, rows);
    let e2 = fetch(tex, base + 2.0, rows);
    let n = unit(cross(xyz(e1), xyz(e2)));
    if dot(n, dir) > 0.0 {
        return [0.0, 0.0, 0.0, 1.0];
    }
    let albedo = [t0[3], e1[3], e2[3]];
    let hit = add(origin, scale(dir, d));
    let toward = xyz(t.sun);
    let nl = dot(n, toward);
    let sun = if nl > 0.0 && open(t, tex, hit, n, toward) {
        nl
    } else {
        0.0
    };
    let probes = probes_of(t);
    let inv_height = 1.0 / LIGHT_MAP_HEIGHT as f32;
    let packed = |i: usize| {
        let uv = light_map_uv(
            i + (LIGHT_MAP_PROBE_ROW * LIGHT_MAP_WIDTH) as usize,
            inv_height,
        );
        tex.sample(PROBE_READ_SLOT, uv, [0.0; 2], [0.0; 2])
    };
    let (held, share) = probe_irradiance(&probes, packed, hit, n).unwrap_or(([0.0; 3], 0.0));
    let rest = if share < 1.0 && !holds(t, hit) {
        let (u, v) = bake_sample(k as u32, seed ^ 0x68e3_1da4);
        let (tn, bn) = trace_frame(n);
        let r = u.sqrt();
        let (s, c) = (v * core::f32::consts::TAU).sin_cos();
        let up = (1.0 - u).max(0.0).sqrt();
        let out = add(add(scale(tn, r * c), scale(bn, r * s)), scale(n, up));
        if open(t, tex, hit, n, out) {
            sky(t, out)
        } else {
            [0.0; 3]
        }
    } else {
        [0.0; 3]
    };
    let l: V3 = core::array::from_fn(|i| {
        let bounce = held[i] + rest[i] * (1.0 - share);
        albedo[i].min(0.95) * (t.light[i] * sun + bounce)
    });
    [l[0], l[1], l[2], 0.0]
}

/// Whether world point `p` lies within the coarsest cascade, `t.eye[1]`.
fn holds(t: &TraceUniforms, p: V3) -> bool {
    let c = t.eye[1] as usize;
    let at = c * 4;
    let spacing = t.inv_view_proj[at + 3];
    (0..3).all(|k| {
        let cell = (p[k] / spacing).floor();
        let lo = t.inv_view_proj[at + k];
        cell >= lo && cell < lo + t.inv_view_proj[12 + k]
    })
}

/// A [`SceneProgram::ProbeGather`](super::super::SceneProgram::ProbeGather)
/// fragment at clip-space point `ndc` of the `LIGHT_MAP_WIDTH ×`
/// [`PROBE_STATE_ROWS`] states: term `j` of probe `i` (texel `4i + j`), as
/// the info in [`PROBE_INFO_SLOT`] says: none, as it is in
/// [`PROBE_READ_SLOT`], or the `t.eye[0]` rays of its row in
/// [`PROBE_RAYS_SLOT`] gathered into it, a share
/// of one over its traces so far; the first term's alpha whether it counts
/// (no more than a quarter of its rays met a back).
pub fn shade_probe_gather(t: &TraceUniforms, ndc: [f32; 2], tex: &dyn SceneTextures) -> [f32; 4] {
    let (w, h) = (t.view[0], t.view[1]);
    let (x, y) = pixel_of(ndc, w, h);
    let texel = (y * w + x) as usize;
    let (i, j) = (texel / PROBE_STATE_TEXELS, texel % PROBE_STATE_TEXELS);
    let lw = LIGHT_MAP_WIDTH as usize;
    let info = read(
        tex,
        PROBE_INFO_SLOT,
        ((i / 4) % lw) as f32,
        ((i / 4) / lw) as f32,
        w,
        PROBE_INFO_ROWS as f32,
    )[i % 4];
    if info == PROBE_KEPT {
        return read(tex, PROBE_READ_SLOT, x, y, w, h);
    }
    if info < 0.0 {
        return [0.0; 4];
    }
    let rows = PROBE_MAX_BATCH as f32;
    let place = read(tex, PROBE_LIST_SLOT, 0.0, info, 2.0, rows);
    let at = read(tex, PROBE_LIST_SLOT, 1.0, info, 2.0, rows);
    let traces = at[1];
    let seed = probe_seed(at[0] as u32, place[3] as u32, traces as u32);
    let rays = t.eye[0];
    let mut sum = [0.0f32; 3];
    let mut back = 0.0f32;
    for k in 0..rays as u32 {
        let ray = read(tex, PROBE_RAYS_SLOT, k as f32, info, rays, rows);
        back += ray[3];
        let d = probe_ray(k, seed);
        for c in 0..3 {
            sum[c] += match j {
                0 => ray[c] * Y0,
                _ => ray[c] * Y1 * d[j - 1],
            };
        }
    }
    let k = 4.0 * core::f32::consts::PI / rays;
    let old = if traces > 0.0 {
        read(tex, PROBE_READ_SLOT, x, y, w, h)
    } else {
        [0.0; 4]
    };
    let share = 1.0 / (traces + 1.0);
    let new: V3 = core::array::from_fn(|c| old[c] + (sum[c] * k - old[c]) * share);
    let counts = j != 0 || back * 4.0 <= rays;
    [new[0], new[1], new[2], if counts { 1.0 } else { 0.0 }]
}

/// The light map texel of a probe of state `s`: its irradiance over π as
/// `a · (1 + r·n)`, `[-1, 0, 0, 0]` where it does not count.
pub fn probe_texel(s: &[[f32; 4]; PROBE_STATE_TEXELS]) -> [f32; 4] {
    if s[0][3] < 0.5 {
        return [-1.0, 0.0, 0.0, 0.0];
    }
    let luma = |k: usize| 0.2126 * s[k][0] + 0.7152 * s[k][1] + 0.0722 * s[k][2];
    let constant = luma(0) * Y0;
    let k = if constant > 1e-6 {
        2.0 / 3.0 * Y1 / constant
    } else {
        0.0
    };
    [
        (s[0][0] * Y0).max(0.0),
        (s[0][1] * Y0).max(0.0),
        (s[0][2] * Y0).max(0.0),
        pack_probe_ratio([luma(1) * k, luma(2) * k, luma(3) * k]),
    ]
}

/// A [`SceneProgram::ProbePack`](super::super::SceneProgram::ProbePack)
/// fragment at clip-space point `ndc` of a `LIGHT_MAP_WIDTH ×`
/// [`LIGHT_MAP_HEIGHT`] target: from row [`LIGHT_MAP_PROBE_ROW`], probe
/// `i`'s texel ([`probe_texel`]) of its state in [`PROBE_READ_SLOT`].
pub fn shade_probe_pack(t: &TraceUniforms, ndc: [f32; 2], tex: &dyn SceneTextures) -> [f32; 4] {
    let (w, h) = (t.view[0], t.view[1]);
    let (x, y) = pixel_of(ndc, w, h);
    if y < LIGHT_MAP_PROBE_ROW as f32 {
        return [0.0; 4];
    }
    let i = ((y - LIGHT_MAP_PROBE_ROW as f32) * w + x) as usize;
    let state = core::array::from_fn(|j| {
        let s = i * PROBE_STATE_TEXELS + j;
        let lw = LIGHT_MAP_WIDTH as usize;
        read(
            tex,
            PROBE_READ_SLOT,
            (s % lw) as f32,
            (s / lw) as f32,
            w,
            PROBE_STATE_ROWS as f32,
        )
    });
    probe_texel(&state)
}
