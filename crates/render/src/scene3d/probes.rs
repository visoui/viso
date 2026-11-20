//! Irradiance probes over a still world: cascades of probes about the eye,
//! each the light that reaches it from every way, the sky's where nothing
//! stands in the way and what a surface returns of the sun and of the
//! probes' own light where something does (so the light bounces as many
//! times as the probes are traced), as a first-order spherical harmonic
//! the mesh programs read in place of the environment's diffuse light.
//!
//! The probes are traced on the CPU against a [`ProbeWorld`] (a
//! [`BakeScene`]'s triangles, or a [`VoxelScene`](super::VoxelScene)'s
//! clipmap about the eye for a world too large or too lively for one) in
//! batches of a budget a call, those the eye moved onto, a new light or a
//! moved object ([`touch`](Probes::touch)) made stale first; a probe traced
//! as often as it settles at is traced no more, so a still world under a
//! still light costs nothing.
//!
//! Or traced on the device against a [`TracedWorld`]
//! ([`trace_on_device`](Probes::trace_on_device)): the same probes picked
//! the same way, each call a batch the next frame holding the probes
//! traces (its rays, their gathering into the probes' light and the light
//! packed for the mesh programs, as the CPU gathers and packs it), the
//! probes' light kept on the device.

use std::collections::VecDeque;
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};

use viso_gpu::scene::{
    LIGHT_MAP_HEIGHT, MAX_PROBES, PROBE_CASCADES, PROBE_CLEARED, PROBE_KEPT, PROBE_MAX_BATCH,
    PROBE_MAX_RAYS, PROBE_TEXELS, TraceUniforms, pack_probe_ratio, probe_irradiance, sh_irradiance,
};

use super::bake::{BakeScene, frame, sample};
use super::trace::TracedWorld;

type V3 = [f32; 3];

/// What a ray of a probe met: how far along it, the surface's unit normal
/// there, its diffuse color (linear), and whether the ray met its back.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct ProbeHit {
    pub distance: f32,
    pub normal: [f32; 3],
    pub albedo: [f32; 3],
    pub back: bool,
}

/// A world the probes trace their rays through.
pub trait ProbeWorld: Sync {
    /// The first surface along unit `dir` from `from`, a probe's place;
    /// `None` where the ray leaves the world.
    fn hit(&self, from: [f32; 3], dir: [f32; 3]) -> Option<ProbeHit>;

    /// Whether a ray off the surface at `at` facing unit `normal` leaves
    /// the world along unit `dir` unmet.
    fn open(&self, at: [f32; 3], normal: [f32; 3], dir: [f32; 3]) -> bool;
}

impl ProbeWorld for BakeScene {
    fn hit(&self, from: [f32; 3], dir: [f32; 3]) -> Option<ProbeHit> {
        let (t, tri) = self.nearest(from, dir, -0.5 * self.offset(), f32::MAX)?;
        let (n, albedo) = self.face(tri);
        Some(ProbeHit {
            distance: t,
            normal: n,
            albedo,
            back: dot(n, dir) > 0.0,
        })
    }

    fn open(&self, at: [f32; 3], normal: [f32; 3], dir: [f32; 3]) -> bool {
        let lift = self.offset();
        let from = add(at, scale(normal, lift));
        self.cast(from, dir, -0.5 * lift, f32::MAX, true) == f32::MAX
    }
}

/// The light the probes gather: the sun toward unit `toward` of color
/// `sun` (linear, its intensity in), and the sky's irradiance over π as
/// nine spherical harmonic terms (an [`Environment`](super::Environment)'s
/// [`harmonics`](super::Environment::harmonics)), scaled by `ambient`, as
/// the frame's [`Lighting`](super::Lighting) scales it.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct ProbeLight {
    pub toward: [f32; 3],
    pub sun: [f32; 3],
    pub sky: [[f32; 4]; 9],
    pub ambient: f32,
}

impl ProbeLight {
    /// The light of `lighting`'s sun and of `environment`'s sky (a frame
    /// that names none lights by [`Lighting::sky_environment`](super::Lighting::sky_environment)).
    pub fn of(lighting: &super::Lighting, environment: &super::Environment) -> ProbeLight {
        let d = lighting.direction;
        let l = (d.x * d.x + d.y * d.y + d.z * d.z).sqrt().max(1e-6);
        ProbeLight {
            toward: [d.x / l, d.y / l, d.z / l],
            sun: lighting.color.map(|c| c * lighting.intensity),
            sky: *environment.harmonics(),
            ambient: lighting.ambient,
        }
    }
}

/// A spherical harmonic's first band constant and its second's.
const Y0: f32 = 0.282_095;
const Y1: f32 = 0.488_603;

/// One probe: the radiance it has gathered as first-order spherical
/// harmonic terms, per channel (constant, then `x`, `y`, `z`), averaged
/// over its traces.
#[derive(Debug, Clone, Copy, Default)]
struct Probe {
    /// The cell it stands at.
    cell: [i32; 3],
    sh: [[f32; 4]; 3],
    /// How many times it has been traced since it last went stale.
    traces: u32,
    /// Whether it stands inside geometry: what its rays met was the back
    /// of a surface too often.
    inside: bool,
}

#[derive(Debug, Clone)]
struct Cascade {
    spacing: f32,
    /// Its least cell.
    lo: [i32; 3],
    probes: Vec<Probe>,
}

/// Cascades of irradiance probes about the eye over a still world, traced a
/// budget at a time ([`trace`](Self::trace)) and handed to a frame as a
/// [`ProbeGrid`] ([`grid`](Self::grid)).
#[derive(Debug, Clone)]
pub struct Probes {
    counts: [u32; 3],
    cascades: Vec<Cascade>,
    /// Rays a probe a trace.
    rays: u32,
    /// The traces after which a probe settles.
    settle: u32,
    light: Option<ProbeLight>,
    /// Where the next trace's search for a stale probe starts.
    cursor: usize,
    grid: Option<Arc<ProbeGrid>>,
    /// Whether it is traced on the device, and what it handed the device
    /// (none in a copy, which traces its probes anew).
    on_device: bool,
    device: DeviceSide,
}

/// The batches the probes traced on the device handed frames: the last
/// [`KEPT_STEPS`], in order.
#[derive(Debug, Default)]
struct DeviceSide(Option<DeviceTrace>);

impl Clone for DeviceSide {
    fn clone(&self) -> DeviceSide {
        DeviceSide(None)
    }
}

#[derive(Debug)]
struct DeviceTrace {
    owner: Arc<()>,
    id: u64,
    serial: u64,
    steps: VecDeque<Arc<ProbeStep>>,
    /// Whether probes moved onto new cells since the last step.
    moved: bool,
    world: Option<Arc<TracedWorld>>,
}

/// The steps a [`Probes`] traced on the device keeps for the frames to
/// come: a frame a step behind them all at most this far takes them all.
const KEPT_STEPS: usize = 32;

/// One batch of probes traced on the device: its block, its probes' rows
/// (two texels each: where it stands and its cascade, its slot and its
/// traces before) and what each probe does in it.
#[derive(Debug)]
pub(crate) struct ProbeStep {
    pub(crate) serial: u64,
    pub(crate) world: Option<Arc<TracedWorld>>,
    pub(crate) block: TraceUniforms,
    pub(crate) list: Vec<[f32; 4]>,
    pub(crate) info: Vec<[f32; 4]>,
}

impl ProbeStep {
    /// The probes it traces.
    pub(crate) fn rows(&self) -> u32 {
        (self.list.len() / 2) as u32
    }
}

/// What a grid of probes traced on the device hands the device.
#[derive(Debug)]
pub(crate) struct DeviceProbes {
    /// Alive while the probes are.
    pub(crate) owner: std::sync::Weak<()>,
    pub(crate) id: u64,
    pub(crate) steps: Vec<Arc<ProbeStep>>,
}

static NEXT_DEVICE: AtomicU64 = AtomicU64::new(1);

/// The probes as a frame reads them ([`SceneFrame::probes`](super::SceneFrame::probes)):
/// their texels and where they stand. One grid stands for one state of the
/// probes; a frame holding the same grid uploads nothing.
#[derive(Debug)]
pub struct ProbeGrid {
    pub(crate) texels: Vec<[f32; 4]>,
    pub(crate) uniforms: [[f32; 4]; PROBE_CASCADES + 1],
    pub(crate) key: u64,
    /// Where the probes are traced on the device: what it traces (and
    /// `texels` empty).
    pub(crate) device: Option<DeviceProbes>,
}

impl PartialEq for ProbeGrid {
    fn eq(&self, other: &ProbeGrid) -> bool {
        self.key == other.key
    }
}

static NEXT_GRID: AtomicU64 = AtomicU64::new(1);

impl Probes {
    /// `cascades` cascades (one to [`PROBE_CASCADES`]) of `counts` probes
    /// along `x`, `y` and `z` (at least two each), the finest `spacing`
    /// world units apart, each next twice as far; as many fewer along `x`
    /// and `z` as keep them within [`MAX_PROBES`]. None is traced yet.
    pub fn new(counts: [u32; 3], spacing: f32, cascades: usize) -> Probes {
        let cascades = cascades.clamp(1, PROBE_CASCADES);
        let mut counts = counts.map(|c| c.max(2));
        while (counts[0] * counts[1] * counts[2]) as usize * cascades > MAX_PROBES {
            let k = if counts[0] >= counts[2] { 0 } else { 2 };
            if counts[k] <= 2 {
                counts[1] = (counts[1] - 1).max(2);
            } else {
                counts[k] -= 1;
            }
        }
        let per = (counts[0] * counts[1] * counts[2]) as usize;
        let spacing = spacing.max(1e-3);
        Probes {
            counts,
            cascades: (0..cascades)
                .map(|c| Cascade {
                    spacing: spacing * (1u32 << c) as f32,
                    lo: [i32::MIN / 2; 3],
                    probes: vec![Probe::default(); per],
                })
                .collect(),
            rays: 96,
            settle: 12,
            light: None,
            cursor: 0,
            grid: None,
            on_device: false,
            device: DeviceSide::default(),
        }
    }

    /// Its probes along `x`, `y` and `z` a cascade.
    pub fn counts(&self) -> [u32; 3] {
        self.counts
    }

    /// Its probes a trace takes, and the traces after which one settles.
    pub fn set_rays(&mut self, rays: u32, settle: u32) {
        self.rays = rays.max(8);
        self.settle = settle.max(1);
    }

    /// Centres each cascade on `eye`, a whole cell at a time; a probe the
    /// move puts at a new cell is traced anew.
    pub fn follow(&mut self, eye: [f32; 3]) {
        let n = self.counts.map(|c| c as i32);
        let mut moved = false;
        for cascade in &mut self.cascades {
            let lo: [i32; 3] =
                core::array::from_fn(|k| (eye[k] / cascade.spacing).floor() as i32 - n[k] / 2);
            if lo == cascade.lo {
                continue;
            }
            cascade.lo = lo;
            moved = true;
            for z in 0..n[2] {
                for y in 0..n[1] {
                    for x in 0..n[0] {
                        let slot = [x, y, z];
                        let cell: [i32; 3] =
                            core::array::from_fn(|k| lo[k] + (slot[k] - lo[k]).rem_euclid(n[k]));
                        let p = &mut cascade.probes[((z * n[1] + y) * n[0] + x) as usize];
                        if p.cell != cell {
                            *p = Probe {
                                cell,
                                ..Probe::default()
                            };
                        }
                    }
                }
            }
        }
        if moved {
            self.grid = None;
            if let Some(d) = &mut self.device.0 {
                d.moved = true;
            }
        }
    }

    /// Makes the probes about the box `lo..hi` stale, nearest first on the
    /// next [`trace`](Self::trace): where something moved, appeared or went
    /// (as [`VoxelScene::update`](super::VoxelScene::update) reports). They
    /// keep the light they hold until traced again.
    pub fn touch(&mut self, lo: [f32; 3], hi: [f32; 3]) {
        let mut touched = false;
        for cascade in &mut self.cascades {
            if cascade.lo[0] == i32::MIN / 2 {
                continue;
            }
            // The light changes most within a couple of cells of it.
            let reach = 2.0 * cascade.spacing;
            let from: [i32; 3] =
                core::array::from_fn(|k| ((lo[k] - reach) / cascade.spacing).floor() as i32);
            let to: [i32; 3] =
                core::array::from_fn(|k| ((hi[k] + reach) / cascade.spacing).ceil() as i32);
            for p in &mut cascade.probes {
                if (0..3).all(|k| p.cell[k] >= from[k] && p.cell[k] <= to[k]) {
                    p.traces = p.traces.min(1);
                    touched = true;
                }
            }
        }
        if touched {
            self.grid = None;
        }
    }

    /// Whether every probe has settled under the light it was last traced
    /// by.
    pub fn settled(&self) -> bool {
        self.light.is_some()
            && self
                .cascades
                .iter()
                .all(|c| c.probes.iter().all(|p| p.traces >= self.settle))
    }

    /// Traces up to `budget` probes not yet settled against `world` under
    /// `light`, the finest cascade's first; how many it traced. A light
    /// other than the last makes every probe stale, and they converge to it
    /// over a few traces.
    pub fn trace<W: ProbeWorld>(&mut self, world: &W, light: &ProbeLight, budget: usize) -> usize {
        if self.on_device {
            self.on_device = false;
            self.device = DeviceSide::default();
            self.restart();
        }
        let picked = self.pick(light, budget);
        if picked.is_empty() {
            return 0;
        }
        let per = self.cascades[0].probes.len();
        let uniforms = self.uniforms();
        let mut gathered = vec![([[0.0f32; 4]; 3], false); picked.len()];
        let this = &*self;
        super::bake::parallel(&mut gathered, 1, |start, chunk| {
            for (k, out) in chunk.iter_mut().enumerate() {
                let i = picked[start + k];
                *out = this.gather(world, light, &uniforms, i / per, i % per);
            }
        });
        for (&i, (sh, inside)) in picked.iter().zip(gathered) {
            let p = &mut self.cascades[i / per].probes[i % per];
            let w = 1.0 / (p.traces + 1) as f32;
            for (old, new) in p.sh.iter_mut().zip(sh) {
                for (o, n) in old.iter_mut().zip(new) {
                    *o += (n - *o) * w;
                }
            }
            p.inside = inside;
            p.traces += 1;
        }
        self.grid = None;
        picked.len()
    }

    /// Traces up to `budget` (at most [`PROBE_MAX_BATCH`]) probes not yet
    /// settled on the device against `world` under `light`, picked as
    /// [`trace`](Self::trace) picks them; how many. The next frame holding
    /// its [`grid`](Self::grid) traces them, up to four such calls a frame
    /// (the rest the frames after); a frame the device of which cannot
    /// draw into float textures holds none of their light. Tracing on the
    /// device after the CPU, or on the CPU after it, traces every probe
    /// anew; [`irradiance`](Self::irradiance) answers only of the CPU's.
    pub fn trace_on_device(
        &mut self,
        world: &Arc<TracedWorld>,
        light: &ProbeLight,
        budget: usize,
    ) -> usize {
        if !self.on_device || self.device.0.is_none() {
            self.on_device = true;
            self.restart();
            self.device = DeviceSide(Some(DeviceTrace {
                owner: Arc::new(()),
                id: NEXT_DEVICE.fetch_add(1, Ordering::Relaxed),
                serial: 0,
                steps: VecDeque::new(),
                moved: true,
                world: None,
            }));
        }
        let picked = self.pick(light, budget.min(PROBE_MAX_BATCH as usize));
        if picked.is_empty() {
            return 0;
        }
        let per = self.cascades[0].probes.len();
        let mut list = Vec::with_capacity(picked.len() * 2);
        for &i in &picked {
            let (c, slot) = (i / per, i % per);
            let cascade = &self.cascades[c];
            let p = &cascade.probes[slot];
            let origin = p.cell.map(|v| v as f32 * cascade.spacing);
            list.push([origin[0], origin[1], origin[2], c as f32]);
            list.push([slot as f32, p.traces as f32, 0.0, 0.0]);
        }
        let step = self.step(Some(world), light, list, &picked);
        for &i in &picked {
            self.cascades[i / per].probes[i % per].traces += 1;
        }
        self.push_step(step);
        self.grid = None;
        picked.len()
    }

    /// Every probe untraced.
    fn restart(&mut self) {
        for c in &mut self.cascades {
            for p in &mut c.probes {
                p.traces = 0;
            }
        }
        self.grid = None;
    }

    /// A step of the device's: `list` the rows of the probes `picked`
    /// traces, the others kept or, never traced, cleared.
    fn step(
        &mut self,
        world: Option<&Arc<TracedWorld>>,
        light: &ProbeLight,
        list: Vec<[f32; 4]>,
        picked: &[usize],
    ) -> ProbeStep {
        let per = self.cascades[0].probes.len();
        let mut info = vec![PROBE_CLEARED; MAX_PROBES];
        for (c, cascade) in self.cascades.iter().enumerate() {
            for (slot, p) in cascade.probes.iter().enumerate() {
                if p.traces > 0 {
                    info[c * per + slot] = PROBE_KEPT;
                }
            }
        }
        for (row, &i) in picked.iter().enumerate() {
            info[i] = row as f32;
        }
        let d = self.device.0.as_mut().expect("on the device");
        if let Some(w) = world {
            d.world = Some(Arc::clone(w));
        }
        d.serial += 1;
        d.moved = false;
        let (world, serial) = (d.world.clone(), d.serial);
        let mut block = TraceUniforms::default();
        for (c, u) in self.uniforms().iter().enumerate() {
            block.inv_view_proj[c * 4..c * 4 + 4].copy_from_slice(u);
        }
        block.eye = [
            self.rays.min(PROBE_MAX_RAYS) as f32,
            (self.cascades.len() - 1) as f32,
            0.0,
            0.0,
        ];
        let t = light.toward;
        block.sun = [t[0], t[1], t[2], 0.0];
        block.light = [light.sun[0], light.sun[1], light.sun[2], light.ambient];
        block.sky = light.sky;
        if let Some(w) = &world {
            block.world = [w.first as f32, 0.0, w.lift, w.rows as f32];
        }
        ProbeStep {
            serial,
            world,
            block,
            list,
            info: info.as_chunks::<4>().0.to_vec(),
        }
    }

    fn push_step(&mut self, step: ProbeStep) {
        let d = self.device.0.as_mut().expect("on the device");
        if d.steps.len() == KEPT_STEPS {
            d.steps.pop_front();
        }
        d.steps.push_back(Arc::new(step));
    }

    /// The probes a trace under `light` takes, up to `budget`: the stale
    /// ones from the cursor on, round the probes once, those holding
    /// nothing or touched first. A light other than the last makes every
    /// probe stale.
    fn pick(&mut self, light: &ProbeLight, budget: usize) -> Vec<usize> {
        if self.light.as_ref() != Some(light) {
            let again = self.settle.min(2);
            for c in &mut self.cascades {
                for p in &mut c.probes {
                    p.traces = p.traces.min(again);
                }
            }
            self.light = Some(*light);
        }
        if self.cascades[0].lo[0] == i32::MIN / 2 {
            return Vec::new();
        }
        let per = self.cascades[0].probes.len();
        let total = per * self.cascades.len();
        let mut picked = Vec::with_capacity(budget.min(total));
        let start = self.cursor % total;
        let mut at = start;
        for first in [true, false] {
            at = start;
            for _ in 0..total {
                if picked.len() >= budget {
                    break;
                }
                let traces = self.cascades[at / per].probes[at % per].traces;
                if traces < self.settle && (traces <= 1) == first {
                    picked.push(at);
                }
                at = (at + 1) % total;
            }
        }
        if !picked.is_empty() {
            self.cursor = at;
        }
        picked
    }

    /// The radiance probe `slot` of cascade `c` gathers in one trace, and
    /// whether it stands inside geometry.
    fn gather<W: ProbeWorld>(
        &self,
        world: &W,
        light: &ProbeLight,
        uniforms: &[[f32; 4]; PROBE_CASCADES + 1],
        c: usize,
        slot: usize,
    ) -> ([[f32; 4]; 3], bool) {
        let cascade = &self.cascades[c];
        let probe = &cascade.probes[slot];
        let origin = probe.cell.map(|v| v as f32 * cascade.spacing);
        let seed = (slot as u32 ^ (c as u32) << 20).wrapping_mul(0x2545_F491) ^ probe.traces;
        let mut sh = [[0.0f32; 4]; 3];
        let mut back = 0;
        let toward = light.toward;
        let sky = |d: V3| sh_irradiance(&light.sky, d).map(|v| v * light.ambient);
        for k in 0..self.rays {
            let (u, v) = sample(k, seed);
            let z = 1.0 - 2.0 * u;
            let r = (1.0 - z * z).max(0.0).sqrt();
            let (s, co) = (v * core::f32::consts::TAU).sin_cos();
            let dir = [r * co, r * s, z];
            let radiance = match world.hit(origin, dir) {
                None => sky(dir),
                Some(met) => {
                    let (n, albedo) = (met.normal, met.albedo);
                    if met.back {
                        back += 1;
                        continue;
                    }
                    let hit = add(origin, scale(dir, met.distance));
                    let nl = dot(n, toward);
                    let sun = if nl > 0.0 && world.open(hit, n, toward) {
                        nl
                    } else {
                        0.0
                    };
                    // What the probes hold there: none yet within them (the
                    // light builds up a bounce a trace); past them, the sky
                    // along one ray off the surface where it gets out.
                    let fetch = |i: usize| self.texel(i);
                    let (held, share) =
                        probe_irradiance(uniforms, fetch, hit, n).unwrap_or(([0.0; 3], 0.0));
                    let rest = (share < 1.0).then(|| {
                        if self.holds(hit) {
                            return [0.0; 3];
                        }
                        let (u, v) = sample(k, seed ^ 0x68e3_1da4);
                        let (t, b) = frame(n);
                        let r = u.sqrt();
                        let (s, c) = (v * core::f32::consts::TAU).sin_cos();
                        let up = (1.0 - u).max(0.0).sqrt();
                        let out = add(add(scale(t, r * c), scale(b, r * s)), scale(n, up));
                        if world.open(hit, n, out) {
                            sky(out)
                        } else {
                            [0.0; 3]
                        }
                    });
                    let rest = rest.unwrap_or([0.0; 3]);
                    let bounce: [f32; 3] =
                        core::array::from_fn(|i| held[i] + rest[i] * (1.0 - share));
                    core::array::from_fn(|i| albedo[i].min(0.95) * (light.sun[i] * sun + bounce[i]))
                }
            };
            for (ch, l) in sh.iter_mut().zip(radiance) {
                ch[0] += l * Y0;
                ch[1] += l * Y1 * dir[0];
                ch[2] += l * Y1 * dir[1];
                ch[3] += l * Y1 * dir[2];
            }
        }
        let k = 4.0 * core::f32::consts::PI / self.rays as f32;
        for ch in &mut sh {
            for v in ch.iter_mut() {
                *v *= k;
            }
        }
        (sh, back * 4 > self.rays)
    }

    /// Whether world point `p` lies within its coarsest cascade.
    fn holds(&self, p: V3) -> bool {
        let c = self.cascades.last().expect("a cascade at least");
        (0..3).all(|k| {
            let cell = (p[k] / c.spacing).floor() as i32;
            cell >= c.lo[k] && cell < c.lo[k] + self.counts[k] as i32
        })
    }

    /// The light map texel `i` of its probes, as the mesh programs read it.
    fn texel(&self, i: usize) -> [f32; 4] {
        let per = self.cascades[0].probes.len();
        let Some(p) = self.cascades.get(i / per).map(|c| &c.probes[i % per]) else {
            return [-1.0, 0.0, 0.0, 0.0];
        };
        if p.inside || p.traces == 0 {
            return [-1.0, 0.0, 0.0, 0.0];
        }
        // The radiance convolved with the cosine, over π: a + b·n, as
        // a · (1 + r·n), `r` the luminance's.
        let a = p.sh.map(|ch| (ch[0] * Y0).max(0.0));
        let luma = |k: usize| 0.2126 * p.sh[0][k] + 0.7152 * p.sh[1][k] + 0.0722 * p.sh[2][k];
        let constant = luma(0) * Y0;
        let k = if constant > 1e-6 {
            2.0 / 3.0 * Y1 / constant
        } else {
            0.0
        };
        [
            a[0],
            a[1],
            a[2],
            pack_probe_ratio([luma(1) * k, luma(2) * k, luma(3) * k]),
        ]
    }

    fn uniforms(&self) -> [[f32; 4]; PROBE_CASCADES + 1] {
        let mut u = [[0.0; 4]; PROBE_CASCADES + 1];
        for (c, cascade) in self.cascades.iter().enumerate() {
            let lo = cascade.lo.map(|v| v as f32);
            u[c] = [lo[0], lo[1], lo[2], cascade.spacing];
        }
        let n = self.counts.map(|c| c as f32);
        u[PROBE_CASCADES] = [n[0], n[1], n[2], 1.0 / LIGHT_MAP_HEIGHT as f32];
        u
    }

    /// The irradiance over π its probes hold at world point `p` facing
    /// unit `n`, as a frame reads it where they stand for all of the light;
    /// `None` where they hold none.
    pub fn irradiance(&self, p: [f32; 3], n: [f32; 3]) -> Option<[f32; 3]> {
        if self.cascades[0].lo[0] == i32::MIN / 2 {
            return None;
        }
        let (light, share) = probe_irradiance(&self.uniforms(), |i| self.texel(i), p, n)?;
        Some(light.map(|v| v / share))
    }

    /// The probes as they stand, for a frame: the same grid until they
    /// change.
    pub fn grid(&mut self) -> Arc<ProbeGrid> {
        if let Some(g) = &self.grid {
            return Arc::clone(g);
        }
        let n = self.cascades.len() * self.cascades[0].probes.len() * PROBE_TEXELS;
        let mut uniforms = self.uniforms();
        if self.cascades[0].lo[0] == i32::MIN / 2 {
            uniforms[PROBE_CASCADES][3] = 0.0;
        }
        // On the device, a step clearing the probes moved onto new cells
        // where none traced them since.
        if self.on_device && self.device.0.as_ref().is_some_and(|d| d.moved) {
            let light = self.light.unwrap_or(ProbeLight {
                toward: [0.0, 1.0, 0.0],
                sun: [0.0; 3],
                sky: [[0.0; 4]; 9],
                ambient: 0.0,
            });
            let step = self.step(None, &light, Vec::new(), &[]);
            self.push_step(step);
        }
        let device = self
            .device
            .0
            .as_ref()
            .filter(|_| self.on_device)
            .map(|d| DeviceProbes {
                owner: Arc::downgrade(&d.owner),
                id: d.id,
                steps: d.steps.iter().cloned().collect(),
            });
        let texels = if device.is_some() {
            Vec::new()
        } else {
            (0..n).map(|i| self.texel(i)).collect()
        };
        let grid = Arc::new(ProbeGrid {
            texels,
            uniforms,
            key: NEXT_GRID.fetch_add(1, Ordering::Relaxed),
            device,
        });
        self.grid = Some(Arc::clone(&grid));
        grid
    }
}

fn add(a: V3, b: V3) -> V3 {
    [a[0] + b[0], a[1] + b[1], a[2] + b[2]]
}

fn scale(a: V3, k: f32) -> V3 {
    [a[0] * k, a[1] * k, a[2] * k]
}

fn dot(a: V3, b: V3) -> f32 {
    a[0] * b[0] + a[1] * b[1] + a[2] * b[2]
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::scene3d::{SceneMesh, SceneVertex, Shape};
    use viso_math::{Mat4, Vec3};

    fn cube() -> SceneMesh {
        let (vertices, indices) = Shape::Cube.geometry();
        let indices: Vec<u32> = indices.into_iter().map(u32::from).collect();
        SceneMesh::new(vertices, &[], &indices)
    }

    fn placed(at: [f32; 3], half: [f32; 3]) -> Mat4 {
        Mat4::from_translation(Vec3::new(at[0], at[1], at[2]))
            .mul(&Mat4::from_scale(Vec3::new(half[0], half[1], half[2])))
    }

    /// A sky of constant radiance `l`.
    fn sky(l: f32) -> [[f32; 4]; 9] {
        let mut sh = [[0.0; 4]; 9];
        sh[0] = [l, l, l, 0.0];
        sh
    }

    fn settle(probes: &mut Probes, world: &BakeScene, light: &ProbeLight) {
        for _ in 0..64 {
            if probes.trace(world, light, usize::MAX) == 0 {
                break;
            }
        }
        assert!(probes.settled());
    }

    #[test]
    fn under_open_sky_a_probe_holds_the_sky() {
        let world = BakeScene::default();
        let mut probes = Probes::new([4, 4, 4], 1.0, 1);
        probes.follow([0.0; 3]);
        let light = ProbeLight {
            toward: [0.0, 1.0, 0.0],
            sun: [0.0; 3],
            sky: sky(0.5),
            ambient: 2.0,
        };
        settle(&mut probes, &world, &light);
        for n in [[0.0, 1.0, 0.0], [1.0, 0.0, 0.0], [0.0, 0.0, -1.0]] {
            let e = probes.irradiance([0.3, 0.2, -0.4], n).expect("inside");
            for v in e {
                assert!((v - 1.0).abs() < 0.05, "{e:?} facing {n:?}");
            }
        }
        // Settled, a trace does nothing; a new light makes them stale.
        assert_eq!(probes.trace(&world, &light, usize::MAX), 0);
        let dimmer = ProbeLight {
            ambient: 1.0,
            ..light
        };
        assert!(probes.trace(&world, &dimmer, usize::MAX) > 0);
        // Outside the cascade, nothing.
        assert!(
            probes
                .irradiance([10.0, 0.0, 0.0], [0.0, 1.0, 0.0])
                .is_none()
        );
    }

    #[test]
    fn a_closed_room_is_dark_and_a_lit_floor_bounces_up_its_color() {
        // A shut box, its faces turned in: the sky never reaches inside it.
        let room = cube();
        let inward: Vec<u32> = room
            .indices()
            .as_chunks::<3>()
            .0
            .iter()
            .flat_map(|t| [t[0], t[2], t[1]])
            .collect();
        let room = SceneMesh::new(room.vertices().to_vec(), &[], &inward);
        let world = BakeScene::new([(&room, placed([0.0, 2.0, 0.0], [4.0, 2.0, 4.0]))]);
        let mut probes = Probes::new([6, 4, 6], 1.0, 1);
        probes.follow([0.0, 2.0, 0.0]);
        let light = ProbeLight {
            toward: [0.3, 1.0, 0.2],
            sun: [3.0; 3],
            sky: sky(1.0),
            ambient: 1.0,
        };
        settle(&mut probes, &world, &light);
        let up = probes
            .irradiance([0.2, 1.5, 0.1], [0.0, 1.0, 0.0])
            .expect("inside");
        assert!(up.iter().all(|&v| v < 0.01), "dark inside: {up:?}");
        // An open red floor in the sun: a white wall above it facing down
        // takes its red.
        let mut floor = cube();
        floor = SceneMesh::new(
            floor.vertices().to_vec(),
            &[[0.9, 0.1, 0.1, 1.0]; 24],
            floor.indices(),
        );
        let world = BakeScene::new([(&floor, placed([0.0, -0.5, 0.0], [20.0, 0.5, 20.0]))]);
        let light = ProbeLight {
            toward: [0.0, 1.0, 0.0],
            sun: [2.0; 3],
            sky: sky(0.0),
            ambient: 1.0,
        };
        let mut probes = Probes::new([6, 4, 6], 1.0, 1);
        probes.follow([0.0, 2.0, 0.0]);
        settle(&mut probes, &world, &light);
        let down = probes
            .irradiance([0.0, 1.5, 0.0], [0.0, -1.0, 0.0])
            .expect("inside");
        // The floor returns 0.9 · 2 of red over the lower hemisphere.
        assert!((down[0] - 1.8).abs() < 0.2 && down[1] < 0.3, "{down:?}");
        let up = probes
            .irradiance([0.0, 1.5, 0.0], [0.0, 1.0, 0.0])
            .expect("inside");
        assert!(up[0] < 0.25, "nothing from above: {up:?}");
    }

    #[test]
    fn a_probe_inside_geometry_counts_for_nothing_and_a_move_retraces_only_new_cells() {
        let block = cube();
        // A solid block about the origin's probe.
        let world = BakeScene::new([(&block, placed([0.0, 0.0, 0.0], [0.3, 0.3, 0.3]))]);
        let mut probes = Probes::new([4, 4, 4], 1.0, 1);
        probes.follow([0.0; 3]);
        let light = ProbeLight {
            toward: [0.0, 1.0, 0.0],
            sun: [0.0; 3],
            sky: sky(1.0),
            ambient: 1.0,
        };
        settle(&mut probes, &world, &light);
        let at = |cell: [i32; 3]| {
            let c = &probes.cascades[0];
            *c.probes
                .iter()
                .find(|p| p.cell == cell)
                .expect("a probe there")
        };
        assert!(at([0, 0, 0]).inside);
        assert!(!at([1, 0, 0]).inside);
        // One cell along x: one face of probes is new.
        probes.follow([1.0, 0.0, 0.0]);
        assert_eq!(probes.trace(&world, &light, usize::MAX), 16);
        let grid = probes.grid();
        assert!(Arc::ptr_eq(&grid, &probes.grid()));
        assert_eq!(grid.texels.len(), 64 * PROBE_TEXELS);
        let _ = SceneVertex::default;
    }

    #[test]
    fn touching_a_box_retraces_the_probes_about_it_first() {
        let world = BakeScene::default();
        let mut probes = Probes::new([8, 2, 8], 1.0, 1);
        probes.follow([0.0; 3]);
        let light = ProbeLight {
            toward: [0.0, 1.0, 0.0],
            sun: [0.0; 3],
            sky: sky(1.0),
            ambient: 1.0,
        };
        settle(&mut probes, &world, &light);
        assert!(probes.settled());
        // A box at a corner of the cells: those within two cells of it go
        // stale, and keep their light meanwhile.
        probes.touch([-4.0, -1.0, -4.0], [-3.5, 0.0, -3.5]);
        assert!(!probes.settled());
        let before = probes.irradiance([-3.5, -0.5, -3.5], [0.0, 1.0, 0.0]);
        assert!(before.is_some());
        let first = probes.trace(&world, &light, 4);
        assert_eq!(first, 4);
        let traced = (0..64)
            .map(|_| probes.trace(&world, &light, usize::MAX))
            .take_while(|&n| n > 0)
            .max()
            .unwrap_or(0);
        // A call traces at most the cells -4..=-1 along x and z of the
        // -4..4 held, both rows of y.
        assert!(traced <= 4 * 4 * 2, "{traced}");
        assert!(probes.settled());
    }
}
