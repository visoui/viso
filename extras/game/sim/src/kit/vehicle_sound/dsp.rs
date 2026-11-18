//! The small realtime parts the vehicle's sound is built from: noise,
//! band-limited oscillators, one-pole and state-variable filters, resonant
//! bands, glides and a lossy delay-line comb. All of it is plain state; only
//! a comb's line is allocated, once, when it is made.

use alloc::boxed::Box;
use alloc::vec;

pub(super) const TAU: f32 = core::f32::consts::TAU;

/// `value` when it is a number, else `fallback`.
#[inline]
pub(super) fn finite(value: f32, fallback: f32) -> f32 {
    if value.is_finite() { value } else { fallback }
}

/// A smooth limit of `x` to `(-1, 1)`: linear near 0, a Padé `tanh` beyond.
#[inline]
pub(super) fn soft_clip(x: f32) -> f32 {
    let x = x.clamp(-3.0, 3.0);
    x * (27.0 + x * x) / (27.0 + 9.0 * x * x)
}

/// Saturation biased off centre, adding even harmonics.
#[inline]
pub(super) fn asym_clip(x: f32, bias: f32) -> f32 {
    soft_clip(x + bias) - soft_clip(bias)
}

/// A raised-cosine pulse over `u` in `[0, 1)`, 0 outside.
#[inline]
pub(super) fn hann_pulse(u: f32) -> f32 {
    if (0.0..1.0).contains(&u) {
        0.5 - 0.5 * (u * TAU).cos()
    } else {
        0.0
    }
}

/// xorshift32, the same sequence for the same seed.
#[derive(Debug, Clone, Copy)]
pub(super) struct Rng(u32);

impl Rng {
    pub(super) fn new(seed: u32) -> Rng {
        Rng(seed | 1)
    }

    #[inline]
    fn next_u32(&mut self) -> u32 {
        let mut x = self.0;
        x ^= x << 13;
        x ^= x >> 17;
        x ^= x << 5;
        self.0 = x;
        x
    }

    /// Uniform in `[-1, 1)`.
    #[inline]
    pub(super) fn bipolar(&mut self) -> f32 {
        (self.next_u32() >> 8) as f32 * (2.0 / 16_777_216.0) - 1.0
    }

    /// Uniform in `[0, 1)`.
    #[inline]
    pub(super) fn unit(&mut self) -> f32 {
        (self.next_u32() >> 8) as f32 * (1.0 / 16_777_216.0)
    }
}

/// A noise's colour: white, pink (−3 dB an octave) or brown (leaky
/// integrated white).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Color {
    White,
    Pink,
    Brown,
}

#[derive(Debug, Clone, Copy)]
pub(super) struct Noise {
    color: Color,
    rng: Rng,
    b: [f32; 3],
    last: f32,
}

impl Noise {
    pub(super) fn new(color: Color, seed: u32) -> Noise {
        Noise {
            color,
            rng: Rng::new(seed),
            b: [0.0; 3],
            last: 0.0,
        }
    }

    #[inline]
    pub(super) fn next(&mut self) -> f32 {
        let w = self.rng.bipolar();
        match self.color {
            Color::White => w,
            Color::Pink => {
                self.b[0] = 0.99765 * self.b[0] + w * 0.099_046;
                self.b[1] = 0.963 * self.b[1] + w * 0.296_516_4;
                self.b[2] = 0.57 * self.b[2] + w * 1.052_691_3;
                (self.b[0] + self.b[1] + self.b[2] + w * 0.1848) * 0.22
            }
            Color::Brown => {
                self.last = (self.last + w * 0.04) * 0.998;
                self.last * 3.0
            }
        }
    }
}

/// `sin(2πt)` for a phase `t` in turns, by a polynomial within 1e-4.
#[inline]
fn sin_turns(t: f32) -> f32 {
    let x = TAU * (t - t.floor() - 0.5);
    let x2 = x * x;
    let p = 1.0
        - x2 / 6.0
            * (1.0
                - x2 / 20.0
                    * (1.0
                        - x2 / 42.0 * (1.0 - x2 / 72.0 * (1.0 - x2 / 110.0 * (1.0 - x2 / 156.0)))));
    -x * p
}

/// The PolyBLEP correction of a unit step at phase 0, for phase `t` and
/// increment `dt`.
#[inline]
fn poly_blep(t: f32, dt: f32) -> f32 {
    if t < dt {
        let t = t / dt;
        t + t - t * t - 1.0
    } else if t > 1.0 - dt {
        let t = (t - 1.0) / dt;
        t * t + t + t + 1.0
    } else {
        0.0
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Wave {
    Sine,
    Triangle,
    Saw,
}

/// A band-limited oscillator whose frequency is given each sample.
#[derive(Debug, Clone, Copy)]
pub(super) struct Osc {
    wave: Wave,
    pub(super) phase: f32,
    tri: f32,
}

impl Osc {
    pub(super) fn new(wave: Wave, phase: f32) -> Osc {
        Osc {
            wave,
            phase: phase.fract().abs(),
            tri: 0.0,
        }
    }

    /// One sample at `hz`, `inv_rate` seconds after the last.
    #[inline]
    pub(super) fn next(&mut self, hz: f32, inv_rate: f32) -> f32 {
        let dt = (hz * inv_rate).clamp(0.0, 0.5);
        let t = self.phase;
        let out = match self.wave {
            Wave::Sine => sin_turns(t),
            Wave::Saw => 2.0 * t - 1.0 - poly_blep(t, dt),
            Wave::Triangle => {
                let mut v = if t < 0.5 { 1.0 } else { -1.0 };
                v += poly_blep(t, dt);
                v -= poly_blep((t + 0.5).fract(), dt);
                // The band-limited square integrated, with a leak.
                self.tri = dt * 4.0 * v + (1.0 - dt * 0.5) * self.tri;
                self.tri
            }
        };
        self.phase += dt;
        if self.phase >= 1.0 {
            self.phase -= 1.0;
        }
        out
    }
}

/// A one-pole low-pass, and the high-pass it leaves.
#[derive(Debug, Clone, Copy)]
pub(super) struct OnePole {
    z: f32,
    a: f32,
}

impl OnePole {
    pub(super) fn new(cutoff: f32, rate: f32) -> OnePole {
        let mut f = OnePole { z: 0.0, a: 1.0 };
        f.set(cutoff, rate);
        f
    }

    #[inline]
    pub(super) fn set(&mut self, cutoff: f32, rate: f32) {
        let x = (-TAU * finite(cutoff, 1000.0).clamp(1.0, rate * 0.49) / rate).exp();
        self.a = 1.0 - x;
    }

    #[inline]
    pub(super) fn lp(&mut self, x: f32) -> f32 {
        self.z += (x - self.z) * self.a;
        self.z
    }

    #[inline]
    pub(super) fn hp(&mut self, x: f32) -> f32 {
        x - self.lp(x)
    }
}

/// A DC blocker: a leaky differentiator at some 10 Hz.
#[derive(Debug, Clone, Copy, Default)]
pub(super) struct DcBlock {
    x1: f32,
    y1: f32,
}

impl DcBlock {
    #[inline]
    pub(super) fn process(&mut self, x: f32) -> f32 {
        let y = x - self.x1 + 0.9987 * self.y1;
        self.x1 = x;
        self.y1 = y;
        y
    }
}

/// A value gliding exponentially to its target.
#[derive(Debug, Clone, Copy)]
pub(super) struct Smooth {
    pub(super) value: f32,
    pub(super) target: f32,
}

impl Smooth {
    pub(super) fn new(v: f32) -> Smooth {
        Smooth {
            value: v,
            target: v,
        }
    }

    #[inline]
    pub(super) fn next(&mut self, coef: f32) -> f32 {
        self.value += (self.target - self.value) * coef;
        self.value
    }

    /// The per-sample coefficient of a glide with time constant `secs`.
    pub(super) fn coef(secs: f32, rate: f32) -> f32 {
        1.0 - (-1.0 / (secs.max(1.0e-4) * rate)).exp()
    }
}

/// What a state-variable filter's cutoff and resonance make of it.
#[derive(Debug, Clone, Copy)]
pub(super) struct SvfCoeffs {
    k: f32,
    a1: f32,
    a2: f32,
    a3: f32,
}

impl SvfCoeffs {
    /// The coefficients of `cutoff` hertz at resonance `q`, the cutoff held
    /// within 10 Hz and 45% of `rate`.
    pub(super) fn new(cutoff: f32, q: f32, rate: f32) -> SvfCoeffs {
        let rate = finite(rate, 48_000.0).max(1.0);
        let top = 0.45 * rate;
        let low = 10.0f32.min(top);
        let cutoff = finite(cutoff, low).clamp(low, top);
        let q = finite(q, 0.1).max(0.1);
        let g = (core::f32::consts::PI * cutoff / rate).tan();
        let k = 1.0 / q;
        let a1 = 1.0 / (1.0 + g * (g + k));
        let a2 = g * a1;
        SvfCoeffs {
            k,
            a1,
            a2,
            a3: g * a2,
        }
    }
}

/// A trapezoidal state-variable filter's two integrators: stable while its
/// cutoff moves.
#[derive(Debug, Clone, Copy, Default)]
pub(super) struct Svf {
    ic1: f32,
    ic2: f32,
}

impl Svf {
    /// The low, band (unity at the centre) and high outputs of `x`.
    #[inline]
    pub(super) fn process(&mut self, c: &SvfCoeffs, x: f32) -> (f32, f32, f32) {
        let v3 = x - self.ic2;
        let v1 = c.a1 * self.ic1 + c.a2 * v3;
        let v2 = self.ic2 + c.a2 * self.ic1 + c.a3 * v3;
        self.ic1 = 2.0 * v1 - self.ic1;
        self.ic2 = 2.0 * v2 - self.ic2;
        let band = c.k * v1;
        (v2, band, x - band - v2)
    }
}

/// What a [`Filter`] passes.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Pass {
    Low,
    Band,
}

/// A low-pass (two stages when `steep`) or band-pass whose coefficients are
/// rebuilt only when its cutoff or resonance move noticeably.
#[derive(Debug, Clone, Copy)]
pub(super) struct Filter {
    pass: Pass,
    steep: bool,
    svf: Svf,
    svf2: Svf,
    coeffs: SvfCoeffs,
    cutoff: f32,
    q: f32,
}

impl Filter {
    pub(super) fn new(pass: Pass, steep: bool) -> Filter {
        Filter {
            pass,
            steep,
            svf: Svf::default(),
            svf2: Svf::default(),
            coeffs: SvfCoeffs::new(1000.0, 0.707, 48_000.0),
            cutoff: -1.0,
            q: -1.0,
        }
    }

    #[inline]
    pub(super) fn set(&mut self, cutoff: f32, q: f32, rate: f32) {
        let cutoff = finite(cutoff, 1000.0).clamp(10.0, rate * 0.45);
        if (cutoff - self.cutoff).abs() < self.cutoff * 0.002 && q == self.q {
            return;
        }
        self.cutoff = cutoff;
        self.q = q;
        self.coeffs = SvfCoeffs::new(cutoff, q, rate);
    }

    #[inline]
    pub(super) fn process(&mut self, x: f32) -> f32 {
        match self.pass {
            Pass::Low => {
                let y = self.svf.process(&self.coeffs, x).0;
                if self.steep {
                    self.svf2.process(&self.coeffs, y).0
                } else {
                    y
                }
            }
            Pass::Band => self.svf.process(&self.coeffs, x).1,
        }
    }
}

/// A resonant band: a state-variable band-pass at a gain.
#[derive(Debug, Clone, Copy)]
pub(super) struct Resonator {
    svf: Svf,
    coeffs: SvfCoeffs,
    pub(super) gain: f32,
}

impl Resonator {
    pub(super) fn new(hz: f32, q: f32, gain: f32, rate: f32) -> Resonator {
        Resonator {
            svf: Svf::default(),
            coeffs: SvfCoeffs::new(hz, q, rate),
            gain,
        }
    }

    pub(super) fn tune(&mut self, hz: f32, q: f32, rate: f32) {
        self.coeffs = SvfCoeffs::new(hz, q, rate);
    }

    #[inline]
    pub(super) fn process(&mut self, x: f32) -> f32 {
        self.svf.process(&self.coeffs, x).1 * self.gain
    }
}

/// A feedback comb with a low-pass in its loop: a lossy pipe, tuned by
/// its delay in samples, read between samples on a cubic.
#[derive(Debug, Clone)]
pub(super) struct Comb {
    buf: Box<[f32]>,
    mask: usize,
    write: usize,
    pub(super) delay: f32,
    pub(super) feedback: f32,
    /// How dark the loop is, in `[0, 1)`.
    pub(super) damp: f32,
    z: f32,
}

impl Comb {
    /// A comb holding nothing, to stand in while one is moved: an empty
    /// box allocates nothing.
    pub(super) fn empty() -> Comb {
        Comb {
            buf: Box::default(),
            mask: 0,
            write: 0,
            delay: 100.0,
            feedback: 0.5,
            damp: 0.3,
            z: 0.0,
        }
    }

    /// It silenced, its storage kept.
    pub(super) fn cleared(mut self) -> Comb {
        self.buf.fill(0.0);
        self.write = 0;
        self.z = 0.0;
        self
    }

    /// A comb delaying by up to `max` samples.
    pub(super) fn new(max: usize) -> Comb {
        let len = (max + 4).next_power_of_two();
        Comb {
            buf: vec![0.0; len].into_boxed_slice(),
            mask: len - 1,
            write: 0,
            delay: 100.0,
            feedback: 0.5,
            damp: 0.3,
            z: 0.0,
        }
    }

    /// The sample written `delay` samples ago, `delay` at least 2.
    #[inline]
    fn read(&self, delay: f32) -> f32 {
        let len = self.buf.len();
        let delay = delay.clamp(2.0, (len - 6) as f32);
        let di = delay.floor();
        let f = delay - di;
        let d = di as usize;
        let at = |k: usize| self.buf[(self.write + len * 2 - k) & self.mask];
        let (xm1, x0, x1, x2) = (at(d - 1), at(d), at(d + 1), at(d + 2));
        let c1 = 0.5 * (x1 - xm1);
        let c2 = xm1 - 2.5 * x0 + 2.0 * x1 - 0.5 * x2;
        let c3 = 0.5 * (x2 - xm1) + 1.5 * (x0 - x1);
        ((c3 * f + c2) * f + c1) * f + x0
    }

    #[inline]
    pub(super) fn process(&mut self, x: f32) -> f32 {
        let y = self.read(self.delay);
        self.z = y + (self.z - y) * self.damp;
        self.buf[self.write] = x + self.z * self.feedback;
        self.write = (self.write + 1) & self.mask;
        y
    }
}
