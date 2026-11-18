//! A vehicle's sound, synthesized: a firing-pulse engine (or an electric
//! motor), its tyres on the road, the wind and the suspension, summed into
//! one mono signal.
//!
//! A vehicle sim tells a [`VehicleSound`] what it is doing once a tick
//! ([`set`](VehicleSound::set) with a [`VehicleInput`], and
//! [`thump`](VehicleSound::thump) on an impact); the audio thread renders it
//! ([`fill`](VehicleSound::fill)), gliding between ticks so a 60 Hz sim
//! makes no zipper noise. Everything is allocated in
//! [`new`](VehicleSound::new); `set`, `thump` and `fill` allocate nothing,
//! lock nothing and give finite samples whatever they are told. The same
//! seed and the same inputs give the same samples, however the blocks are
//! split.

mod dsp;
mod engine;
mod road;

pub use engine::{EngineKind, EnginePreset, EngineSpec, MAX_CYLINDERS};
pub use road::Surface;

use dsp::{finite, soft_clip};
use engine::{Drive, Engine};
use road::{Contact, Road};

/// What a vehicle is doing, told once a tick.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct VehicleInput {
    /// The crank's speed.
    pub rpm: f32,
    /// The pedal, in `[0, 1]`.
    pub throttle: f32,
    /// What the engine works against, in `[-1, 1]`: negative while the car
    /// drives the engine (overrun, engine braking).
    pub load: f32,
    /// The gear: 0 neutral, negative reverse. A change between gears cuts
    /// the ignition briefly.
    pub gear: i8,
    /// Off, the engine winds down; on, it runs once started.
    pub ignition: bool,
    /// Held, a stopped engine cranks and, with the ignition on, catches.
    pub starter: bool,
    /// The turbo's spool, in `[0, 1]`, when the sim models it; `None` spools
    /// it from rpm and load.
    pub boost: Option<f32>,
    /// Over the ground, in metres a second.
    pub speed: f32,
    /// The worst wheel's slip: 0 gripping, about 0.1 singing, 1 sliding.
    pub slip: f32,
    /// The tyres' load, 1 their static weight.
    pub tyre_load: f32,
    pub surface: Surface,
    /// The wheels on the ground; none silences the tyres.
    pub grounded: u8,
    /// Where it is heard from: 0 outside, 1 the cabin.
    pub interior: f32,
}

impl Default for VehicleInput {
    /// Idling in neutral, at rest on asphalt, heard from outside.
    fn default() -> VehicleInput {
        VehicleInput {
            rpm: 850.0,
            throttle: 0.0,
            load: 0.0,
            gear: 0,
            ignition: true,
            starter: false,
            boost: None,
            speed: 0.0,
            slip: 0.0,
            tyre_load: 1.0,
            surface: Surface::Asphalt,
            grounded: 4,
            interior: 0.0,
        }
    }
}

/// One vehicle's sound.
#[derive(Debug, Clone)]
pub struct VehicleSound {
    engine: Engine,
    road: Road,
    /// The engine's and the road's share of the mix.
    pub engine_gain: f32,
    pub road_gain: f32,
    /// The playback-rate factor time runs at: above 1 coming nearer.
    doppler: f32,
    level: f32,
}

impl VehicleSound {
    /// A vehicle of engine `spec` rendering at `sample_rate` hertz, its
    /// crank and variation drawn from `seed` so two of a kind do not phase.
    pub fn new(sample_rate: f32, spec: EngineSpec, seed: u32) -> VehicleSound {
        let engine = Engine::new(sample_rate, spec, seed);
        let road = Road::new(engine.rate(), seed);
        VehicleSound {
            engine,
            road,
            engine_gain: 1.0,
            road_gain: 1.0,
            doppler: 1.0,
            level: 0.0,
        }
    }

    /// Starts over as a vehicle of engine `spec` from `seed`, as
    /// [`new`](Self::new) makes one, keeping its storage: nothing is
    /// allocated.
    pub fn reset(&mut self, spec: EngineSpec, seed: u32) {
        self.engine.reset(spec, seed);
        self.road = Road::new(self.engine.rate(), seed);
        self.engine_gain = 1.0;
        self.road_gain = 1.0;
        self.doppler = 1.0;
        self.level = 0.0;
    }

    /// Takes what the vehicle does now; the sound glides to it.
    pub fn set(&mut self, input: &VehicleInput) {
        let interior = finite(input.interior, 0.0).clamp(0.0, 1.0);
        let speed = finite(input.speed, 0.0).abs().min(200.0);
        self.engine.set(Drive {
            rpm: finite(input.rpm, 0.0).clamp(0.0, 40_000.0),
            throttle: finite(input.throttle, 0.0).clamp(0.0, 1.0),
            load: finite(input.load, 0.0).clamp(-1.0, 1.0),
            gear: input.gear,
            speed,
            ignition: input.ignition,
            starter: input.starter,
            boost: input.boost.map(|b| finite(b, 0.0).clamp(0.0, 1.0)),
            interior,
        });
        self.road.set(Contact {
            slip: finite(input.slip, 0.0).clamp(0.0, 2.0),
            load: finite(input.tyre_load, 1.0).clamp(0.0, 4.0),
            speed,
            surface: input.surface,
            grounded: input.grounded,
            interior,
        });
    }

    /// A suspension impact, of `strength` in `[0, 1.5]`.
    pub fn thump(&mut self, strength: f32) {
        self.road.thump(strength);
    }

    /// Shifts everything by the playback-rate factor `ratio`, in
    /// `[0.5, 2]`, from the next [`fill`](Self::fill) on: the Doppler shift
    /// of a vehicle coming nearer (above 1) or going away.
    pub fn set_doppler(&mut self, ratio: f32) {
        self.doppler = finite(ratio, 1.0).clamp(0.5, 2.0);
    }

    /// Writes the next `out.len()` samples into `out`.
    pub fn fill(&mut self, out: &mut [f32]) {
        let rate_eff = self.engine.rate() / self.doppler;
        let mut peak = 0.0f32;
        for sample in out.iter_mut() {
            let x = self.engine.next(rate_eff) * self.engine_gain
                + self.road.next(rate_eff) * self.road_gain;
            let x = soft_clip(finite(x, 0.0));
            peak = peak.max(x.abs());
            *sample = x;
        }
        self.level = self.level * 0.5 + peak * 0.5;
    }

    /// Its recent peak level, in `[0, 1)`.
    pub fn level(&self) -> f32 {
        self.level
    }

    /// Whether it still sounds: the crank turning, or the tyres rolling or
    /// a thump ringing.
    pub fn running(&self) -> bool {
        self.engine.turning() || self.road.sounding()
    }

    /// Whether the engine runs on its own (not stopped, not cranking).
    pub fn engine_running(&self) -> bool {
        self.engine.running()
    }

    /// Whether the starter is cranking the engine.
    pub fn cranking(&self) -> bool {
        self.engine.cranking()
    }

    /// The crank's speed now, in rpm, as the sound has it.
    pub fn rpm(&self) -> f32 {
        self.engine.rpm()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use alloc::vec;
    use alloc::vec::Vec;

    const RATE: f32 = 48_000.0;

    #[test]
    fn a_reset_sound_is_a_new_one() {
        let input = VehicleInput {
            rpm: 3200.0,
            throttle: 0.6,
            load: 0.5,
            gear: 3,
            speed: 20.0,
            slip: 0.2,
            ..VehicleInput::default()
        };
        let mut used = VehicleSound::new(RATE, spec(EnginePreset::V8CrossPlane), 3);
        run(&mut used, &input, 0.3);
        used.thump(1.0);
        used.reset(spec(EnginePreset::Inline4), 9);
        let mut fresh = VehicleSound::new(RATE, spec(EnginePreset::Inline4), 9);
        assert_eq!(run(&mut used, &input, 0.3), run(&mut fresh, &input, 0.3));
    }

    fn spec(preset: EnginePreset) -> EngineSpec {
        EngineSpec::preset(preset)
    }

    /// `seconds` of `sound` told `input` once, in blocks of 256.
    fn run(sound: &mut VehicleSound, input: &VehicleInput, seconds: f32) -> Vec<f32> {
        sound.set(input);
        let mut out = vec![0.0; (RATE * seconds) as usize];
        for block in out.chunks_mut(256) {
            sound.fill(block);
        }
        out
    }

    fn rms(x: &[f32]) -> f32 {
        (x.iter().map(|v| v * v).sum::<f32>() / x.len().max(1) as f32).sqrt()
    }

    /// The power of `x` at `hz`.
    fn goertzel(x: &[f32], hz: f32) -> f32 {
        let coeff = 2.0 * (core::f32::consts::TAU * hz / RATE).cos();
        let (mut s1, mut s2) = (0.0f64, 0.0f64);
        for &v in x {
            let s0 = f64::from(v) + f64::from(coeff) * s1 - s2;
            s2 = s1;
            s1 = s0;
        }
        ((s1 * s1 + s2 * s2 - f64::from(coeff) * s1 * s2) / x.len() as f64) as f32
    }

    fn driving(rpm: f32, throttle: f32) -> VehicleInput {
        VehicleInput {
            rpm,
            throttle,
            load: throttle,
            gear: 2,
            speed: 20.0,
            ..VehicleInput::default()
        }
    }

    #[test]
    fn every_preset_renders_finite_bounded_sound() {
        for preset in EnginePreset::ALL {
            let s = spec(preset);
            for (rpm, throttle) in [(s.idle_rpm, 0.0), (s.redline_rpm * 0.8, 1.0)] {
                let mut sound = VehicleSound::new(RATE, s, 1);
                let out = run(&mut sound, &driving(rpm, throttle), 0.5);
                assert!(
                    out.iter().all(|v| v.is_finite() && v.abs() < 1.0),
                    "{preset:?}"
                );
                if rpm > 0.0 {
                    assert!(rms(&out) > 0.003, "{preset:?} silent at {rpm}");
                }
            }
        }
    }

    #[test]
    fn the_same_seed_and_inputs_give_the_same_samples_however_split() {
        let tape = [
            driving(900.0, 0.1),
            driving(3000.0, 0.8),
            VehicleInput {
                gear: 3,
                slip: 0.4,
                ..driving(4500.0, 1.0)
            },
            driving(2000.0, 0.0),
        ];
        let render = |blocks: &[usize]| {
            let mut sound = VehicleSound::new(RATE, spec(EnginePreset::Inline4Turbo), 7);
            let mut out = Vec::new();
            for input in &tape {
                sound.set(input);
                sound.thump(0.5);
                let mut left = 4800;
                let mut k = 0;
                while left > 0 {
                    let n = blocks[k % blocks.len()].min(left);
                    let mut block = vec![0.0; n];
                    sound.fill(&mut block);
                    out.extend_from_slice(&block);
                    left -= n;
                    k += 1;
                }
            }
            out
        };
        let a = render(&[256]);
        assert_eq!(a, render(&[256]), "two runs differ");
        assert_eq!(a, render(&[1, 37, 480, 1000]), "the block split shows");
        // Another seed is another engine.
        let mut other = VehicleSound::new(RATE, spec(EnginePreset::Inline4Turbo), 8);
        assert_ne!(run(&mut other, &tape[0], 0.1)[..4800], a[..4800]);
    }

    #[test]
    fn the_firing_frequency_follows_rpm() {
        // A four-stroke four fires twice a turn: rpm / 30 hertz.
        let mut s = spec(EnginePreset::Inline4);
        s.roughness = 0.0;
        s.mech = 0.0;
        for rpm in [1800.0f32, 3000.0, 4500.0] {
            let mut sound = VehicleSound::new(RATE, s, 3);
            let out = run(&mut sound, &driving(rpm, 0.6), 1.0);
            let x = &out[12_000..];
            let f = rpm / 30.0;
            let at = goertzel(x, f);
            for off in [0.75, 1.25] {
                let side = goertzel(x, f * off);
                assert!(
                    at > side * 3.0,
                    "{rpm} rpm: {at} at {f} Hz vs {side} at x{off}"
                );
            }
        }
    }

    #[test]
    fn an_uneven_firing_engine_has_the_subharmonics_an_even_one_lacks() {
        // At 3000 rpm a V8 fires at 200 Hz. The cross-plane's banks repeat
        // only every cycle, at 25 Hz multiples; the flat-plane's every half
        // turn, at 100 Hz multiples.
        let tame = |preset| {
            let mut s = spec(preset);
            s.roughness = 0.0;
            s.lope = 0.0;
            s.crackle = 0.0;
            s.mech = 0.0;
            s
        };
        let share = |preset| {
            let mut sound = VehicleSound::new(RATE, tame(preset), 5);
            let out = run(&mut sound, &driving(3000.0, 0.6), 1.5);
            let x = &out[24_000..];
            let sub: f32 = [50.0, 75.0, 125.0, 150.0]
                .iter()
                .map(|&f| goertzel(x, f))
                .sum();
            sub / goertzel(x, 200.0)
        };
        let (cross, flat) = (
            share(EnginePreset::V8CrossPlane),
            share(EnginePreset::V8FlatPlane),
        );
        assert!(
            cross > flat * 5.0,
            "cross-plane {cross} vs flat-plane {flat}"
        );
        // A V-twin's 315° gap is uneven too.
        let mut twin = VehicleSound::new(RATE, tame(EnginePreset::VTwin), 5);
        let out = run(&mut twin, &driving(3000.0, 0.6), 1.5);
        let x = &out[24_000..];
        // Its two firings a cycle, 315° apart, leave the odd multiples of the
        // cycle's 25 Hz that an even twin's 50 Hz beat has none of.
        let odd = goertzel(x, 75.0) + goertzel(x, 125.0);
        let between = goertzel(x, 62.5) + goertzel(x, 87.5);
        assert!(odd > between * 20.0, "{odd} vs {between}");
    }

    #[test]
    fn the_starter_cranks_slowly_and_the_engine_catches() {
        let mut sound = VehicleSound::new(RATE, spec(EnginePreset::Inline4), 2);
        let crank = VehicleInput {
            starter: true,
            ..VehicleInput::default()
        };
        let cranking = run(&mut sound, &crank, 0.5);
        assert!(sound.cranking() && !sound.engine_running());
        assert!(sound.rpm() < 300.0, "{}", sound.rpm());
        assert!(rms(&cranking[4800..]) > 0.002, "the starter is heard");
        run(&mut sound, &crank, 0.5);
        assert!(
            sound.engine_running(),
            "caught after three quarters of a second"
        );
        run(&mut sound, &VehicleInput::default(), 1.5);
        assert!(
            (sound.rpm() - 850.0).abs() < 50.0,
            "idles at {}",
            sound.rpm()
        );
        // Without the ignition it cranks and never catches; let go, it stops.
        let mut dead = VehicleSound::new(RATE, spec(EnginePreset::Inline4), 2);
        let no_ignition = VehicleInput {
            ignition: false,
            ..crank
        };
        run(&mut dead, &no_ignition, 1.5);
        assert!(dead.cranking());
        run(&mut dead, &VehicleInput::default(), 0.1);
        assert!(!dead.cranking() && !dead.engine_running());
    }

    #[test]
    fn a_gear_change_dips_the_level_briefly() {
        let mut s = spec(EnginePreset::Inline6);
        s.crackle = 0.0;
        let mut sound = VehicleSound::new(RATE, s, 4);
        let before = run(&mut sound, &driving(5000.0, 1.0), 1.0);
        let shift = VehicleInput {
            gear: 3,
            ..driving(5000.0, 1.0)
        };
        let after = run(&mut sound, &shift, 0.5);
        let steady = rms(&before[24_000..]);
        // The cut's 85 ms, after the pipes have rung down.
        let cut = rms(&after[1440..3840]);
        let back = rms(&after[12_000..]);
        assert!(cut < steady * 0.6, "{cut} vs {steady}");
        assert!(back > steady * 0.8, "{back} vs {steady}");
    }

    #[test]
    fn the_rev_limiter_cuts_at_the_redline() {
        let mut s = spec(EnginePreset::Inline4);
        s.crackle = 0.0;
        let mut sound = VehicleSound::new(RATE, s, 6);
        let out = run(&mut sound, &driving(s.redline_rpm, 1.0), 1.0);
        // The cut beats at some 18 Hz: the level swings block to block.
        let levels: Vec<f32> = out[24_000..].chunks(480).map(rms).collect();
        let (low, high) = levels
            .iter()
            .fold((f32::MAX, 0.0f32), |(l, h), &v| (l.min(v), h.max(v)));
        assert!(low < high * 0.5, "{low} {high}");
    }

    #[test]
    fn tyres_squeal_with_slip_and_are_quiet_gripping() {
        let squeal = |slip: f32| {
            let mut s = spec(EnginePreset::Electric);
            s.volume = 0.0;
            let mut sound = VehicleSound::new(RATE, s, 9);
            let input = VehicleInput {
                speed: 15.0,
                slip,
                ..VehicleInput::default()
            };
            let out = run(&mut sound, &input, 0.6);
            // The squeal's band.
            goertzel(&out[9600..], 780.0) + goertzel(&out[9600..], 1186.0)
        };
        let (grip, sing, slide) = (squeal(0.0), squeal(0.3), squeal(0.6));
        assert!(sing > grip * 20.0, "{sing} vs {grip}");
        assert!(slide > grip * 20.0, "{slide} vs {grip}");
        // On grass it barely sings.
        let mut s = spec(EnginePreset::Electric);
        s.volume = 0.0;
        let mut sound = VehicleSound::new(RATE, s, 9);
        let grass = VehicleInput {
            speed: 15.0,
            slip: 0.3,
            surface: Surface::Grass,
            ..VehicleInput::default()
        };
        let out = run(&mut sound, &grass, 0.6);
        assert!(goertzel(&out[9600..], 780.0) < sing * 0.1);
    }

    #[test]
    fn wind_grows_with_speed_and_rest_is_silent() {
        let at = |speed: f32| {
            let mut s = spec(EnginePreset::Electric);
            s.volume = 0.0;
            let mut sound = VehicleSound::new(RATE, s, 10);
            let input = VehicleInput {
                speed,
                grounded: 0,
                ..VehicleInput::default()
            };
            rms(&run(&mut sound, &input, 1.0)[24_000..])
        };
        let (still, slow, fast) = (at(0.0), at(15.0), at(50.0));
        assert_eq!(still, 0.0);
        assert!(slow > 0.0 && fast > slow * 4.0, "{slow} {fast}");
    }

    #[test]
    fn a_thump_is_an_impulse_that_dies() {
        let mut s = spec(EnginePreset::Electric);
        s.volume = 0.0;
        let mut sound = VehicleSound::new(RATE, s, 11);
        let quiet = run(&mut sound, &VehicleInput::default(), 0.1);
        assert_eq!(rms(&quiet), 0.0);
        sound.thump(1.0);
        let mut out = vec![0.0; 24_000];
        sound.fill(&mut out);
        let early = rms(&out[..2400]);
        let late = rms(&out[19_200..]);
        assert!(early > 0.05 && late < early * 0.01, "{early} {late}");
    }

    #[test]
    fn with_the_ignition_off_it_winds_down_to_silence() {
        let mut sound = VehicleSound::new(RATE, spec(EnginePreset::V8CrossPlane), 12);
        let running = run(&mut sound, &driving(3000.0, 0.3), 0.5);
        let off = VehicleInput {
            ignition: false,
            speed: 0.0,
            ..driving(3000.0, 0.0)
        };
        let out = run(&mut sound, &off, 6.0);
        assert!(rms(&out[..4800]) > 0.0);
        assert!(rms(&out[out.len() - 4800..]) < rms(&running) * 1e-3);
        assert!(!sound.running(), "{} rpm", sound.rpm());
        // Once stopped, it gives silence.
        let rest = run(&mut sound, &off, 0.1);
        assert!(rest.iter().all(|&v| v == 0.0), "{}", rms(&rest));
    }

    #[test]
    fn the_turbo_whistles_under_boost_and_blows_off_on_a_lift() {
        let mut s = spec(EnginePreset::Inline4Turbo);
        s.crackle = 0.0;
        // The whistle sits near 1600 + 6500 × spool hertz.
        let band = |x: &[f32]| {
            (0..30)
                .map(|k| goertzel(x, 7150.0 + 10.0 * k as f32))
                .sum::<f32>()
        };
        let boosted = |boost: f32| {
            let mut sound = VehicleSound::new(RATE, s, 13);
            let on = VehicleInput {
                boost: Some(boost),
                ..driving(5000.0, 1.0)
            };
            let whistle = band(&run(&mut sound, &on, 4.0)[144_000..]);
            let lift = VehicleInput {
                throttle: 0.0,
                load: -0.2,
                ..on
            };
            // The valve's hiss, about 900 + 2400 × spool hertz.
            let after = run(&mut sound, &lift, 0.3);
            let hiss = (0..20)
                .map(|k| goertzel(&after, 2700.0 + 30.0 * k as f32))
                .sum::<f32>();
            (whistle, hiss)
        };
        let ((whistle, blow_off), (none, quiet)) = (boosted(0.9), boosted(0.0));
        assert!(whistle > none * 10.0, "{whistle} vs {none}");
        assert!(blow_off > quiet * 4.0, "{blow_off} vs {quiet}");
    }

    #[test]
    fn nonsense_input_stays_finite() {
        for preset in EnginePreset::ALL {
            let mut sound = VehicleSound::new(f32::NAN, spec(preset), 0);
            let input = VehicleInput {
                rpm: f32::NAN,
                throttle: f32::INFINITY,
                load: f32::NEG_INFINITY,
                boost: Some(f32::NAN),
                speed: f32::NAN,
                slip: f32::INFINITY,
                tyre_load: f32::NAN,
                interior: f32::NAN,
                ..VehicleInput::default()
            };
            sound.thump(f32::NAN);
            sound.set_doppler(f32::NAN);
            let out = run(&mut sound, &input, 0.2);
            assert!(out.iter().all(|v| v.is_finite()), "{preset:?}");
        }
        let mut wild = spec(EnginePreset::V12);
        wild.pulse_deg = f32::NAN;
        wild.cylinders = 99;
        wild.header_ms = [f32::INFINITY, -1.0];
        wild.firing[3] = f32::NAN;
        let mut sound = VehicleSound::new(RATE, wild, 0);
        let out = run(&mut sound, &driving(30_000.0, 1.0), 0.2);
        assert!(out.iter().all(|v| v.is_finite() && v.abs() < 1.0));
    }

    #[test]
    #[ignore = "a measurement: cargo test --release -- --ignored --nocapture"]
    fn speed() {
        let mut sound = VehicleSound::new(RATE, spec(EnginePreset::V8CrossPlane), 1);
        sound.set(&VehicleInput {
            slip: 0.3,
            speed: 30.0,
            ..driving(4000.0, 0.7)
        });
        let mut block = [0.0f32; 512];
        let seconds = 20.0;
        let blocks = (RATE * seconds) as usize / block.len();
        let start = std::time::Instant::now();
        for _ in 0..blocks {
            sound.fill(&mut block);
            core::hint::black_box(&block);
        }
        let took = start.elapsed().as_secs_f64();
        std::println!(
            "one vehicle: {:.3}% of a core at 48 kHz ({:.1}x realtime)",
            took / f64::from(seconds) * 100.0,
            f64::from(seconds) / took
        );
    }
}
