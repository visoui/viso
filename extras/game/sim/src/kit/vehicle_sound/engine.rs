//! A piston engine as a train of exhaust pulses: the crank turns at the
//! engine's rpm and each cylinder fires at its own angle of the cycle (720°
//! four-stroke, 360° two-stroke), so an inline-4's even beat, a cross-plane
//! V8's uneven per-bank burble and a V-twin's lope come out of the firing
//! table. Each firing is a smooth pulse plus blow-down turbulence scaled by
//! the load, varied cycle to cycle; each bank's pulses ring down a header
//! (a lossy comb) into a collector pipe, a muffler of resonant chambers, a
//! load-dependent low-pass and a saturation. Beside the exhaust: induction
//! noise through an intake resonance, valve-train ticks, gear whine, turbo
//! whistle and blow-off, a supercharger's whine, overrun pops, the ignition
//! cut of a gear change and the rev limiter, and the starter motor cranking
//! until the engine catches. An electric motor has its own source: motor
//! orders, the inverter's carrier and reduction-gear whine.

use super::dsp::{
    Color, Comb, DcBlock, Filter, Noise, OnePole, Osc, Pass, Resonator, Rng, Smooth, Wave,
    asym_clip, finite, soft_clip,
};

/// The most cylinders an engine has.
pub const MAX_CYLINDERS: usize = 16;
/// Samples between retunings of the engine's filters.
const RETUNE: u32 = 32;
/// Seconds the starter cranks before the engine catches.
const CATCH: f32 = 0.75;
/// Seconds of ignition cut a gear change makes.
const SHIFT_CUT: f32 = 0.085;

/// What turns the crank.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum EngineKind {
    /// Cylinders firing into an exhaust.
    Piston,
    /// An electric motor through an inverter and a reduction gear.
    Electric,
}

/// A ready-made engine.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum EnginePreset {
    /// A 1.6 l hatchback four, 4-2-1 header.
    Inline4,
    /// The four turbocharged, louder and crackling.
    Inline4Turbo,
    /// A 60° V6, banks alternating.
    V6,
    /// A straight six: smooth, one long collector.
    Inline6,
    /// A cross-plane V8: even overall, uneven per bank — the burble.
    V8CrossPlane,
    /// A flat-plane V8: banks alternating evenly — the scream.
    V8FlatPlane,
    /// A boxer six, high-revving.
    Flat6,
    /// A 3-litre V10 revving past 18 000.
    V10,
    V12,
    /// A turbo-diesel straight six: low redline, knock, a big turbo.
    Diesel6,
    /// An electric motor.
    Electric,
    /// A big four-stroke single.
    Single,
    /// A 45° V-twin, firing at 0° and 315°.
    VTwin,
    /// A superbike's inline four, 14 000 rpm.
    BikeInline4,
    /// A two-stroke kart single, firing every turn.
    TwoStroke,
}

impl EnginePreset {
    pub const ALL: [EnginePreset; 15] = [
        EnginePreset::Inline4,
        EnginePreset::Inline4Turbo,
        EnginePreset::V6,
        EnginePreset::Inline6,
        EnginePreset::V8CrossPlane,
        EnginePreset::V8FlatPlane,
        EnginePreset::Flat6,
        EnginePreset::V10,
        EnginePreset::V12,
        EnginePreset::Diesel6,
        EnginePreset::Electric,
        EnginePreset::Single,
        EnginePreset::VTwin,
        EnginePreset::BikeInline4,
        EnginePreset::TwoStroke,
    ];
}

/// Everything that makes one engine sound like itself.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct EngineSpec {
    pub kind: EngineKind,
    pub cylinders: usize,
    /// 720 for a four-stroke, 360 for a two-stroke.
    pub cycle_deg: f32,
    /// Each firing's crank angle in the cycle, in firing order.
    pub firing: [f32; MAX_CYLINDERS],
    /// The exhaust bank, 0 or 1, of each firing.
    pub bank: [u8; MAX_CYLINDERS],
    pub idle_rpm: f32,
    pub redline_rpm: f32,
    /// A blow-down pulse's width, in crank degrees.
    pub pulse_deg: f32,
    /// Each bank's header round trip, in milliseconds.
    pub header_ms: [f32; 2],
    /// The collector and tail pipe's round trip, in milliseconds.
    pub pipe_ms: f32,
    /// The open end's reflection, negative as a pressure wave inverts there.
    pub reflect: f32,
    /// The muffler's chambers: hertz, resonance and gain.
    pub muffler: [(f32, f32, f32); 3],
    /// The block's and cabin's boom, in hertz.
    pub body_hz: f32,
    pub intake_hz: f32,
    pub intake: f32,
    /// What the exhaust low-pass's corner is scaled by.
    pub brightness: f32,
    pub drive: f32,
    /// Cycle-to-cycle combustion variation, in `[0, 1]`.
    pub roughness: f32,
    /// A big cam's uneven idle, smoothing with revs, in `[0, 1]`.
    pub lope: f32,
    pub crackle: f32,
    pub turbo: f32,
    pub supercharger: f32,
    pub gear_whine: f32,
    /// Valve-train ticks.
    pub mech: f32,
    pub volume: f32,
}

/// Firing angles evenly spaced over `cycle` for `n` cylinders.
fn even(n: usize, cycle: f32) -> [f32; MAX_CYLINDERS] {
    let mut f = [0.0; MAX_CYLINDERS];
    for (i, v) in f.iter_mut().enumerate().take(n) {
        *v = cycle * i as f32 / n as f32;
    }
    f
}

/// Banks alternating firing by firing.
fn alternate(n: usize) -> [u8; MAX_CYLINDERS] {
    let mut b = [0; MAX_CYLINDERS];
    for (i, v) in b.iter_mut().enumerate().take(n) {
        *v = (i % 2) as u8;
    }
    b
}

const fn base() -> EngineSpec {
    EngineSpec {
        kind: EngineKind::Piston,
        cylinders: 4,
        cycle_deg: 720.0,
        firing: [
            0.0, 180.0, 360.0, 540.0, 0.0, 0.0, 0.0, 0.0, 0.0, 0.0, 0.0, 0.0, 0.0, 0.0, 0.0, 0.0,
        ],
        bank: [0, 1, 0, 1, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0],
        idle_rpm: 850.0,
        redline_rpm: 7000.0,
        pulse_deg: 110.0,
        header_ms: [1.6, 1.9],
        pipe_ms: 7.5,
        reflect: -0.55,
        muffler: [(120.0, 3.0, 0.8), (340.0, 4.0, 0.5), (900.0, 3.0, 0.25)],
        body_hz: 85.0,
        intake_hz: 260.0,
        intake: 0.35,
        brightness: 1.0,
        drive: 1.2,
        roughness: 0.06,
        lope: 0.0,
        crackle: 0.15,
        turbo: 0.0,
        supercharger: 0.0,
        gear_whine: 0.1,
        mech: 0.25,
        volume: 1.0,
    }
}

impl Default for EngineSpec {
    fn default() -> EngineSpec {
        base()
    }
}

impl EngineSpec {
    /// The spec of `preset`.
    pub fn preset(preset: EnginePreset) -> EngineSpec {
        let mut s = base();
        match preset {
            EnginePreset::Inline4 => {}
            EnginePreset::Inline4Turbo => {
                s.turbo = 1.0;
                s.crackle = 0.55;
                s.brightness = 1.2;
                s.drive = 1.8;
                s.redline_rpm = 7500.0;
                s.muffler = [(140.0, 3.0, 0.7), (420.0, 3.5, 0.45), (1300.0, 3.0, 0.3)];
            }
            EnginePreset::V6 => {
                s.cylinders = 6;
                s.firing = even(6, 720.0);
                s.bank = alternate(6);
                s.header_ms = [1.8, 2.3];
                s.pulse_deg = 100.0;
                s.muffler = [(110.0, 3.0, 0.8), (310.0, 4.0, 0.5), (1000.0, 3.0, 0.25)];
                s.redline_rpm = 6800.0;
            }
            EnginePreset::Inline6 => {
                s.cylinders = 6;
                s.firing = even(6, 720.0);
                s.bank = alternate(6);
                s.header_ms = [2.4, 2.4];
                s.pipe_ms = 9.0;
                s.pulse_deg = 95.0;
                s.brightness = 1.15;
                s.muffler = [(130.0, 3.0, 0.7), (390.0, 4.5, 0.5), (1400.0, 3.0, 0.3)];
                s.redline_rpm = 7200.0;
            }
            EnginePreset::V8CrossPlane => {
                // Firing order 1-8-4-3-6-5-7-2, the odd bank left: L R R L R
                // L L R.
                s.cylinders = 8;
                s.firing = even(8, 720.0);
                s.bank = [0, 1, 1, 0, 1, 0, 0, 1, 0, 0, 0, 0, 0, 0, 0, 0];
                s.idle_rpm = 750.0;
                s.redline_rpm = 6200.0;
                s.pulse_deg = 125.0;
                s.header_ms = [2.8, 3.3];
                s.pipe_ms = 11.0;
                s.reflect = -0.62;
                s.muffler = [(75.0, 2.5, 1.0), (210.0, 3.0, 0.6), (620.0, 3.0, 0.25)];
                s.body_hz = 60.0;
                s.intake_hz = 180.0;
                s.brightness = 0.8;
                s.drive = 2.2;
                s.roughness = 0.1;
                s.lope = 0.45;
                s.crackle = 0.5;
            }
            EnginePreset::V8FlatPlane => {
                s.cylinders = 8;
                s.firing = even(8, 720.0);
                s.bank = alternate(8);
                s.redline_rpm = 8800.0;
                s.pulse_deg = 100.0;
                s.header_ms = [1.5, 1.7];
                s.pipe_ms = 6.0;
                s.muffler = [(160.0, 2.5, 0.6), (520.0, 3.0, 0.5), (1600.0, 3.0, 0.35)];
                s.brightness = 1.4;
                s.drive = 2.0;
                s.crackle = 0.6;
                s.gear_whine = 0.3;
            }
            EnginePreset::Flat6 => {
                s.cylinders = 6;
                s.firing = even(6, 720.0);
                s.bank = alternate(6);
                s.redline_rpm = 9000.0;
                s.idle_rpm = 950.0;
                s.pulse_deg = 95.0;
                s.header_ms = [1.4, 1.6];
                s.pipe_ms = 5.5;
                s.muffler = [(180.0, 2.5, 0.5), (560.0, 3.5, 0.55), (1700.0, 3.5, 0.35)];
                s.intake_hz = 420.0;
                s.intake = 0.5;
                s.brightness = 1.5;
                s.drive = 1.8;
                s.crackle = 0.45;
                s.gear_whine = 0.45;
                s.mech = 0.35;
            }
            EnginePreset::V10 => {
                s.cylinders = 10;
                s.firing = even(10, 720.0);
                s.bank = alternate(10);
                s.idle_rpm = 4000.0;
                s.redline_rpm = 18_500.0;
                s.pulse_deg = 80.0;
                s.header_ms = [0.9, 1.0];
                s.pipe_ms = 3.0;
                s.reflect = -0.45;
                s.muffler = [(300.0, 2.0, 0.3), (900.0, 2.5, 0.5), (2400.0, 3.0, 0.4)];
                s.body_hz = 140.0;
                s.intake_hz = 700.0;
                s.intake = 0.6;
                s.brightness = 1.9;
                s.drive = 2.4;
                s.roughness = 0.03;
                s.crackle = 0.3;
                s.gear_whine = 0.6;
                s.mech = 0.4;
            }
            EnginePreset::V12 => {
                s.cylinders = 12;
                s.firing = even(12, 720.0);
                s.bank = alternate(12);
                s.redline_rpm = 8500.0;
                s.pulse_deg = 85.0;
                s.header_ms = [1.3, 1.45];
                s.pipe_ms = 6.5;
                s.muffler = [(150.0, 2.5, 0.5), (480.0, 3.0, 0.5), (1500.0, 3.0, 0.35)];
                s.brightness = 1.5;
                s.drive = 1.7;
                s.roughness = 0.03;
                s.crackle = 0.35;
            }
            EnginePreset::Diesel6 => {
                s.cylinders = 6;
                s.firing = even(6, 720.0);
                s.bank = [0; MAX_CYLINDERS];
                s.idle_rpm = 600.0;
                s.redline_rpm = 2600.0;
                s.pulse_deg = 70.0;
                s.header_ms = [3.5, 3.5];
                s.pipe_ms = 14.0;
                s.muffler = [(60.0, 2.5, 1.0), (180.0, 3.0, 0.5), (500.0, 3.0, 0.2)];
                s.body_hz = 45.0;
                s.brightness = 0.7;
                s.drive = 1.5;
                s.roughness = 0.12;
                s.crackle = 0.0;
                s.turbo = 0.8;
                s.mech = 0.9;
            }
            EnginePreset::Electric => {
                s.kind = EngineKind::Electric;
                s.cylinders = 0;
                s.idle_rpm = 0.0;
                s.redline_rpm = 16_000.0;
                s.gear_whine = 0.6;
                s.crackle = 0.0;
                s.mech = 0.2;
            }
            EnginePreset::Single => {
                s.cylinders = 1;
                s.firing = even(1, 720.0);
                s.bank = [0; MAX_CYLINDERS];
                s.idle_rpm = 1300.0;
                s.redline_rpm = 9500.0;
                s.pulse_deg = 150.0;
                s.header_ms = [2.2, 2.2];
                s.pipe_ms = 5.0;
                s.muffler = [(140.0, 2.0, 0.6), (450.0, 3.0, 0.4), (1400.0, 3.0, 0.3)];
                s.body_hz = 110.0;
                s.brightness = 1.1;
                s.drive = 2.5;
                s.roughness = 0.12;
                s.crackle = 0.5;
                s.gear_whine = 0.0;
                s.mech = 0.5;
            }
            EnginePreset::VTwin => {
                s.cylinders = 2;
                s.firing = [0.0; MAX_CYLINDERS];
                s.firing[1] = 315.0;
                s.bank = [0; MAX_CYLINDERS];
                s.idle_rpm = 900.0;
                s.redline_rpm = 5800.0;
                s.pulse_deg = 150.0;
                s.header_ms = [2.6, 3.0];
                s.pipe_ms = 6.0;
                s.muffler = [(90.0, 2.0, 0.9), (260.0, 3.0, 0.5), (800.0, 3.0, 0.3)];
                s.body_hz = 70.0;
                s.brightness = 0.9;
                s.drive = 2.6;
                s.roughness = 0.12;
                s.lope = 0.25;
                s.crackle = 0.6;
                s.gear_whine = 0.0;
                s.mech = 0.6;
            }
            EnginePreset::BikeInline4 => {
                s.cylinders = 4;
                s.firing = even(4, 720.0);
                s.bank = [0; MAX_CYLINDERS];
                s.idle_rpm = 1300.0;
                s.redline_rpm = 14_000.0;
                s.pulse_deg = 95.0;
                s.header_ms = [1.2, 1.2];
                s.pipe_ms = 3.5;
                s.muffler = [(220.0, 2.0, 0.4), (700.0, 3.0, 0.5), (2200.0, 3.0, 0.4)];
                s.intake_hz = 500.0;
                s.intake = 0.6;
                s.brightness = 1.6;
                s.drive = 2.0;
                s.crackle = 0.55;
                s.gear_whine = 0.1;
            }
            EnginePreset::TwoStroke => {
                s.cylinders = 1;
                s.cycle_deg = 360.0;
                s.firing = even(1, 360.0);
                s.bank = [0; MAX_CYLINDERS];
                s.idle_rpm = 2500.0;
                s.redline_rpm = 15_000.0;
                s.pulse_deg = 120.0;
                s.header_ms = [1.8, 1.8];
                s.pipe_ms = 2.6;
                s.reflect = -0.7;
                s.muffler = [(400.0, 2.0, 0.5), (1100.0, 2.5, 0.6), (3000.0, 3.0, 0.3)];
                s.body_hz = 160.0;
                s.intake_hz = 900.0;
                s.intake = 0.5;
                s.brightness = 1.7;
                s.drive = 3.0;
                s.roughness = 0.15;
                s.crackle = 0.2;
                s.gear_whine = 0.0;
                s.mech = 0.3;
            }
        }
        s
    }

    /// An even-firing engine of `n` cylinders, banks alternating, on this
    /// spec's cycle.
    pub fn with_cylinders(mut self, n: usize) -> EngineSpec {
        let n = n.clamp(1, MAX_CYLINDERS);
        self.cylinders = n;
        self.firing = even(n, self.cycle_deg);
        self.bank = alternate(n);
        self
    }

    /// Its values held to the ranges the model is stable over.
    fn sane(mut self) -> EngineSpec {
        self.cylinders = self.cylinders.min(MAX_CYLINDERS);
        self.cycle_deg = if finite(self.cycle_deg, 720.0) <= 540.0 {
            360.0
        } else {
            720.0
        };
        for f in &mut self.firing {
            *f = finite(*f, 0.0).rem_euclid(self.cycle_deg);
        }
        let clamp = |v: f32, low: f32, high: f32, or: f32| finite(v, or).clamp(low, high);
        self.idle_rpm = clamp(self.idle_rpm, 0.0, 30_000.0, 850.0);
        self.redline_rpm = clamp(self.redline_rpm, self.idle_rpm + 1.0, 40_000.0, 7000.0);
        self.pulse_deg = clamp(self.pulse_deg, 20.0, 300.0, 110.0);
        for h in &mut self.header_ms {
            *h = clamp(*h, 0.3, 20.0, 2.0);
        }
        self.pipe_ms = clamp(self.pipe_ms, 0.5, 40.0, 7.5);
        self.reflect = clamp(self.reflect, -0.95, 0.95, -0.55);
        for m in &mut self.muffler {
            *m = (
                clamp(m.0, 20.0, 12_000.0, 200.0),
                clamp(m.1, 0.3, 30.0, 3.0),
                clamp(m.2, 0.0, 4.0, 0.5),
            );
        }
        self.body_hz = clamp(self.body_hz, 20.0, 2000.0, 85.0);
        self.intake_hz = clamp(self.intake_hz, 20.0, 4000.0, 260.0);
        self.intake = clamp(self.intake, 0.0, 2.0, 0.35);
        self.brightness = clamp(self.brightness, 0.2, 4.0, 1.0);
        self.drive = clamp(self.drive, 0.0, 8.0, 1.2);
        self.roughness = clamp(self.roughness, 0.0, 1.0, 0.06);
        self.lope = clamp(self.lope, 0.0, 1.0, 0.0);
        self.crackle = clamp(self.crackle, 0.0, 2.0, 0.15);
        self.turbo = clamp(self.turbo, 0.0, 2.0, 0.0);
        self.supercharger = clamp(self.supercharger, 0.0, 2.0, 0.0);
        self.gear_whine = clamp(self.gear_whine, 0.0, 2.0, 0.1);
        self.mech = clamp(self.mech, 0.0, 2.0, 0.25);
        self.volume = clamp(self.volume, 0.0, 4.0, 1.0);
        self
    }
}

/// What drives the engine, sanitized.
#[derive(Debug, Clone, Copy, PartialEq)]
pub(super) struct Drive {
    pub(super) rpm: f32,
    pub(super) throttle: f32,
    /// −1 (overrun, engine braking) to 1.
    pub(super) load: f32,
    pub(super) gear: i8,
    pub(super) speed: f32,
    pub(super) ignition: bool,
    pub(super) starter: bool,
    /// The turbo's spool when the vehicle says it, in `[0, 1]`.
    pub(super) boost: Option<f32>,
    pub(super) interior: f32,
}

/// Whether the engine is stopped, cranking on its starter, or running.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum State {
    Off,
    Cranking,
    Running,
}

/// One engine sounding.
#[derive(Debug, Clone)]
pub(super) struct Engine {
    spec: EngineSpec,
    rate: f32,
    rng: Rng,
    rpm: Smooth,
    throttle: Smooth,
    load: Smooth,
    drive: Drive,
    state: State,
    /// Whether no input has come yet: the first sets the state outright.
    first: bool,
    crank: f32,
    last_local: [f32; MAX_CYLINDERS],
    amp: [f32; MAX_CYLINDERS],
    cut: [bool; MAX_CYLINDERS],
    pop: [f32; 2],
    headers: [Comb; 2],
    pipe: Comb,
    muffler: [Resonator; 3],
    body: Resonator,
    intake_res: Resonator,
    intake_res2: Resonator,
    bright: Filter,
    tail_hp: DcBlock,
    cabin_lp: OnePole,
    noise: Noise,
    noise2: Noise,
    crack_env: f32,
    crack_hp: OnePole,
    tick_env: f32,
    tick_hp: OnePole,
    overrun_t: f32,
    heat: f32,
    shift_cut: f32,
    limiter_t: f32,
    limiter_cut: bool,
    spool: f32,
    bov_env: f32,
    bov_bp: Filter,
    whistle: Osc,
    whistle_bp: Filter,
    throttle_hist: f32,
    blower: Osc,
    whine: Osc,
    motor: [Osc; 3],
    carrier: Osc,
    starter_t: f32,
    flare: f32,
    starter_osc: Osc,
    retune: u32,
    interior: Smooth,
    /// The rate the coefficients were built at, and their glides.
    tuned_rate: f32,
    rpm_c: f32,
    input_c: f32,
    interior_c: f32,
}

impl Engine {
    /// An engine of `spec` at `rate` hertz, its crank and variation drawn
    /// from `seed`; it allocates its pipes here.
    pub(super) fn new(rate: f32, spec: EngineSpec, seed: u32) -> Engine {
        let rate = finite(rate, 48_000.0).clamp(8_000.0, 384_000.0);
        // Room for the longest pipe at half speed.
        let max = (0.045 * rate * 2.0) as usize;
        Engine::with_pipes(
            rate,
            spec,
            seed,
            [Comb::new(max), Comb::new(max), Comb::new(max)],
        )
    }

    /// Starts over as an engine of `spec` from `seed`, keeping its pipes'
    /// storage: nothing is allocated.
    pub(super) fn reset(&mut self, spec: EngineSpec, seed: u32) {
        let [a, b] = &mut self.headers;
        let pipes = [
            core::mem::replace(a, Comb::empty()),
            core::mem::replace(b, Comb::empty()),
            core::mem::replace(&mut self.pipe, Comb::empty()),
        ];
        *self = Engine::with_pipes(self.rate, spec, seed, pipes.map(Comb::cleared));
    }

    /// An engine on `pipes`: its headers', then its tailpipe's.
    fn with_pipes(rate: f32, spec: EngineSpec, seed: u32, pipes: [Comb; 3]) -> Engine {
        let spec = spec.sane();
        let [header_a, header_b, pipe] = pipes;
        let mut rng = Rng::new(seed.wrapping_mul(0x2545_f491) ^ 0x9e37_79b9);
        let crank = rng.unit() * spec.cycle_deg;
        let noise_seed = seed.wrapping_mul(0x9e37_79b9);
        let mut e = Engine {
            spec,
            rate,
            rng,
            rpm: Smooth::new(spec.idle_rpm),
            throttle: Smooth::new(0.0),
            load: Smooth::new(0.0),
            drive: Drive {
                rpm: spec.idle_rpm,
                throttle: 0.0,
                load: 0.0,
                gear: 0,
                speed: 0.0,
                ignition: true,
                starter: false,
                boost: None,
                interior: 0.0,
            },
            state: State::Running,
            first: true,
            crank,
            last_local: [0.0; MAX_CYLINDERS],
            amp: [1.0; MAX_CYLINDERS],
            cut: [false; MAX_CYLINDERS],
            pop: [0.0; 2],
            headers: [header_a, header_b],
            pipe,
            muffler: [Resonator::new(100.0, 1.0, 0.0, rate); 3],
            body: Resonator::new(80.0, 3.0, 1.0, rate),
            intake_res: Resonator::new(250.0, 4.0, 1.0, rate),
            intake_res2: Resonator::new(700.0, 3.0, 1.0, rate),
            bright: Filter::new(Pass::Low, true),
            tail_hp: DcBlock::default(),
            cabin_lp: OnePole::new(700.0, rate),
            noise: Noise::new(Color::White, noise_seed ^ 0x1234_5678),
            noise2: Noise::new(Color::Pink, noise_seed ^ 0x0bad_cafe),
            crack_env: 0.0,
            crack_hp: OnePole::new(900.0, rate),
            tick_env: 0.0,
            tick_hp: OnePole::new(4000.0, rate),
            overrun_t: 0.0,
            heat: 0.0,
            shift_cut: 0.0,
            limiter_t: 0.0,
            limiter_cut: false,
            spool: 0.0,
            bov_env: 0.0,
            bov_bp: Filter::new(Pass::Band, false),
            whistle: Osc::new(Wave::Sine, 0.0),
            whistle_bp: Filter::new(Pass::Band, false),
            throttle_hist: 0.0,
            blower: Osc::new(Wave::Triangle, 0.0),
            whine: Osc::new(Wave::Sine, 0.0),
            motor: [
                Osc::new(Wave::Sine, 0.0),
                Osc::new(Wave::Sine, 0.3),
                Osc::new(Wave::Triangle, 0.6),
            ],
            carrier: Osc::new(Wave::Sine, 0.0),
            starter_t: 0.0,
            flare: 0.0,
            starter_osc: Osc::new(Wave::Saw, 0.0),
            retune: 0,
            interior: Smooth::new(0.0),
            tuned_rate: 0.0,
            rpm_c: 0.0,
            input_c: 0.0,
            interior_c: 0.0,
        };
        for (m, &(hz, q, g)) in e.muffler.iter_mut().zip(&spec.muffler) {
            *m = Resonator::new(hz, q, g, rate);
        }
        e
    }

    pub(super) fn rate(&self) -> f32 {
        self.rate
    }

    /// Takes the vehicle's latest: the engine glides to it. A gear change
    /// between gears cuts the ignition briefly; the ignition and starter
    /// stop, crank and start it.
    pub(super) fn set(&mut self, drive: Drive) {
        if drive.gear != self.drive.gear && drive.gear != 0 && self.drive.gear != 0 {
            self.shift_cut = SHIFT_CUT;
        }
        let electric = self.spec.kind == EngineKind::Electric;
        let was = self.state;
        self.state = if self.first {
            match (drive.starter && !electric, drive.ignition) {
                (true, _) => State::Cranking,
                (false, true) => State::Running,
                (false, false) => State::Off,
            }
        } else {
            match was {
                State::Running if !drive.ignition => State::Off,
                State::Off if drive.starter && electric && drive.ignition => State::Running,
                State::Off if drive.starter && !electric => State::Cranking,
                State::Cranking if !drive.starter => State::Off,
                state => state,
            }
        };
        if self.state == State::Cranking && (self.first || was != State::Cranking) {
            self.starter_t = 0.0;
        }
        if self.first && self.state != State::Running {
            self.rpm.value = 0.0;
        }
        self.first = false;
        self.drive = drive;
        self.rpm.target = drive.rpm;
        self.throttle.target = drive.throttle;
        self.load.target = drive.load;
        self.interior.target = drive.interior;
    }

    /// Whether the crank turns.
    pub(super) fn turning(&self) -> bool {
        self.state != State::Off || self.rpm.value > 0.0
    }

    /// Whether the starter is cranking it.
    pub(super) fn cranking(&self) -> bool {
        self.state == State::Cranking
    }

    /// Whether it runs on its own.
    pub(super) fn running(&self) -> bool {
        self.state == State::Running
    }

    /// The crank's speed now, in rpm.
    pub(super) fn rpm(&self) -> f32 {
        self.rpm.value
    }

    /// Rebuilds the glides for `rate_eff` when it moved.
    fn glides(&mut self, rate_eff: f32) {
        if rate_eff != self.tuned_rate {
            self.tuned_rate = rate_eff;
            self.rpm_c = Smooth::coef(0.035, rate_eff);
            self.input_c = Smooth::coef(0.02, rate_eff);
            self.interior_c = Smooth::coef(0.2, rate_eff);
            self.retune = 0;
        }
    }

    /// The next sample at `rate_eff`, the rate time runs at (the device
    /// rate over the Doppler shift).
    #[inline]
    pub(super) fn next(&mut self, rate_eff: f32) -> f32 {
        self.glides(rate_eff);
        let dt = 1.0 / rate_eff;
        let throttle = self.throttle.next(self.input_c);
        let load = self.load.next(self.input_c);
        let mut rpm = match self.state {
            State::Running => self.rpm.next(self.rpm_c),
            State::Cranking => {
                self.starter_t += dt;
                let rpm = 200.0 + 40.0 * (self.starter_t * 9.0).sin();
                self.rpm.value = rpm;
                if self.starter_t > CATCH && self.drive.ignition {
                    self.state = State::Running;
                    self.flare = 1.0;
                }
                rpm
            }
            State::Off => {
                // Winds down on its own inertia.
                let rpm = self.rpm.value * (1.0 - dt * 1.2) - dt * 20.0;
                self.rpm.value = rpm.max(0.0);
                self.flare = 0.0;
                self.rpm.value
            }
        };
        if self.flare > 0.0 {
            self.flare = (self.flare - dt * 1.4).max(0.0);
            let f = self.flare;
            rpm = rpm.max(self.spec.idle_rpm * (1.0 + 0.9 * f * f * (1.0 - f) * 6.75));
            self.rpm.value = rpm;
        }
        let x = match self.spec.kind {
            EngineKind::Piston => {
                if rpm <= 0.0 && self.state == State::Off {
                    return 0.0;
                }
                self.piston(rpm, throttle, load, dt, rate_eff)
            }
            EngineKind::Electric => self.electric(rpm, load, dt),
        };
        // A crank barely turning is barely heard.
        let turning = (rpm / 120.0).clamp(0.0, 1.0);
        x * self.spec.volume * turning
    }

    fn tune(&mut self, rate_eff: f32, rpm_norm: f32, load_pos: f32) {
        let s = &self.spec;
        for (m, &(hz, q, g)) in self.muffler.iter_mut().zip(&s.muffler) {
            m.tune(hz, q, rate_eff);
            m.gain = g;
        }
        self.body.tune(s.body_hz, 3.0, rate_eff);
        let ih = s.intake_hz * (0.8 + 0.5 * rpm_norm);
        self.intake_res.tune(ih, 4.0, rate_eff);
        self.intake_res2.tune(ih * 2.7, 3.0, rate_eff);
        let cutoff = s.brightness * (450.0 + 2300.0 * load_pos + 2000.0 * rpm_norm);
        self.bright.set(cutoff, 0.6, rate_eff);
        for (h, &ms) in self.headers.iter_mut().zip(&s.header_ms) {
            h.delay = ms * 0.001 * rate_eff;
            h.feedback = s.reflect;
            h.damp = 0.35;
        }
        self.pipe.delay = s.pipe_ms * 0.001 * rate_eff;
        self.pipe.feedback = s.reflect * 0.6;
        self.pipe.damp = 0.45;
        self.crack_hp.set(900.0, rate_eff);
        self.tick_hp.set(3500.0, rate_eff);
        self.cabin_lp.set(650.0 + 500.0 * load_pos, rate_eff);
    }

    #[inline]
    fn piston(&mut self, rpm: f32, throttle: f32, load: f32, dt: f32, rate_eff: f32) -> f32 {
        let s = self.spec;
        let ignition = self.state == State::Running;
        let starting = self.state == State::Cranking;
        let span = (s.redline_rpm - s.idle_rpm).max(1.0);
        let rpm_norm = ((rpm - s.idle_rpm) / span).clamp(0.0, 1.2);
        let load_pos = load.max(0.0).max(throttle * 0.6);
        if self.retune == 0 {
            self.tune(rate_eff, rpm_norm.min(1.0), load_pos);
        }
        self.retune = (self.retune + 1) % RETUNE;

        // Overrun: the car driving the engine, not a light throttle.
        if throttle < 0.08 && load <= 0.02 && rpm_norm > 0.3 && ignition {
            self.overrun_t += dt;
        } else {
            self.overrun_t = 0.0;
        }
        self.heat += ((load_pos * rpm_norm.min(1.0)) - self.heat) * dt * 0.8;
        if self.shift_cut > 0.0 {
            self.shift_cut -= dt;
        }
        if ignition && rpm >= s.redline_rpm * 0.985 && throttle > 0.4 {
            self.limiter_t += dt;
            // A hard-cut limiter, some 18 times a second.
            self.limiter_cut = (self.limiter_t * 18.0).fract() < 0.5;
        } else {
            self.limiter_t = 0.0;
            self.limiter_cut = false;
        }
        let combustion = if !ignition {
            // Compression alone: cranking or winding down.
            0.06
        } else if self.shift_cut > 0.0 {
            0.04
        } else if throttle < 0.05 && load <= 0.02 && rpm_norm > 0.05 {
            // Overrun: fuel cut, hollow.
            0.13
        } else {
            0.25 + 0.75 * load_pos
        };

        self.crank += rpm * 6.0 * dt;
        let cycle = s.cycle_deg;
        if self.crank >= cycle {
            self.crank -= cycle;
        }
        let mut bank_in = [0.0f32; 2];
        let mut activity = 0.0f32;
        let pw = s.pulse_deg;
        let crackle_chance = s.crackle
            * if self.overrun_t > 0.0 {
                0.35 * (-self.overrun_t / 1.6).exp() * (0.3 + self.heat)
            } else if self.shift_cut > 0.0 {
                0.5
            } else if self.limiter_cut {
                0.25
            } else {
                0.0
            };
        for i in 0..s.cylinders {
            let mut local = self.crank - s.firing[i];
            if local < 0.0 {
                local += cycle;
            }
            if local < self.last_local[i] {
                // Cylinder i fires again: its strength this cycle.
                let lope = s.lope * (1.0 - rpm_norm.min(1.0) * 2.0).max(0.0);
                let r = self.rng.bipolar();
                self.amp[i] = (1.0 + s.roughness * r + lope * self.rng.bipolar() * 1.2).max(0.1);
                self.cut[i] = self.limiter_cut && self.rng.unit() < 0.8;
                if ignition && crackle_chance > 0.0 && self.rng.unit() < crackle_chance {
                    let b = usize::from(s.bank[i].min(1));
                    self.pop[b] = 1.5 + 3.0 * self.rng.unit();
                    self.crack_env = self.crack_env.max(0.5 + 0.5 * self.rng.unit());
                }
                if s.mech > 0.0 {
                    self.tick_env = 1.0;
                }
            }
            self.last_local[i] = local;
            if local < pw {
                let u = local / pw;
                // A fast rise and a slower fall, peaking a third of the way.
                let shape = u * (1.0 - u) * (1.0 - u) * 6.75;
                let strength = if self.cut[i] { 0.03 } else { combustion };
                let b = usize::from(s.bank[i].min(1));
                let turb = 1.0 + self.noise.next() * (0.12 + 0.3 * load_pos);
                bank_in[b] += shape * self.amp[i] * strength * turb;
                activity += shape;
            }
        }
        // A pop: fuel burning late in the hot header.
        for (input, pop) in bank_in.iter_mut().zip(&mut self.pop) {
            if *pop > 0.0 {
                *input += *pop * self.noise.next().abs();
                *pop *= 1.0 - dt * 900.0;
                if *pop < 0.01 {
                    *pop = 0.0;
                }
            }
        }

        let h0 = self.headers[0].process(bank_in[0]);
        let h1 = self.headers[1].process(bank_in[1]);
        let coll = self.pipe.process((h0 + h1) * 0.7);
        let mut m = coll * 0.7;
        for r in &mut self.muffler {
            m += r.process(coll) * 0.6;
        }
        // Loud pulses steepen as they travel: saturated first, so the low-pass
        // after takes the fizz back out.
        let drive = 1.0 + s.drive * (0.3 + 0.7 * load_pos);
        let sat = asym_clip(m * drive * 1.3, 0.12) / drive.sqrt();
        let exhaust = self.tail_hp.process(self.bright.process(sat));
        let boom = self.body.process(bank_in[0] + bank_in[1]);

        let mut crack = 0.0;
        if self.crack_env > 0.001 {
            crack = self.crack_hp.hp(self.noise.next()) * self.crack_env * 0.9;
            self.crack_env *= 1.0 - dt * 160.0;
        }

        let induction = self.noise2.next() * (0.2 + activity * 0.8) * (0.15 + 0.85 * throttle);
        let intake = (self.intake_res.process(induction)
            + 0.4 * self.intake_res2.process(induction))
            * s.intake;

        let mut mech = 0.0;
        if self.tick_env > 0.001 {
            mech = self.tick_hp.hp(self.noise.next()) * self.tick_env * s.mech * 0.08;
            self.tick_env *= 1.0 - dt * 900.0;
        }
        let speed = self.drive.speed.abs();
        let whine_hz = speed * 38.0 + rpm * 0.02;
        let whine = if s.gear_whine > 0.0 && whine_hz > 40.0 {
            self.whine.next(whine_hz, dt)
                * s.gear_whine
                * 0.012
                * (0.4 + 0.6 * (1.0 - throttle))
                * (speed / 40.0).min(1.0)
        } else {
            0.0
        };

        let mut forced = 0.0;
        if s.turbo > 0.0 {
            let target = match self.drive.boost {
                Some(boost) => boost,
                None => ((rpm_norm * 1.3 - 0.15) * load_pos * 1.4).clamp(0.0, 1.0),
            };
            let target = if ignition { target } else { 0.0 };
            let k = if target > self.spool { 1.2 } else { 2.5 };
            self.spool += (target - self.spool) * dt * k;
            // Blow-off: a quick lift with boost up.
            let lift = self.throttle_hist - throttle;
            self.throttle_hist += (throttle - self.throttle_hist) * dt * 6.0;
            if lift > 0.35 && self.spool > 0.3 && self.bov_env < 0.1 {
                self.bov_env = self.spool;
                self.spool *= 0.3;
            }
            let wh = 1600.0 + 6500.0 * self.spool;
            self.whistle_bp.set(wh, 14.0, rate_eff);
            let tone =
                self.whistle.next(wh, dt) * 0.6 + self.whistle_bp.process(self.noise.next()) * 2.0;
            forced += tone * self.spool * self.spool * (0.3 + 0.7 * throttle) * s.turbo * 0.05;
            if self.bov_env > 0.001 {
                let f = 900.0 + 2400.0 * self.bov_env;
                self.bov_bp.set(f, 1.4, rate_eff);
                forced += self.bov_bp.process(self.noise.next()) * self.bov_env * s.turbo * 0.35;
                self.bov_env *= 1.0 - dt * 3.5;
            }
        }
        if s.supercharger > 0.0 {
            let f = rpm / 60.0 * 9.0;
            forced += self.blower.next(f, dt)
                * s.supercharger
                * 0.03
                * (0.2 + 0.8 * throttle)
                * (0.3 + rpm_norm.min(1.0));
        }

        let mut starter = 0.0;
        if starting {
            let f = 150.0 + 20.0 * (self.starter_t * 9.0).sin();
            starter = soft_clip(self.starter_osc.next(f, dt) * 2.0) * 0.06
                + self.tick_hp.hp(self.noise.next()) * 0.01;
        }

        let i = self.interior.next(self.interior_c);
        let outside =
            exhaust + crack * 0.35 + intake * 0.25 + mech + whine + forced + starter + boom * 0.02;
        let inside = self.cabin_lp.lp(exhaust) * 0.8
            + intake * 0.8
            + boom * 0.08
            + mech * 1.6
            + whine * 1.5
            + forced * 0.6
            + starter
            + crack * 0.1;
        (outside * (1.0 - i) + inside * i) * 0.6
    }

    #[inline]
    fn electric(&mut self, rpm: f32, load: f32, dt: f32) -> f32 {
        let s = self.spec;
        let f_m = rpm.max(0.0) / 60.0 * 4.0;
        let norm = (rpm / s.redline_rpm).clamp(0.0, 1.0);
        let effort = load.abs().max(0.15);
        let regen = load < -0.05;
        let mut x = 0.0;
        if f_m > 5.0 {
            x += self.motor[0].next(f_m, dt) * 0.05;
            x += self.motor[1].next(f_m * 2.0, dt) * 0.03;
            x += self.motor[2].next(f_m * 6.0, dt) * 0.012 * effort;
        }
        // The inverter's carrier sings loudest at low speed.
        let carrier_hz = 1800.0 + 1400.0 * norm;
        let carrier = self.carrier.next(carrier_hz, dt) * 0.02 * (1.0 - norm).max(0.15) * effort;
        let g_hz = rpm / 60.0 * 23.0;
        let whine = if g_hz > 40.0 {
            self.whine.next(g_hz, dt)
                * s.gear_whine
                * 0.04
                * (0.3 + 0.7 * norm)
                * if regen { 0.7 } else { 1.0 }
        } else {
            0.0
        };
        let hiss = self.noise2.next() * 0.004 * effort;
        let on = if self.state == State::Running {
            1.0
        } else {
            0.0
        };
        (x * (0.4 + 0.6 * effort) + (carrier + hiss) * on + whine) * 1.3
    }
}
