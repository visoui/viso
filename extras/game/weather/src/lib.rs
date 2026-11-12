//! A weather kit for a game, a plugin: rain, snow, fog and wind in the
//! world, each easing to what a game sets over the seconds it asks, or
//! drawn from a seed every so often. A game adds [`WeatherKit`] and
//! compiles against `viso_game::natives_with` of it; `.vs` reaches it
//! through `viso::game::weather`:
//!
//! ```text
//! import viso::game::weather::{set_weather, set_wind, cycle, rain, wind};
//!
//! set_weather(cx.world, 0.8f32, 0.0f32, 0.3f32, 10.0f32); // rain in 10 s
//! cycle(cx.world, 7, 120.0f32);                         // a change every 2 min
//! if rain(frame.world) > 0.5f32 { … }
//! ```
//!
//! The weather is a resource of the world, saved with it every tick, so it
//! rolls back and replays; it changes only in the Simulation. The engine
//! knows nothing of it: each frame the kit writes the stage's generic
//! inputs from it ([`Plugin::present`]): the air ([`Atmosphere`]: the fog
//! thickens and the sky greys), what falls round the camera
//! ([`Precipitation`]) and the wind that blows it. A game that wants other
//! weather writes those inputs itself, with or without this kit.

use viso_behavior::native::{Determinism, NativeError, NativeFunction, NativeLibrary, Obj, Vec3};
use viso_ende::{Decoder, Encoder};

use viso_game::kit::{Atmosphere, Precipitation, Stage};
use viso_game::schedule::{FixedUpdate, ResMut, Run};
use viso_game::storage::Resource;
use viso_game::{GameWorld, Plugin, PluginBuild};

/// The strongest wind, in m/s.
pub const MAX_WIND: f32 = 40.0;
/// The longest a change takes, in seconds.
pub const MAX_CHANGE: f32 = 600.0;

/// What the sky does: rain, snow and fog from 0 (none) to 1 (the most),
/// and the wind, in m/s.
#[derive(Debug, Clone, Copy, PartialEq, Default)]
pub struct Sky {
    pub rain: f32,
    pub snow: f32,
    pub fog: f32,
    pub wind: [f32; 3],
}

impl Sky {
    /// `self`'s rain, snow and fog moved `1 / air` of the way to `to`'s,
    /// and its wind `1 / wind` of the way, each when it has ticks left.
    fn toward(self, to: Sky, air: u32, wind: u32) -> Sky {
        let step = |a: f32, b: f32, left: u32| {
            if left == 0 {
                a
            } else {
                a + (b - a) / left as f32
            }
        };
        Sky {
            rain: step(self.rain, to.rain, air),
            snow: step(self.snow, to.snow, air),
            fog: step(self.fog, to.fog, air),
            wind: core::array::from_fn(|i| step(self.wind[i], to.wind[i], wind)),
        }
    }

    fn write(&self, enc: &mut Encoder) {
        for v in [self.rain, self.snow, self.fog] {
            enc.write_f32(v);
        }
        for v in self.wind {
            enc.write_f32(v);
        }
    }

    fn read(dec: &mut Decoder<'_>) -> Option<Sky> {
        let mut v = [0.0f32; 6];
        for x in &mut v {
            *x = dec.read_f32().ok()?;
        }
        Some(Sky {
            rain: v[0],
            snow: v[1],
            fog: v[2],
            wind: [v[3], v[4], v[5]],
        })
    }
}

/// The world's weather: the sky now, the one it eases to and the ticks
/// left to get there (for its rain, snow and fog, and for its wind), and,
/// when it cycles, its seed, the ticks between changes and the tick of the
/// next.
#[derive(Debug, Clone, Copy, PartialEq, Default)]
pub struct Weather {
    pub now: Sky,
    pub to: Sky,
    pub left: u32,
    pub wind_left: u32,
    pub cycle: Option<(u64, u32)>,
    pub next: u64,
}

impl Resource for Weather {
    const NAME: &'static str = "viso::game::weather::Weather";

    fn save(&self, out: &mut Vec<u8>) -> bool {
        let mut enc = Encoder::new();
        self.now.write(&mut enc);
        self.to.write(&mut enc);
        enc.write_u32(self.left);
        enc.write_u32(self.wind_left);
        let (seed, every) = self.cycle.unwrap_or((0, 0));
        enc.write_u64(seed);
        enc.write_u32(every);
        enc.write_u64(self.next);
        out.extend_from_slice(&enc.into_bytes());
        true
    }

    fn load(bytes: &[u8]) -> Option<Weather> {
        let mut dec = Decoder::new(bytes);
        let now = Sky::read(&mut dec)?;
        let to = Sky::read(&mut dec)?;
        let left = dec.read_u32().ok()?;
        let wind_left = dec.read_u32().ok()?;
        let seed = dec.read_u64().ok()?;
        let every = dec.read_u32().ok()?;
        let next = dec.read_u64().ok()?;
        dec.finish().ok()?;
        Some(Weather {
            now,
            to,
            left,
            wind_left,
            cycle: (every > 0).then_some((seed, every)),
            next,
        })
    }
}

/// The weather kit.
#[derive(Debug, Clone, Copy, Default)]
pub struct WeatherKit;

impl Plugin for WeatherKit {
    fn name(&self) -> &str {
        "weather"
    }

    fn natives(&self) -> &'static [&'static NativeLibrary] {
        &WEATHER_LIBRARIES
    }

    fn build(&self, game: &mut PluginBuild<'_>) {
        game.resource(Weather::default())
            .add_systems(FixedUpdate, run_weather);
    }

    fn fork(&self) -> Box<dyn Plugin> {
        Box::new(WeatherKit)
    }

    fn present(&self, world: &GameWorld, stage: &mut Stage) {
        let Some(sky) = world.store().resource::<Weather>().map(|w| w.now) else {
            return;
        };
        stage.set_atmosphere(Some(air(&sky)));
        stage.set_precipitation(Precipitation {
            rain: unit(sky.rain),
            snow: unit(sky.snow),
            ..Precipitation::NONE
        });
        stage.set_wind(sky.wind);
    }
}

/// `v` in `[0, 1]`, 0 when not finite.
fn unit(v: f32) -> f32 {
    if v.is_finite() {
        v.clamp(0.0, 1.0)
    } else {
        0.0
    }
}

/// The air under `sky`: greyer and thicker the wetter and foggier it is,
/// paler under snow.
pub fn air(sky: &Sky) -> Atmosphere {
    let (rain, snow, fog) = (unit(sky.rain), unit(sky.snow), unit(sky.fog));
    let wet = rain.max(snow);
    let grey = [0.46, 0.49, 0.53];
    let pale = [0.78, 0.8, 0.84];
    let toward = if snow > rain { pale } else { grey };
    let clear = Atmosphere::CLEAR;
    let t = (0.8 * wet + 0.5 * fog).min(1.0);
    let colour: [f32; 3] = core::array::from_fn(|i| clear.sky[i] + (toward[i] - clear.sky[i]) * t);
    Atmosphere {
        fog: colour,
        density: clear.density + 0.06 * fog + 0.012 * rain + 0.025 * snow,
        start: clear.start,
        sky: colour,
        ..clear
    }
}

/// A fraction in `[0, 1)` from `seed` and `n`: splitmix64.
fn draw(seed: u64, n: u64) -> f32 {
    let mut z = seed ^ n.wrapping_mul(0x9e37_79b9_7f4a_7c15);
    z = (z ^ (z >> 30)).wrapping_mul(0xbf58_476d_1ce4_e5b9);
    z = (z ^ (z >> 27)).wrapping_mul(0x94d0_49bb_1331_11eb);
    ((z ^ (z >> 31)) >> 40) as f32 / (1u32 << 24) as f32
}

/// The sky a cycling weather of `seed` turns to at its `n`th change: clear
/// half the time, else rain or, one time in four, snow, some fog with
/// either, and a wind from any side.
fn drawn(seed: u64, n: u64) -> Sky {
    let k = |i: u64| draw(seed, n * 8 + i);
    let wet = k(0) >= 0.5;
    let snow = wet && k(1) < 0.25;
    let amount = 0.3 + 0.7 * k(2);
    let speed = 12.0 * k(3) * k(3);
    // Eight sides, a fixed table: no transcendental on the tick.
    const SIDES: [[f32; 2]; 8] = [
        [1.0, 0.0],
        [0.707_106_77, 0.707_106_77],
        [0.0, 1.0],
        [-0.707_106_77, 0.707_106_77],
        [-1.0, 0.0],
        [-0.707_106_77, -0.707_106_77],
        [0.0, -1.0],
        [0.707_106_77, -0.707_106_77],
    ];
    let side = SIDES[(k(4) * 8.0) as usize % 8];
    Sky {
        rain: if wet && !snow { amount } else { 0.0 },
        snow: if snow { amount } else { 0.0 },
        fog: if wet { 0.5 * k(5) } else { 0.15 * k(5) },
        wind: [side[0] * speed, 0.0, side[1] * speed],
    }
}

/// Eases the sky a tick toward where it goes, and, cycling, turns it to the
/// next drawn sky when that is due.
fn run_weather(mut weather: ResMut<Weather>, run: Run) {
    let w = *weather;
    let mut next = w;
    if let Some((seed, every)) = w.cycle
        && run.tick >= w.next
    {
        next.to = drawn(seed, run.tick / u64::from(every.max(1)));
        next.left = (every / 4).max(1);
        next.wind_left = next.left;
        next.next = run.tick + u64::from(every.max(1));
    }
    if next.left > 0 || next.wind_left > 0 {
        next.now = next.now.toward(next.to, next.left, next.wind_left);
        next.left = next.left.saturating_sub(1);
        next.wind_left = next.wind_left.saturating_sub(1);
    }
    if next != w {
        *weather = next;
    }
}

/// `v` in `[0, 1]`.
fn amount(what: &str, v: f32) -> Result<f32, NativeError> {
    if v.is_finite() && (0.0..=1.0).contains(&v) {
        Ok(v)
    } else {
        Err(NativeError::new(format!("{what} is from 0 to 1, not {v}")))
    }
}

/// Ticks of `seconds` at the world's tick rate.
fn ticks(world: &GameWorld, seconds: f32) -> Result<u32, NativeError> {
    if !(seconds.is_finite() && (0.0..=MAX_CHANGE).contains(&seconds)) {
        return Err(NativeError::new(
            "a weather change takes from 0 to 600 seconds",
        ));
    }
    Ok((seconds / world.tick_seconds()).round() as u32)
}

/// Sets where the weather's rain, snow and fog go (`wind` false) or its
/// wind does, over `left` ticks (at once for none).
fn turn(
    world: &GameWorld,
    wind: bool,
    to: impl FnOnce(&mut Sky),
    left: u32,
) -> Result<(), NativeError> {
    world.update_resource::<Weather>(|w| {
        to(&mut w.to);
        match (wind, left) {
            (false, 0) => {
                (w.now.rain, w.now.snow, w.now.fog) = (w.to.rain, w.to.snow, w.to.fog);
            }
            (true, 0) => w.now.wind = w.to.wind,
            _ => {}
        }
        if wind {
            w.wind_left = left;
        } else {
            w.left = left;
        }
    })?;
    Ok(())
}

/// The sky of `world`, clear without the kit.
fn sky(world: &GameWorld) -> Sky {
    world
        .store()
        .resource::<Weather>()
        .map_or(Sky::default(), |w| w.now)
}

/// What every weather native is: reproducible across platforms.
const fn simulation(f: NativeFunction) -> NativeFunction {
    f.reproducible(Determinism::CrossPlatform)
}

static WEATHER_FUNCTIONS: [NativeFunction; 7] = [
    simulation(
        viso_behavior::native!(action "set_weather" |_cx, world: Obj<GameWorld>, rain: f32, snow: f32, fog: f32, seconds: f32| -> () {
            let (rain, snow, fog) = (amount("rain", rain)?, amount("snow", snow)?, amount("fog", fog)?);
            let left = ticks(&world, seconds)?;
            turn(&world, false, |s| {
                s.rain = rain;
                s.snow = snow;
                s.fog = fog;
            }, left)
        }),
    ),
    simulation(
        viso_behavior::native!(action "set_wind" |_cx, world: Obj<GameWorld>, wind: Vec3, seconds: f32| -> () {
            if !(wind.length().is_finite() && wind.length() <= MAX_WIND) {
                return Err(NativeError::new("a wind is finite and at most 40 m/s"));
            }
            let left = ticks(&world, seconds)?;
            turn(&world, true, |s| s.wind = wind.to_array(), left)
        }),
    ),
    simulation(
        viso_behavior::native!(action "cycle" |_cx, world: Obj<GameWorld>, seed: i64, seconds: f32| -> () {
            let every = ticks(&world, seconds)?;
            world.update_resource::<Weather>(|w| {
                w.cycle = (every > 0).then_some((seed.cast_unsigned(), every));
                w.next = 0;
            })?;
            Ok(())
        }),
    ),
    simulation(
        viso_behavior::native!(fn "rain" |_cx, world: Obj<GameWorld>| -> f32 {
            Ok(sky(&world).rain)
        }),
    ),
    simulation(
        viso_behavior::native!(fn "snow" |_cx, world: Obj<GameWorld>| -> f32 {
            Ok(sky(&world).snow)
        }),
    ),
    simulation(
        viso_behavior::native!(fn "fog" |_cx, world: Obj<GameWorld>| -> f32 {
            Ok(sky(&world).fog)
        }),
    ),
    simulation(
        viso_behavior::native!(fn "wind" |_cx, world: Obj<GameWorld>| -> Vec3 {
            Ok(Vec3::from_array(sky(&world).wind))
        }),
    ),
];

/// What the plugin links.
static WEATHER_LIBRARIES: [&NativeLibrary; 1] = [&WEATHER];

/// The weather kit's library.
pub static WEATHER: NativeLibrary = NativeLibrary {
    path: "viso::game::weather",
    version: 1,
    functions: &WEATHER_FUNCTIONS,
    types: &[],
    traits: &[],
    derives: &[],
    widgets: &[],
    session: None,
};
