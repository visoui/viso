//! The master bus's dynamics: a compressor gluing the mix, then a
//! look-ahead limiter holding its true peak under a ceiling.
//!
//! Both are stereo-linked, so the image never leans. The compressor is fed
//! forward from the louder channel's level in decibels, with a soft knee
//! and separate attack and release. The limiter estimates each sample's
//! true peak — the highest the waveform reaches between samples, read on a
//! four-times oversampled curve — asks the gain that keeps it under the
//! ceiling, holds the smallest such gain over its look-ahead and averages
//! the held gains over the same span, so the gain is down before a peak
//! arrives and no sample it passes exceeds the ceiling; it releases
//! smoothly. Its look-ahead delays the bus by that many samples.

use alloc::boxed::Box;

/// The longest look-ahead, in samples.
const MAX_LOOKAHEAD: usize = 512;
/// The taps of the oversampling interpolator, and the samples it looks
/// ahead.
const TAPS: usize = 32;
/// What a four-times oversampled peak may read under the true one, at
/// most (0.7 dB): the gain asked for it leaves that much room.
const UNDER_READ: f32 = 0.9226;
const AHEAD: usize = TAPS / 2;
/// The ring the delayed signal and the hold run in.
const RING: usize = 1024;

/// How the master bus's dynamics are set.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Dynamics {
    /// The compressor's threshold, in dB under full scale.
    pub threshold: f32,
    /// The input decibels over the threshold one output decibel takes.
    pub ratio: f32,
    /// The width of the knee, in dB.
    pub knee: f32,
    /// Seconds the compressor takes to clamp down and to let go.
    pub attack: f32,
    pub release: f32,
    /// The gain after the compressor, in dB.
    pub makeup: f32,
    /// The limiter's ceiling on the true peak, in dB under full scale.
    pub ceiling: f32,
    /// Seconds the limiter looks ahead, at most 512 samples.
    pub lookahead: f32,
    /// Seconds the limiter takes to let go.
    pub limiter_release: f32,
}

impl Default for Dynamics {
    /// Gentle glue over -3 dB at 3:1, the true peak under -1 dB.
    fn default() -> Dynamics {
        Dynamics {
            threshold: -3.0,
            ratio: 3.0,
            knee: 4.0,
            attack: 0.005,
            release: 0.15,
            makeup: 0.0,
            ceiling: -1.0,
            lookahead: 0.0015,
            limiter_release: 0.08,
        }
    }
}

/// A stereo-linked feed-forward compressor.
#[derive(Debug, Clone, Copy)]
pub struct Compressor {
    threshold: f32,
    slope: f32,
    knee: f32,
    makeup: f32,
    attack: f32,
    release: f32,
    /// The level it follows, in dB.
    level: f32,
}

impl Compressor {
    /// A compressor set by `d` at `rate` hertz.
    pub fn new(d: &Dynamics, rate: f32) -> Compressor {
        Compressor {
            threshold: finite(d.threshold, 0.0).clamp(-60.0, 0.0),
            slope: 1.0 - 1.0 / finite(d.ratio, 1.0).clamp(1.0, 100.0),
            knee: finite(d.knee, 0.0).clamp(0.0, 24.0),
            makeup: finite(d.makeup, 0.0).clamp(-24.0, 24.0),
            attack: coefficient(d.attack, rate),
            release: coefficient(d.release, rate),
            level: -120.0,
        }
    }

    /// The decibels it takes off a level of `db`.
    fn reduction(&self, db: f32) -> f32 {
        let over = db - self.threshold;
        let half = self.knee * 0.5;
        if over <= -half {
            0.0
        } else if over >= half {
            over * self.slope
        } else {
            self.slope * (over + half) * (over + half) / (2.0 * self.knee)
        }
    }

    /// The decibels it takes off now.
    pub fn reduction_db(&self) -> f32 {
        self.reduction(self.level)
    }

    #[inline]
    pub fn next(&mut self, l: f32, r: f32) -> (f32, f32) {
        let peak = l.abs().max(r.abs());
        let db = if peak > 1.0e-6 {
            20.0 * peak.log10()
        } else {
            -120.0
        };
        let k = if db > self.level {
            self.attack
        } else {
            self.release
        };
        self.level += (db - self.level) * k;
        let reduction = self.reduction(self.level);
        if reduction == 0.0 && self.makeup == 0.0 {
            return (l, r);
        }
        let g = 10.0f32.powf((self.makeup - reduction) / 20.0);
        (l * g, r * g)
    }
}

/// A stereo-linked look-ahead limiter of the true peak.
#[derive(Debug, Clone)]
pub struct Limiter {
    ceiling: f32,
    lookahead: usize,
    release: f32,
    /// The interpolator's three phases between two samples.
    phases: [[f32; TAPS]; 3],
    /// The last `TAPS` input frames, the oldest first.
    input: [[f32; 2]; TAPS],
    /// The frames waiting to leave, and each one's gain asked.
    delay: Box<[[f32; 2]]>,
    asked: Box<[f32]>,
    /// The hold: indices into `asked` of a rising run of gains, the oldest
    /// first, from `hold.0` to `hold.1`.
    hold: Box<[u32]>,
    held: (usize, usize),
    /// The held gains averaged, as a running sum over the look-ahead.
    sums: Box<[f32]>,
    sum: f64,
    gain: f32,
    /// Frames in.
    n: usize,
}

impl Limiter {
    /// A limiter set by `d` at `rate` hertz.
    pub fn new(d: &Dynamics, rate: f32) -> Limiter {
        let lookahead = ((finite(d.lookahead, 0.0015) * rate) as usize).clamp(1, MAX_LOOKAHEAD);
        // A windowed sinc for each quarter between two samples.
        let mut phases = [[0.0f32; TAPS]; 3];
        for (p, phase) in phases.iter_mut().enumerate() {
            let t = (p + 1) as f32 / 4.0;
            let mut sum = 0.0;
            for (k, tap) in phase.iter_mut().enumerate() {
                let x = k as f32 - (AHEAD as f32 - 1.0) - t;
                let sinc = if x.abs() < 1e-6 {
                    1.0
                } else {
                    (core::f32::consts::PI * x).sin() / (core::f32::consts::PI * x)
                };
                let w = 0.5 + 0.5 * (core::f32::consts::PI * x / (AHEAD as f32 + 1.0)).cos();
                *tap = sinc * w;
                sum += *tap;
            }
            for tap in phase.iter_mut() {
                *tap /= sum;
            }
        }
        let mut limiter = Limiter {
            ceiling: 1.0,
            lookahead,
            release: 0.0,
            phases,
            input: [[0.0; 2]; TAPS],
            delay: alloc::vec![[0.0; 2]; RING].into_boxed_slice(),
            asked: alloc::vec![1.0; RING].into_boxed_slice(),
            hold: alloc::vec![0; RING].into_boxed_slice(),
            held: (0, 0),
            sums: alloc::vec![1.0; RING].into_boxed_slice(),
            sum: lookahead as f64,
            gain: 1.0,
            n: 0,
        };
        limiter.set(d, rate);
        limiter
    }

    /// Takes the settings of `d`, keeping what is in flight unless the
    /// look-ahead changes, which starts it over.
    pub fn set(&mut self, d: &Dynamics, rate: f32) {
        self.ceiling = 10.0f32.powf(finite(d.ceiling, -1.0).clamp(-40.0, 0.0) / 20.0);
        self.release = coefficient(d.limiter_release, rate);
        let lookahead = ((finite(d.lookahead, 0.0015) * rate) as usize).clamp(1, MAX_LOOKAHEAD);
        if lookahead != self.lookahead {
            self.lookahead = lookahead;
            self.input = [[0.0; 2]; TAPS];
            self.delay.fill([0.0; 2]);
            self.asked.fill(1.0);
            self.sums.fill(1.0);
            self.held = (0, 0);
            self.sum = lookahead as f64;
            self.gain = 1.0;
            self.n = 0;
        }
    }

    /// The samples it delays the bus by.
    pub fn latency(&self) -> usize {
        self.lookahead + AHEAD
    }

    /// The gain it applies now.
    pub fn gain(&self) -> f32 {
        self.gain
    }

    /// The highest the waveform reaches about the middle frame of the
    /// interpolator's window: the frame itself and three points after it.
    fn true_peak(&self) -> f32 {
        let mut peak = 0.0f32;
        for c in 0..2 {
            peak = peak.max(self.input[AHEAD - 1][c].abs());
            for phase in &self.phases {
                let mut y = 0.0;
                for (tap, frame) in phase.iter().zip(&self.input) {
                    y += tap * frame[c];
                }
                peak = peak.max(y.abs());
            }
        }
        peak
    }

    #[inline]
    pub fn next(&mut self, l: f32, r: f32) -> (f32, f32) {
        let (l, r) = (finite(l, 0.0), finite(r, 0.0));
        self.input.copy_within(1.., 0);
        self.input[TAPS - 1] = [l, r];
        // The frame whose peak is known now, and the gain it asks.
        let frame = self.input[AHEAD - 1];
        let peak = self.true_peak();
        let room = self.ceiling * UNDER_READ;
        let asked = if peak > room { room / peak } else { 1.0 };
        let n = self.n;
        let at = n % RING;
        self.delay[at] = frame;
        self.asked[at] = asked;
        // The smallest gain asked over the last `lookahead + 1` frames.
        let (mut head, mut tail) = self.held;
        while tail > head && self.asked[self.hold[(tail - 1) % RING] as usize] >= asked {
            tail -= 1;
        }
        self.hold[tail % RING] = at as u32;
        tail += 1;
        let oldest = n.saturating_sub(self.lookahead);
        while (n + RING - self.hold[head % RING] as usize) % RING > n - oldest {
            head += 1;
        }
        let held = self.asked[self.hold[head % RING] as usize];
        if head >= RING {
            head -= RING;
            tail -= RING;
        }
        self.held = (head, tail);
        // Averaged over the last `lookahead` frames.
        self.sum += f64::from(held) - f64::from(self.sums[(n + RING - self.lookahead) % RING]);
        self.sums[at] = held;
        let smooth = ((self.sum / self.lookahead as f64) as f32).clamp(0.0, 1.0);
        // Down at once, up at the release.
        self.gain = if smooth < self.gain {
            smooth
        } else {
            self.gain + (smooth - self.gain) * self.release
        };
        self.n = n + 1;
        let out = self.delay[(n + RING - self.lookahead) % RING];
        let c = self.ceiling;
        (
            (out[0] * self.gain).clamp(-c, c),
            (out[1] * self.gain).clamp(-c, c),
        )
    }
}

/// The master bus: compressor, then limiter.
#[derive(Debug, Clone)]
pub struct MasterBus {
    pub compressor: Compressor,
    pub limiter: Limiter,
}

impl MasterBus {
    pub fn new(d: &Dynamics, rate: f32) -> MasterBus {
        MasterBus {
            compressor: Compressor::new(d, rate),
            limiter: Limiter::new(d, rate),
        }
    }

    /// The decibels it takes off now: the compressor's and the limiter's.
    pub fn reduction_db(&self) -> f32 {
        let limiter = self.limiter.gain().max(1.0e-6);
        self.compressor.reduction_db() - 20.0 * limiter.log10()
    }

    /// Takes the settings of `d`; nothing is allocated.
    pub fn set(&mut self, d: &Dynamics, rate: f32) {
        let level = self.compressor.level;
        self.compressor = Compressor {
            level,
            ..Compressor::new(d, rate)
        };
        self.limiter.set(d, rate);
    }

    #[inline]
    pub fn next(&mut self, l: f32, r: f32) -> (f32, f32) {
        let (l, r) = self.compressor.next(l, r);
        self.limiter.next(l, r)
    }
}

/// The per-sample coefficient of a glide of `seconds` at `rate`.
fn coefficient(seconds: f32, rate: f32) -> f32 {
    1.0 - (-1.0 / (finite(seconds, 0.01).max(1.0e-4) * rate)).exp()
}

/// `v`, or `or` when it is no number.
fn finite(v: f32, or: f32) -> f32 {
    if v.is_finite() { v } else { or }
}

#[cfg(test)]
mod tests {
    use super::*;
    use alloc::vec::Vec;

    const RATE: f32 = 48_000.0;

    /// A deterministic noise in `[-1, 1)`.
    fn noise(seed: &mut u32) -> f32 {
        *seed ^= *seed << 13;
        *seed ^= *seed >> 17;
        *seed ^= *seed << 5;
        (*seed as f32 / u32::MAX as f32) * 2.0 - 1.0
    }

    /// The highest `out` reaches between its samples too, on a curve
    /// sixteen times finer than its samples, read through a long windowed
    /// sinc.
    fn true_peak(out: &[f32]) -> f32 {
        const HALF: i32 = 32;
        let mut peak = 0.0f32;
        for i in HALF as usize..out.len().saturating_sub(HALF as usize) {
            for s in 0..16 {
                let t = s as f64 / 16.0;
                let mut y = 0.0f64;
                for k in -HALF + 1..=HALF {
                    let x = f64::from(k) - t;
                    let sinc = if x.abs() < 1e-9 {
                        1.0
                    } else {
                        (core::f64::consts::PI * x).sin() / (core::f64::consts::PI * x)
                    };
                    let w = 0.5 + 0.5 * (core::f64::consts::PI * x / f64::from(HALF)).cos();
                    y += sinc * w * f64::from(out[(i as i32 + k) as usize]);
                }
                peak = peak.max(y.abs() as f32);
            }
        }
        peak
    }

    #[test]
    fn the_limiter_never_passes_the_ceiling() {
        let d = Dynamics::default();
        let ceiling = 10.0f32.powf(d.ceiling / 20.0);
        let mut seed = 7u32;
        let mut limiter = Limiter::new(&d, RATE);
        let (mut left, mut right) = (Vec::new(), Vec::new());
        // Bursts of loud noise, single spikes, a hot sine and silence.
        for i in 0..96_000 {
            let x = match i / 12_000 {
                0 => noise(&mut seed) * 4.0,
                1 => {
                    if i % 997 == 0 {
                        30.0
                    } else {
                        0.0
                    }
                }
                2 => (i as f32 * 0.37).sin() * 3.0,
                3 => 0.0,
                4 => (i as f32 * 2.9).sin() * 2.0,
                _ => noise(&mut seed) * (i % 5000) as f32 / 1000.0,
            };
            let (l, r) = limiter.next(x, -0.5 * x);
            assert!(l.abs() <= ceiling && r.abs() <= ceiling, "{l} {r} at {i}");
            left.push(l);
            right.push(r);
        }
        // Between samples too, within a hair of the interpolator's error.
        for out in [&left, &right] {
            let peak = true_peak(out);
            assert!(peak <= ceiling * 1.02, "true peak {peak} over {ceiling}");
        }
    }

    #[test]
    fn the_limiter_leaves_a_quiet_signal_as_it_was_but_late() {
        let d = Dynamics::default();
        let mut limiter = Limiter::new(&d, RATE);
        let latency = limiter.latency();
        let input: Vec<f32> = (0..4800).map(|i| (i as f32 * 0.05).sin() * 0.5).collect();
        let out: Vec<f32> = input.iter().map(|&x| limiter.next(x, x).0).collect();
        for i in latency..out.len() {
            assert!((out[i] - input[i - latency]).abs() < 1e-6, "{i}");
        }
        assert_eq!(limiter.gain(), 1.0);
    }

    #[test]
    fn the_limiter_is_down_before_a_peak_and_lets_go_after() {
        let d = Dynamics::default();
        let mut limiter = Limiter::new(&d, RATE);
        let latency = limiter.latency();
        let mut out = Vec::new();
        for i in 0..48_000 {
            let x = if (10_000..10_010).contains(&i) {
                2.0
            } else {
                0.25
            };
            out.push(limiter.next(x, x).0);
        }
        // The quiet before the burst is turned down ahead of it, smoothly,
        // and left alone before that.
        let ramp = &out[10_000 + latency - 100..10_000 + latency];
        assert!(ramp.windows(2).all(|w| w[1] <= w[0] + 1e-6));
        assert!((ramp[0] - 0.25).abs() < 1e-6 && ramp[99] < 0.15, "{ramp:?}");
        let peak = out.iter().fold(0.0f32, |m, s| m.max(s.abs()));
        // Turned down for its true peak, the overshoot of its edges.
        assert!(peak > 0.7, "the burst comes near the ceiling: {peak}");
        // Long after, back to as it was.
        assert!((out[47_999] - 0.25).abs() < 1e-3, "{}", out[47_999]);
    }

    #[test]
    fn the_compressor_turns_down_what_passes_the_threshold() {
        let d = Dynamics {
            threshold: -12.0,
            ratio: 4.0,
            knee: 0.0,
            ..Dynamics::default()
        };
        let level = |amp: f32| {
            let mut c = Compressor::new(&d, RATE);
            let mut peak = 0.0f32;
            for i in 0..48_000 {
                let (l, _) = c.next((i as f32 * 0.1).sin() * amp, 0.0);
                if i > 24_000 {
                    peak = peak.max(l.abs());
                }
            }
            20.0 * peak.log10()
        };
        // Under the threshold it passes; 12 dB over it comes out 3 dB over.
        assert!((level(0.1) - 20.0 * 0.1f32.log10()).abs() < 0.1);
        let over = level(1.0);
        assert!((over - -9.0).abs() < 1.0, "{over} dB");
        // A soft knee eases into it.
        let soft = Compressor::new(&Dynamics { knee: 6.0, ..d }, RATE);
        assert!(soft.reduction(-12.0) > 0.0 && soft.reduction(-12.0) < 1.0);
        assert_eq!(soft.reduction(-16.0), 0.0);
    }
}
