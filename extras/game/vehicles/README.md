# viso-game-vehicles

A vehicles kit for Viso games: roads of waypoints, and cars on wheels that
drive them on their own. It is an optional extra of the Viso game runtime
(`viso-game` / `viso-game-view`), added to a game as a plugin; `.vs` lays
roads and hands cars to the autopilot through `viso::game::vehicles`.

```text
import viso::game::kit::Wheels;
import viso::game::vehicles::{road, autopilot, release, arrived, leg};

cx.kit.vehicle(car, Wheels::new());            // the car's wheels
let ring = road(cx.world, [a, b, c, d], true);  // a loop through four points
autopilot(frame.world, car, ring, 12.0f32);     // up to 12 m/s
if arrived(frame.world, car) { … }              // the end of an open road
```

The host adds `Vehicles`, beside a physics engine with wheels such as
`viso-game-rigid`'s, and compiles the game against its natives:

```rust
use viso_game::{Plugin, Scheduler};
use viso_game_rigid::RigidPhysics;
use viso_game_vehicles::Vehicles;

let natives = viso_game::natives_with(&[&Vehicles])?;
// Compile the `.vs` against `natives`, make its `Vm` and link it, then:
let mut game = Scheduler::with_plugins(vm, viso_game::DEFAULT_SEED, [
    Box::new(RigidPhysics) as Box<dyn Plugin>,
    Box::new(Vehicles),
])?;
```

- A car on autopilot heads for the next waypoint of its road, taking the
  one after once it is near. It steers by where that lies across its nose,
  holds its top speed on the straight, brakes in time for a corner by how
  sharp it is, and keeps its gap to the cars on autopilot ahead. At the end
  of an open road it brakes to a stop.
- It drives through the car's `Vehicle`, its throttle and steer written in
  `PrePhysics`. `release` hands the car back; `leg` reads the waypoint it
  is heading for.
- Roads are entities (`Waypoint`) and the autopilot a component
  (`Autopilot`), so both save with the world, roll back and replay; the
  arithmetic is plain single precision. `drive` is one car's step on its
  own: its throttle and steer, and its autopilot moved on.

## License

Licensed under either of [Apache License, Version 2.0](https://github.com/visoui/viso/blob/HEAD/LICENSE-APACHE) or [MIT license](https://github.com/visoui/viso/blob/HEAD/LICENSE-MIT) at your option.
