//! The frame's wind: one field that sways what the scene grows.

use core::f32::consts::TAU;
use core::f64::consts::TAU as TAU64;

/// How often a blade flutters in the wind, in cycles a second.
const FLUTTER_HZ: f64 = 1.7;

/// How long flowing water's ripples take to slide along before they
/// restart, in seconds.
pub(crate) const FLOW_PERIOD: f64 = 1.6;

/// How long the clock a material's hooks read runs before it restarts, in
/// seconds: an hour, so a float holds it to a millisecond.
const CLOCK_PERIOD: f64 = 3600.0;

/// The wind over the scene: the direction it blows in, how hard, and the
/// gusts it travels in. It moves by [`time`](Self::time).
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Wind {
    /// The direction it blows in, `x` and `z`; any length but zero.
    pub direction: [f32; 2],
    /// How hard it blows: `0.0` still, `1.0` bending grass most of its
    /// height.
    pub strength: f32,
    /// How far apart its gusts are, in world units.
    pub gust_length: f32,
    /// How fast its gusts travel, in world units a second.
    pub gust_speed: f32,
    /// The time it is at, in seconds: the scene's clock, which a
    /// material's hooks read too.
    pub time: f64,
}

impl Wind {
    /// No wind.
    pub const STILL: Wind = Wind {
        strength: 0.0,
        ..Wind::BREEZE
    };

    /// A light breeze.
    pub const BREEZE: Wind = Wind {
        direction: [1.0, 0.3],
        strength: 0.3,
        gust_length: 14.0,
        gust_speed: 4.0,
        time: 0.0,
    };

    /// Its rows of the frame's block: its direction, strength and gusts'
    /// wavenumber, then the gusts' phase and the flutter's now, and how far
    /// through its cycle flowing water is, and the clock in seconds,
    /// taken modulo an hour.
    pub(crate) fn uniforms(&self) -> [[f32; 4]; 2] {
        // Flowing water's cycle runs whether the wind blows or not.
        let flow = (self.time / FLOW_PERIOD).rem_euclid(1.0) as f32;
        let clock = self.time.rem_euclid(CLOCK_PERIOD) as f32;
        let len = self.direction[0].hypot(self.direction[1]);
        if len <= 0.0 || self.strength <= 0.0 {
            return [[0.0; 4], [0.0, 0.0, flow, clock]];
        }
        let k = TAU / self.gust_length.max(1e-3);
        let gusts = (f64::from(k) * f64::from(self.gust_speed) * self.time).rem_euclid(TAU64);
        let flutter = (self.time * FLUTTER_HZ * TAU64).rem_euclid(TAU64);
        [
            [
                self.direction[0] / len,
                self.direction[1] / len,
                self.strength,
                k,
            ],
            [gusts as f32, flutter as f32, flow, clock],
        ]
    }
}

impl Default for Wind {
    /// [`Wind::BREEZE`].
    fn default() -> Wind {
        Wind::BREEZE
    }
}
