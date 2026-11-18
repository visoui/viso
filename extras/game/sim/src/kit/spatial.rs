//! Where a sound is heard from: a mono source placed around a listener's
//! head and rendered to two ears.
//!
//! A [`Placement`] is the geometry, in the listener's frame: the direction
//! to the source, its distance, how much stands between ([`occlusion`],
//! which a game drives from raycasts) and how it falls off with distance
//! ([`Falloff`]: inverse, linear or exponential, with a rolloff). A
//! [`Spatializer`] is the signal path of one voice: the distance gain, air
//! absorption (a low-pass whose corner falls with distance), the occlusion's
//! low-pass and loss, a pinna cue darkening a source behind, and a
//! spherical head: the far ear hears the sound later (the interaural time
//! difference, Woodworth's formula) and through the head's shadow, a
//! first-order filter per ear whose high-frequency gain the angle to that
//! ear sets (the interaural level difference, rising with frequency). A
//! moved placement glides there over a few milliseconds, so a sound
//! crossing the head neither zippers nor clicks. Doppler is a rate:
//! [`doppler`] gives the factor a voice's pitch takes.
//!
//! [`occlusion`]: Placement::occlusion

/// The speed of sound, in metres a second.
pub const SPEED_OF_SOUND: f32 = 343.0;
/// The head's radius, in metres.
pub const HEAD_RADIUS: f32 = 0.0875;
/// The longest interaural time difference, in seconds: a source at one ear.
pub const MAX_ITD: f32 = HEAD_RADIUS / SPEED_OF_SOUND * (core::f32::consts::FRAC_PI_2 + 1.0);
/// The metres over which air halves the corner of its low-pass, roughly:
/// a source 50 m away loses its highs above 10 kHz.
const AIR_METRES: f32 = 50.0;
/// The lowest corner of air absorption and of full occlusion, in hertz.
const AIR_FLOOR: f32 = 1_000.0;
const OCCLUDED_CORNER: f32 = 600.0;
/// The gain a fully occluded source keeps.
const OCCLUDED_GAIN: f32 = 0.3;
/// The corner of the pinna's shelf, in hertz, and how much of what is above
/// it a source straight behind loses.
const PINNA_CORNER: f32 = 3_500.0;
const PINNA_DEPTH: f32 = 0.7;
/// The shadow's smallest high-frequency gain, at the angle it is reached.
const SHADOW_MIN: f32 = 0.1;
const SHADOW_ANGLE: f32 = 150.0 * core::f32::consts::PI / 180.0;
/// Seconds a moved placement takes to glide most of the way.
const GLIDE: f32 = 0.015;
/// Samples between two retunes of the filters.
const CONTROL: u32 = 16;
/// The delay line's length: room for the longest ITD at 192 kHz.
const RING: usize = 128;

/// How a source's gain falls with its distance.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum DistanceModel {
    /// `reference / (reference + rolloff * (d - reference))`: the physical
    /// fall of 6 dB a doubling at rolloff 1.
    #[default]
    Inverse,
    /// From full at `reference` down to `1 - rolloff` at `max`, straight.
    Linear,
    /// `(d / reference) ^ -rolloff`.
    Exponential,
}

/// How a source falls off with distance: full within `reference` metres,
/// held from `max` on, by `model` and `rolloff` between; `air` scales its
/// air absorption (0 none, 1 a clear day's).
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Falloff {
    pub model: DistanceModel,
    pub reference: f32,
    pub max: f32,
    pub rolloff: f32,
    pub air: f32,
}

impl Default for Falloff {
    /// Inverse distance from 1 m to 500 m, a clear day's air.
    fn default() -> Falloff {
        Falloff {
            model: DistanceModel::Inverse,
            reference: 1.0,
            max: 500.0,
            rolloff: 1.0,
            air: 1.0,
        }
    }
}

impl Falloff {
    /// The gain at `distance` metres, in `[0, 1]`.
    pub fn gain(&self, distance: f32) -> f32 {
        let reference = finite(self.reference, 1.0).max(1.0e-3);
        let max = finite(self.max, reference).max(reference);
        let rolloff = finite(self.rolloff, 1.0).max(0.0);
        let d = finite(distance, 0.0).clamp(reference, max);
        let g = match self.model {
            DistanceModel::Inverse => reference / (reference + rolloff * (d - reference)),
            DistanceModel::Linear => {
                if max > reference {
                    1.0 - rolloff * (d - reference) / (max - reference)
                } else {
                    1.0
                }
            }
            DistanceModel::Exponential => (d / reference).powf(-rolloff),
        };
        finite(g, 0.0).clamp(0.0, 1.0)
    }

    /// The corner of air absorption at `distance` metres, in hertz.
    pub fn air_corner(&self, distance: f32) -> f32 {
        let metres = finite(distance, 0.0).max(0.0) * finite(self.air, 1.0).max(0.0);
        (20_000.0 / (1.0 + metres / AIR_METRES)).max(AIR_FLOOR)
    }
}

/// Where a source is from the listener.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Placement {
    /// The direction to it in the listener's frame: `x` to the right, `y`
    /// up, `z` ahead. Need not be unit; zero is straight ahead.
    pub dir: [f32; 3],
    /// Metres away.
    pub distance: f32,
    /// How much stands between, in `[0, 1]`: 0 clear, 1 behind a wall.
    pub occlusion: f32,
    pub falloff: Falloff,
}

impl Placement {
    /// A source `distance` metres straight ahead, clear.
    pub fn ahead(distance: f32) -> Placement {
        Placement {
            dir: [0.0, 0.0, 1.0],
            distance,
            occlusion: 0.0,
            falloff: Falloff::default(),
        }
    }

    /// Its unit direction, ahead when it has none.
    fn unit(&self) -> [f32; 3] {
        let d = self.dir.map(|c| finite(c, 0.0));
        let length = (d[0] * d[0] + d[1] * d[1] + d[2] * d[2]).sqrt();
        if length > 1.0e-6 {
            d.map(|c| c / length)
        } else {
            [0.0, 0.0, 1.0]
        }
    }

    /// The gain distance and occlusion leave it.
    pub fn gain(&self) -> f32 {
        let occlusion = finite(self.occlusion, 0.0).clamp(0.0, 1.0);
        self.falloff.gain(self.distance) * (1.0 - (1.0 - OCCLUDED_GAIN) * occlusion)
    }
}

/// The rate factor of a source closing on the listener at `source` metres a
/// second while the listener closes on it at `listener` (each negative when
/// moving apart): above 1 nearing, in `[0.5, 2]`.
pub fn doppler(source: f32, listener: f32) -> f32 {
    let c = SPEED_OF_SOUND;
    let source = finite(source, 0.0).clamp(-0.9 * c, 0.9 * c);
    let listener = finite(listener, 0.0).clamp(-0.9 * c, 0.9 * c);
    ((c + listener) / (c - source)).clamp(0.5, 2.0)
}

/// The interaural time difference of a source in unit direction `dir`, in
/// seconds: positive when the right ear hears it first.
pub fn itd(dir: [f32; 3]) -> f32 {
    let lateral = finite(dir[0], 0.0).clamp(-1.0, 1.0);
    let angle = lateral.abs().asin();
    (HEAD_RADIUS / SPEED_OF_SOUND * (angle + angle.sin())).copysign(lateral)
}

/// The high-frequency gain of the head's shadow at an ear `angle` radians
/// from the source, in `[0.1, 2]`: 2 facing it, 0.1 at the shadow's deepest.
pub fn shadow(angle: f32) -> f32 {
    let t = (finite(angle, 0.0).abs() / SHADOW_ANGLE * core::f32::consts::PI).cos();
    (1.0 + SHADOW_MIN * 0.5) + (1.0 - SHADOW_MIN * 0.5) * t
}

/// What a moved placement glides to.
#[derive(Debug, Clone, Copy, PartialEq)]
struct Aim {
    gain: f32,
    /// Each ear's delay, in samples, and its shadow's high-frequency gain.
    delay: [f32; 2],
    shadow: [f32; 2],
    /// The share of the highs above the pinna's corner a source behind
    /// loses.
    back: f32,
    air: f32,
    occluded: f32,
}

/// A first-order filter per ear: the head's shadow.
#[derive(Debug, Clone, Copy, PartialEq)]
struct Shelf {
    b0: f32,
    b1: f32,
    a1: f32,
    x1: f32,
    y1: f32,
}

impl Shelf {
    const FLAT: Shelf = Shelf {
        b0: 1.0,
        b1: 0.0,
        a1: 0.0,
        x1: 0.0,
        y1: 0.0,
    };

    /// `(2ω0 + αs) / (2ω0 + s)` through the bilinear transform, ω0 the
    /// head's corner `c / a`.
    fn tune(&mut self, alpha: f32, rate: f32) {
        let w = 2.0 * SPEED_OF_SOUND / HEAD_RADIUS;
        let k = 2.0 * rate;
        let norm = 1.0 / (w + k);
        self.b0 = (w + alpha * k) * norm;
        self.b1 = (w - alpha * k) * norm;
        self.a1 = (w - k) * norm;
    }

    #[inline]
    fn next(&mut self, x: f32) -> f32 {
        let y = self.b0 * x + self.b1 * self.x1 - self.a1 * self.y1;
        self.x1 = x;
        self.y1 = y;
        y
    }
}

/// One voice's path through the head: mono in, two ears out.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Spatializer {
    rate: f32,
    /// The per-sample step of a glide.
    glide: f32,
    now: Aim,
    to: Aim,
    /// The low-passes' coefficients and states: air, occlusion (two
    /// poles), the pinna's.
    air: (f32, f32),
    occluded: (f32, f32, f32),
    pinna: (f32, f32),
    shelves: [Shelf; 2],
    ring: [f32; RING],
    at: usize,
    control: u32,
}

impl Spatializer {
    /// A path at `rate` hertz, its source straight ahead at the reference
    /// distance.
    pub fn new(rate: f32) -> Spatializer {
        let rate = finite(rate, 48_000.0).clamp(8_000.0, 192_000.0);
        let flat = Aim {
            gain: 1.0,
            delay: [0.0; 2],
            shadow: [shadow(core::f32::consts::FRAC_PI_2); 2],
            back: 0.0,
            air: 20_000.0,
            occluded: 20_000.0,
        };
        let mut s = Spatializer {
            rate,
            glide: 1.0 - (-1.0 / (GLIDE * rate)).exp(),
            now: flat,
            to: flat,
            air: (1.0, 0.0),
            occluded: (1.0, 0.0, 0.0),
            pinna: (pole(PINNA_CORNER, rate), 0.0),
            shelves: [Shelf::FLAT; 2],
            ring: [0.0; RING],
            at: 0,
            control: 0,
        };
        s.retune();
        s
    }

    /// Glides to `place`.
    pub fn aim(&mut self, place: &Placement) {
        let dir = place.unit();
        let distance = finite(place.distance, 0.0).max(0.0);
        // Near the head the image draws to its middle, so a source at the
        // listener's feet does not flip from ear to ear.
        let near = (distance / 0.5).min(1.0);
        let lateral = dir[0] * near;
        let delay = itd([lateral, dir[1], dir[2]]) * self.rate;
        // The angle between each ear's axis (left, right) and the source.
        let ears = [
            (-lateral).clamp(-1.0, 1.0).acos(),
            lateral.clamp(-1.0, 1.0).acos(),
        ];
        let occlusion = finite(place.occlusion, 0.0).clamp(0.0, 1.0);
        self.to = Aim {
            gain: place.gain(),
            delay: [delay.max(0.0), (-delay).max(0.0)],
            shadow: ears.map(shadow),
            back: (-dir[2]).max(0.0) * PINNA_DEPTH * near,
            air: place.falloff.air_corner(distance),
            occluded: 20_000.0 * (OCCLUDED_CORNER / 20_000.0).powf(occlusion),
        };
    }

    /// Goes to `place` at once: a voice starting.
    pub fn snap(&mut self, place: &Placement) {
        self.aim(place);
        self.now = self.to;
        self.retune();
    }

    /// The gain it glides to: distance's and occlusion's.
    pub fn gain(&self) -> f32 {
        self.to.gain
    }

    /// Recomputes the filters from where the glide is.
    fn retune(&mut self) {
        let rate = self.rate;
        self.air.0 = pole(self.now.air, rate);
        self.occluded.0 = pole(self.now.occluded, rate);
        for (shelf, &alpha) in self.shelves.iter_mut().zip(&self.now.shadow) {
            shelf.tune(alpha, rate);
        }
    }

    /// The next sample of each ear, left and right, for `x` in.
    #[inline]
    pub fn next(&mut self, x: f32) -> (f32, f32) {
        let k = self.glide;
        let (now, to) = (&mut self.now, &self.to);
        now.gain += (to.gain - now.gain) * k;
        now.back += (to.back - now.back) * k;
        for e in 0..2 {
            now.delay[e] += (to.delay[e] - now.delay[e]) * k;
        }
        if self.control == 0 {
            now.air += (to.air - now.air) * k * CONTROL as f32;
            now.occluded += (to.occluded - now.occluded) * k * CONTROL as f32;
            for e in 0..2 {
                now.shadow[e] += (to.shadow[e] - now.shadow[e]) * (k * CONTROL as f32).min(1.0);
            }
            self.retune();
        }
        self.control = (self.control + 1) % CONTROL;
        // Air, then the wall, then the pinna.
        self.air.1 += (x - self.air.1) * self.air.0;
        let o = &mut self.occluded;
        o.1 += (self.air.1 - o.1) * o.0;
        o.2 += (o.1 - o.2) * o.0;
        let y = o.2;
        self.pinna.1 += (y - self.pinna.1) * self.pinna.0;
        let y = (y - (y - self.pinna.1) * self.now.back) * self.now.gain;
        // Each ear reads the line its delay back, between samples.
        self.ring[self.at] = y;
        let mut ears = [0.0f32; 2];
        for (e, ear) in ears.iter_mut().enumerate() {
            let delay = self.now.delay[e].clamp(0.0, (RING - 2) as f32);
            let whole = delay as usize;
            let frac = delay - whole as f32;
            let a = self.ring[(self.at + RING - whole) % RING];
            let b = self.ring[(self.at + RING - whole - 1) % RING];
            *ear = self.shelves[e].next(a + (b - a) * frac);
        }
        self.at = (self.at + 1) % RING;
        (ears[0], ears[1])
    }
}

/// The coefficient of a one-pole low-pass of corner `hz` at `rate`.
fn pole(hz: f32, rate: f32) -> f32 {
    let hz = finite(hz, 20_000.0).clamp(10.0, rate * 0.45);
    1.0 - (-core::f32::consts::TAU * hz / rate).exp()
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

    fn at(dir: [f32; 3], distance: f32) -> Placement {
        Placement {
            dir,
            distance,
            ..Placement::ahead(distance)
        }
    }

    /// Each ear's energy at `hz` from a sine through a path at `place`,
    /// after it settles.
    fn ears(place: &Placement, hz: f32) -> (f32, f32) {
        let mut s = Spatializer::new(RATE);
        s.snap(place);
        let (mut l, mut r) = (0.0, 0.0);
        for i in 0..24_000 {
            let x = (i as f32 * core::f32::consts::TAU * hz / RATE).sin();
            let (a, b) = s.next(x);
            if i >= 4_800 {
                l += a * a;
                r += b * b;
            }
        }
        (l, r)
    }

    fn db(a: f32, b: f32) -> f32 {
        10.0 * (a / b).log10()
    }

    #[test]
    fn distance_models_fall_as_they_say() {
        let inverse = Falloff {
            reference: 2.0,
            max: 100.0,
            ..Falloff::default()
        };
        assert_eq!(inverse.gain(0.5), 1.0, "full within the reference");
        assert!(
            (inverse.gain(4.0) - 0.5).abs() < 1e-6,
            "{}",
            inverse.gain(4.0)
        );
        assert!(
            (inverse.gain(1000.0) - inverse.gain(100.0)).abs() < 1e-7,
            "held past max"
        );
        let linear = Falloff {
            model: DistanceModel::Linear,
            ..inverse
        };
        assert!((linear.gain(51.0) - 0.5).abs() < 1e-6);
        assert_eq!(linear.gain(100.0), 0.0);
        let exponential = Falloff {
            model: DistanceModel::Exponential,
            rolloff: 2.0,
            ..inverse
        };
        assert!((exponential.gain(4.0) - 0.25).abs() < 1e-6);
        // Every model falls with distance, a gentler rolloff slower.
        for model in [
            DistanceModel::Inverse,
            DistanceModel::Linear,
            DistanceModel::Exponential,
        ] {
            let f = Falloff { model, ..inverse };
            let gains: Vec<f32> = (0..60).map(|d| f.gain(d as f32 * 2.0)).collect();
            assert!(gains.windows(2).all(|w| w[1] <= w[0]), "{model:?}");
            let gentle = Falloff { rolloff: 0.5, ..f };
            assert!(gentle.gain(30.0) > f.gain(30.0), "{model:?}");
        }
        // Nonsense falls back to something finite.
        let wild = Falloff {
            reference: f32::NAN,
            max: -1.0,
            rolloff: f32::INFINITY,
            ..Falloff::default()
        };
        assert!(wild.gain(f32::NAN).is_finite());
    }

    #[test]
    fn air_takes_the_highs_of_a_far_source() {
        let f = Falloff::default();
        assert_eq!(f.air_corner(0.0), 20_000.0);
        assert!(f.air_corner(50.0) < 10_500.0 && f.air_corner(50.0) > 9_500.0);
        let corners: Vec<f32> = (0..50).map(|d| f.air_corner(d as f32 * 20.0)).collect();
        assert!(corners.windows(2).all(|w| w[1] < w[0] || w[1] == AIR_FLOOR));
        let still = Falloff {
            air: 0.0,
            ..Falloff::default()
        };
        assert_eq!(still.air_corner(400.0), 20_000.0);
        // Rendered: at 300 m an 8 kHz tone loses far more than a 200 Hz one,
        // the distance gain aside.
        let near = |hz| ears(&at([0.0, 0.0, 1.0], 1.0), hz).0;
        let far = |hz| ears(&at([0.0, 0.0, 1.0], 300.0), hz).0;
        let gain = 20.0 * Falloff::default().gain(300.0).log10();
        let low = db(far(200.0), near(200.0)) - gain;
        let high = db(far(8_000.0), near(8_000.0)) - gain;
        assert!(
            low > -1.0 && high < -6.0,
            "{low} dB at 200 Hz, {high} dB at 8 kHz"
        );
    }

    #[test]
    fn the_interaural_time_difference_follows_the_angle() {
        assert_eq!(itd([0.0, 0.0, 1.0]), 0.0);
        let side = itd([1.0, 0.0, 0.0]);
        assert!((side - MAX_ITD).abs() < 1e-9);
        const { assert!(MAX_ITD > 0.00060 && MAX_ITD < 0.00070) };
        assert_eq!(itd([-1.0, 0.0, 0.0]), -side);
        // Rising with the angle from ahead, the same behind as before.
        let by: Vec<f32> = (0..=90)
            .map(|deg| {
                let a = (deg as f32).to_radians();
                itd([a.sin(), 0.0, a.cos()])
            })
            .collect();
        assert!(by.windows(2).all(|w| w[1] > w[0]));
        assert!((itd([0.5, 0.0, 0.866]) - itd([0.5, 0.0, -0.866])).abs() < 1e-9);
        // Rendered: a click on the right reaches the right ear first, by
        // the difference.
        let mut s = Spatializer::new(RATE);
        s.snap(&at([1.0, 0.0, 0.0], 3.0));
        let (mut first_l, mut first_r) = (None, None);
        for i in 0..400 {
            let (l, r) = s.next(if i == 10 { 1.0 } else { 0.0 });
            if first_l.is_none() && l.abs() > 1e-3 {
                first_l = Some(i);
            }
            if first_r.is_none() && r.abs() > 1e-3 {
                first_r = Some(i);
            }
        }
        let lag = first_l.unwrap() as f32 - first_r.unwrap() as f32;
        let want = MAX_ITD * RATE;
        assert!((lag - want).abs() <= 2.0, "{lag} vs {want} samples");
    }

    #[test]
    fn the_head_shadows_the_far_ear_more_the_higher_the_sound() {
        assert!((shadow(0.0) - 2.0).abs() < 1e-6);
        assert!((shadow(SHADOW_ANGLE) - SHADOW_MIN).abs() < 1e-6);
        let right = at([1.0, 0.0, 0.0], 2.0);
        let (l, r) = ears(&right, 150.0);
        let low = db(r, l);
        let (l, r) = ears(&right, 6_000.0);
        let high = db(r, l);
        assert!(low > 0.0 && low < 3.0, "{low} dB at 150 Hz");
        assert!(high > 12.0 && high < 30.0, "{high} dB at 6 kHz");
        // Ahead, the ears hear alike.
        let (l, r) = ears(&at([0.0, 0.0, 1.0], 2.0), 6_000.0);
        assert!(db(r, l).abs() < 0.1);
        // Mirrored, mirrored.
        let (l, r) = ears(&at([-1.0, 0.0, 0.0], 2.0), 6_000.0);
        assert!((db(l, r) - high).abs() < 0.1);
    }

    #[test]
    fn a_source_behind_is_darker_than_one_ahead() {
        let ahead = ears(&at([0.3, 0.0, 0.95], 2.0), 8_000.0);
        let behind = ears(&at([0.3, 0.0, -0.95], 2.0), 8_000.0);
        let loss = db(behind.0 + behind.1, ahead.0 + ahead.1);
        assert!(loss < -4.0, "{loss} dB");
        // Low notes pass the pinna alike.
        let ahead = ears(&at([0.3, 0.0, 0.95], 2.0), 200.0);
        let behind = ears(&at([0.3, 0.0, -0.95], 2.0), 200.0);
        assert!(db(behind.0 + behind.1, ahead.0 + ahead.1).abs() < 0.5);
    }

    #[test]
    fn occlusion_muffles_and_quietens() {
        let clear = at([0.0, 0.0, 1.0], 2.0);
        let walled = Placement {
            occlusion: 1.0,
            ..clear
        };
        assert!((walled.gain() / clear.gain() - OCCLUDED_GAIN).abs() < 1e-6);
        let low = db(ears(&walled, 150.0).0, ears(&clear, 150.0).0);
        let high = db(ears(&walled, 4_000.0).0, ears(&clear, 4_000.0).0);
        assert!(
            low > -13.0 && high < low - 15.0,
            "{low} dB low, {high} dB high"
        );
    }

    #[test]
    fn doppler_rises_nearing_and_falls_leaving() {
        assert_eq!(doppler(0.0, 0.0), 1.0);
        assert!((doppler(34.3, 0.0) - 1.0 / 0.9).abs() < 1e-6);
        assert!((doppler(0.0, -34.3) - 0.9).abs() < 1e-6);
        assert_eq!(doppler(1.0e9, 0.0), 2.0);
        assert_eq!(doppler(f32::NAN, 0.0), 1.0);
    }

    #[test]
    fn a_moved_source_glides_without_a_jump() {
        let mut s = Spatializer::new(RATE);
        s.snap(&at([-1.0, 0.0, 0.0], 2.0));
        let mut last = (0.0f32, 0.0f32);
        let mut worst = 0.0f32;
        for i in 0..9_600 {
            if i == 4_800 {
                s.aim(&at([1.0, 0.0, 0.0], 2.0));
            }
            let x = (i as f32 * core::f32::consts::TAU * 220.0 / RATE).sin();
            let (l, r) = s.next(x);
            assert!(l.is_finite() && r.is_finite());
            if i > 100 {
                worst = worst.max((l - last.0).abs()).max((r - last.1).abs());
            }
            last = (l, r);
        }
        // A 220 Hz sine moves at most about 0.06 a sample at this level.
        assert!(worst < 0.12, "{worst}");
    }
}
