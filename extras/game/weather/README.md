# viso-game-weather

A weather kit for Viso games: rain, snow, fog and wind in the world, each
easing to what the game sets over the seconds it asks, or drawn from a seed
every so often. It is an optional extra of the Viso game runtime
(`viso-game` / `viso-game-view`), added to a game as a plugin; `.vs` reaches
it through `viso::game::weather`.

```text
import viso::game::weather::{set_weather, set_wind, cycle, rain, wind};

set_weather(cx.world, 0.8f32, 0.0f32, 0.3f32, 10.0f32); // rain, snow, fog; in 10 s
set_wind(cx.world, Vec3F32::new(3.0f32, 0.0f32, 0.0f32), 0.0f32);
cycle(cx.world, 7, 120.0f32);                           // a change every 2 min
if rain(frame.world) > 0.5f32 { … }
```

The host adds `WeatherKit` and compiles the game against its natives:

```rust
use viso_game::{Plugin, Scheduler};
use viso_game_weather::WeatherKit;

let natives = viso_game::natives_with(&[&WeatherKit])?;
// Compile the `.vs` against `natives`, make its `Vm` and link it, then:
let mut game = Scheduler::with_plugins(vm, viso_game::DEFAULT_SEED, [Box::new(WeatherKit) as Box<dyn Plugin>])?;
```

- The weather is a `Weather` resource of the world, saved with it every
  tick, so it rolls back and replays; it changes only in the simulation.
  `rain`, `snow`, `fog` and `wind` read it back.
- The engine knows nothing of it: each frame the kit writes the stage's
  generic inputs from it, the air (`Atmosphere`: the fog thickens and the
  sky greys), what falls round the camera (`Precipitation`) and the wind
  that blows it. `air` gives the `Atmosphere` of a `Sky`.
- A game that wants other weather writes those inputs itself
  (`frame.kit.atmosphere`, `frame.kit.precipitation`, `frame.kit.wind`),
  with or without this kit.

## License

Licensed under either of [Apache License, Version 2.0](https://github.com/visoui/viso/blob/HEAD/LICENSE-APACHE) or [MIT license](https://github.com/visoui/viso/blob/HEAD/LICENSE-MIT) at your option.
