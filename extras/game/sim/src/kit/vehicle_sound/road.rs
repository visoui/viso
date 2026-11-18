//! What a moving vehicle sounds like besides its engine: tyre squeal past
//! the grip and scrub beyond it, the surface under the wheels (rumble, hiss,
//! the crunch of gravel, the swish of grass, a kerb's strips), wind growing
//! with the square of speed and gusting, and the thump of the suspension
//! bottoming or a landing.

use super::dsp::hann_pulse;
use super::dsp::{Color, Filter, Noise, OnePole, Osc, Pass, Resonator, Rng, Smooth, Wave, finite};

/// What the wheels roll on.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum Surface {
    #[default]
    Asphalt,
    Concrete,
    Gravel,
    Dirt,
    Grass,
    Sand,
    Snow,
    /// Rumble strips.
    Kerb,
    Wood,
    Metal,
    Water,
}

impl Surface {
    pub const ALL: [Surface; 11] = [
        Surface::Asphalt,
        Surface::Concrete,
        Surface::Gravel,
        Surface::Dirt,
        Surface::Grass,
        Surface::Sand,
        Surface::Snow,
        Surface::Kerb,
        Surface::Wood,
        Surface::Metal,
        Surface::Water,
    ];

    /// How well it lets a tyre squeal, how rough it rumbles, how densely it
    /// crunches and how soft it is.
    fn traits(self) -> (f32, f32, f32, f32) {
        match self {
            Surface::Asphalt => (1.0, 0.5, 0.0, 0.0),
            Surface::Concrete => (0.9, 0.7, 0.0, 0.0),
            Surface::Gravel => (0.1, 1.0, 1.0, 0.2),
            Surface::Dirt => (0.15, 0.8, 0.35, 0.6),
            Surface::Grass => (0.05, 0.6, 0.1, 1.0),
            Surface::Sand => (0.0, 0.5, 0.25, 1.0),
            Surface::Snow => (0.05, 0.3, 0.6, 0.9),
            Surface::Kerb => (0.8, 1.2, 0.0, 0.0),
            Surface::Wood => (0.6, 0.9, 0.0, 0.0),
            Surface::Metal => (0.7, 0.8, 0.0, 0.0),
            Surface::Water => (0.0, 0.3, 0.0, 1.0),
        }
    }
}

/// What the tyres and body are doing, sanitized.
#[derive(Debug, Clone, Copy, PartialEq)]
pub(super) struct Contact {
    /// The worst wheel's slip: 0 gripping, 1 sliding.
    pub(super) slip: f32,
    /// The tyres' load, 1 their static weight.
    pub(super) load: f32,
    /// Over the ground, in metres a second.
    pub(super) speed: f32,
    pub(super) surface: Surface,
    /// The wheels on the ground; none silences the tyres.
    pub(super) grounded: u8,
    /// 0 heard outside, 1 from the cabin.
    pub(super) interior: f32,
}

/// Samples between retunings.
const RETUNE: u32 = 32;

#[derive(Debug, Clone)]
pub(super) struct Road {
    contact: Contact,
    slip: Smooth,
    speed: Smooth,
    squeal: [Resonator; 3],
    squeal_osc: Osc,
    wobble: f32,
    wobble_target: f32,
    rng: Rng,
    noise: Noise,
    pink: Noise,
    brown: Noise,
    rumble_lp: OnePole,
    hiss_bp: Filter,
    crunch_bp: Filter,
    soft_lp: OnePole,
    wind_bp: Filter,
    gust: f32,
    gust_target: f32,
    kerb_phase: f32,
    kerb_res: Resonator,
    thump_env: f32,
    thump_osc: Osc,
    retune: u32,
    tuned_rate: f32,
    slip_c: f32,
    speed_c: f32,
}

impl Road {
    pub(super) fn new(rate: f32, seed: u32) -> Road {
        let rate = finite(rate, 48_000.0).clamp(8_000.0, 384_000.0);
        let seed = seed.wrapping_mul(0x85eb_ca6b);
        Road {
            contact: Contact {
                slip: 0.0,
                load: 1.0,
                speed: 0.0,
                surface: Surface::Asphalt,
                grounded: 4,
                interior: 0.0,
            },
            slip: Smooth::new(0.0),
            speed: Smooth::new(0.0),
            squeal: [
                Resonator::new(820.0, 28.0, 1.0, rate),
                Resonator::new(1240.0, 24.0, 0.6, rate),
                Resonator::new(1790.0, 20.0, 0.35, rate),
            ],
            squeal_osc: Osc::new(Wave::Triangle, 0.0),
            wobble: 0.0,
            wobble_target: 0.0,
            rng: Rng::new(seed ^ 0x5eed_1234),
            noise: Noise::new(Color::White, seed ^ 0x77),
            pink: Noise::new(Color::Pink, seed ^ 0x99),
            brown: Noise::new(Color::Brown, seed ^ 0xaa),
            rumble_lp: OnePole::new(120.0, rate),
            hiss_bp: Filter::new(Pass::Band, false),
            crunch_bp: Filter::new(Pass::Band, false),
            soft_lp: OnePole::new(900.0, rate),
            wind_bp: Filter::new(Pass::Band, false),
            gust: 0.0,
            gust_target: 0.0,
            kerb_phase: 0.0,
            kerb_res: Resonator::new(55.0, 2.5, 1.0, rate),
            thump_env: 0.0,
            thump_osc: Osc::new(Wave::Sine, 0.0),
            retune: 0,
            tuned_rate: 0.0,
            slip_c: 0.0,
            speed_c: 0.0,
        }
    }

    pub(super) fn set(&mut self, contact: Contact) {
        self.contact = contact;
        self.slip.target = if contact.grounded > 0 {
            contact.slip
        } else {
            0.0
        };
        self.speed.target = contact.speed;
    }

    /// A suspension bottoming or a landing, of `strength` in `[0, 1.5]`.
    pub(super) fn thump(&mut self, strength: f32) {
        self.thump_env = self.thump_env.max(finite(strength, 0.0).clamp(0.0, 1.5));
        self.thump_osc.phase = 0.0;
    }

    /// Whether anything of it still sounds.
    pub(super) fn sounding(&self) -> bool {
        self.speed.value > 0.05 || self.speed.target > 0.05 || self.thump_env > 0.001
    }

    #[inline]
    pub(super) fn next(&mut self, rate_eff: f32) -> f32 {
        let dt = 1.0 / rate_eff;
        if rate_eff != self.tuned_rate {
            self.tuned_rate = rate_eff;
            self.slip_c = Smooth::coef(0.04, rate_eff);
            self.speed_c = Smooth::coef(0.1, rate_eff);
            self.retune = 0;
        }
        let slip = self.slip.next(self.slip_c);
        let mut speed = self.speed.next(self.speed_c);
        if (speed - self.speed.target).abs() < 1.0e-3 {
            // Settled: a car at rest gives silence, not a fading tail.
            self.speed.value = self.speed.target;
            speed = self.speed.target;
        }
        let c = self.contact;
        let (grip, rough, crunch_density, soft) = c.surface.traits();
        if self.retune == 0 {
            // The squeal rises a little with load and falls with slip.
            let base = 780.0 * (1.0 + 0.15 * (c.load - 1.0)) * (1.0 - 0.12 * slip.min(1.0));
            const MULT: [f32; 3] = [1.0, 1.52, 2.21];
            const Q: [f32; 3] = [28.0, 24.0, 20.0];
            for (k, r) in self.squeal.iter_mut().enumerate() {
                r.tune(base * MULT[k] * (1.0 + self.wobble * 0.03), Q[k], rate_eff);
            }
            self.rumble_lp.set(60.0 + speed * 5.0, rate_eff);
            self.hiss_bp.set(1400.0 + speed * 25.0, 0.9, rate_eff);
            self.crunch_bp.set(2800.0 + speed * 20.0, 0.8, rate_eff);
            self.soft_lp.set(500.0 + speed * 15.0, rate_eff);
            self.wind_bp.set(250.0 + speed * 9.0, 0.6, rate_eff);
            self.kerb_res.tune(48.0 + speed * 0.6, 2.5, rate_eff);
            if self.rng.unit() < 0.05 {
                self.wobble_target = self.rng.bipolar();
            }
            if self.rng.unit() < 0.01 {
                self.gust_target = self.rng.unit();
            }
        }
        self.retune = (self.retune + 1) % RETUNE;
        self.wobble += (self.wobble_target - self.wobble) * dt * 12.0;
        self.gust += (self.gust_target - self.gust) * dt * 0.8;

        let speed_n = (speed / 30.0).min(2.0);
        let mut out = 0.0;
        if c.grounded > 0 {
            // A squeal: slip past the grip, on a surface that lets it sing.
            let sing = ((slip - 0.08) / 0.25).clamp(0.0, 1.0) * grip;
            if sing > 0.0 && speed > 1.0 {
                let scrub = ((slip - 0.45) / 0.6).clamp(0.0, 1.0);
                let n = self.noise.next();
                let mut sq = 0.0;
                for r in &mut self.squeal {
                    sq += r.process(n);
                }
                let tone_hz = 780.0 * (1.0 + 0.15 * (c.load - 1.0)) * (1.0 + self.wobble * 0.04);
                let tone = self.squeal_osc.next(tone_hz, dt) * 0.15;
                let amp = sing * sing * (speed / 12.0).clamp(0.3, 1.2);
                out += (sq * 1.6 * (1.0 - 0.5 * scrub)
                    + tone * (1.0 - scrub)
                    + self.pink.next() * scrub * 0.25)
                    * amp
                    * 0.35;
            }
            let rumble = self.rumble_lp.lp(self.brown.next()) * rough * speed_n.sqrt() * 0.35;
            let hiss = self.hiss_bp.process(self.pink.next()) * (1.0 - soft) * speed_n * 0.05;
            out += rumble + hiss;
            if crunch_density > 0.0 && speed > 0.5 {
                let p = crunch_density * (0.002 + 0.02 * speed_n + 0.05 * slip.min(1.0));
                let grain = if self.rng.unit() < p {
                    self.rng.bipolar() * 3.0
                } else {
                    0.0
                };
                out += self
                    .crunch_bp
                    .process(grain + self.noise.next() * 0.05 * crunch_density)
                    * (0.2 + 0.8 * speed_n.min(1.0))
                    * 0.25;
            }
            if soft > 0.0 {
                out += self.soft_lp.lp(self.pink.next()) * soft * speed_n.min(1.2) * 0.12;
            }
            if c.surface == Surface::Kerb && speed > 1.0 {
                // Strips some 0.4 m apart.
                self.kerb_phase += speed / 0.4 * dt;
                if self.kerb_phase >= 1.0 {
                    self.kerb_phase -= 1.0;
                }
                out += self.kerb_res.process(hann_pulse(self.kerb_phase / 0.35)) * 0.6;
            }
        }
        let wind = ((speed / 45.0) * (speed / 45.0)).min(1.5) * (0.7 + 0.3 * self.gust);
        if wind > 1.0e-4 {
            out += self.wind_bp.process(self.pink.next()) * wind * 0.12 * (1.0 - 0.6 * c.interior);
        }
        if self.thump_env > 0.001 {
            out += (self.thump_osc.next(62.0, dt) + self.brown.next() * 0.3) * self.thump_env * 0.5;
            self.thump_env *= 1.0 - dt * 22.0;
        }
        out
    }
}
