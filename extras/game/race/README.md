# viso-game-race

A race kit for Viso games: a track of gates in order, racers that pass them
lap after lap, and the standings. It is an optional extra of the Viso game
runtime (`viso-game` / `viso-game-view`), added to a game as a plugin;
`.vs` lays the track and enters racers through `viso::game::race`.

```text
import viso::game::race::{track, join, place, lap, finished, standings};

track(cx.world, [
    Vec3F32::new(0.0f32, 0.9f32, 0.0f32),
    Vec3F32::new(20.0f32, 0.9f32, 0.0f32),
    Vec3F32::new(20.0f32, 0.9f32, 20.0f32),
], 6.0f32, 2);                              // gates 6 wide; 2 laps
join(cx.world, car);
let first = standings(frame.world)[0];
```

The host adds `Race` and compiles the game against its natives:

```rust
use viso_game::{Plugin, Scheduler};
use viso_game_race::Race;

let natives = viso_game::natives_with(&[&Race])?;
// Compile the `.vs` against `natives`, make its `Vm` and link it, then:
let mut game = Scheduler::with_plugins(vm, viso_game::DEFAULT_SEED, [Box::new(Race) as Box<dyn Plugin>])?;
```

- The first gate is the start and the finish. A racer passes a gate by
  standing inside it, and only the next one counts, so cutting the course
  gains nothing. A lap is every gate and the first again.
- `place`, `lap` and `finished` read a racer; `standings` ranks the finished
  by the tick they finished, then the rest by gates passed and the share of
  the way to the next.
- Gates are entities (`Gate`) and racers carry a `Racer`, so the race saves
  with the world every tick and rolls back.
- It is one set of rules; a game with others writes its own.

## License

Licensed under either of [Apache License, Version 2.0](https://github.com/visoui/viso/blob/HEAD/LICENSE-APACHE) or [MIT license](https://github.com/visoui/viso/blob/HEAD/LICENSE-MIT) at your option.
