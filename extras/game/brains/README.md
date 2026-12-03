# viso-game-brains

Character AI for Viso games. Each tick a brain looks about it and picks
what to do by scoring each choice from what it sees and what it is: roam
round home, chase the nearest foe in sight, strike one within reach, flee
one when too weak or timid to fight, or go home when it has strayed. It is
an optional extra of the Viso game runtime (`viso-game` /
`viso-game-view`), added to a game as a plugin; `.vs` reaches it through
`viso::game::brains`.

```text
import viso::game::brains::{think, temper, health, reach, mind};

think(cx.world, guard, GameTag::player, 12.0f32, 3.0f32); // foes, sight, speed
reach(cx.world, guard, 1.5f32, 3.0f32);                  // strike reach, roam radius
temper(cx.world, guard, 0.9f32);                         // its courage
health(frame.world, guard, 0.1f32);                      // hurt, it flees
if mind(frame.world, guard) == 2 { … }                   // striking
```

The host adds `Brains` and compiles the game against its natives:

```rust
use viso_game::{Plugin, Scheduler};
use viso_game_brains::Brains;

let natives = viso_game::natives_with(&[&Brains])?;
// Compile the `.vs` against `natives`, make its `Vm` and link it, then:
let mut game = Scheduler::with_plugins(vm, viso_game::DEFAULT_SEED, [Box::new(Brains) as Box<dyn Plugin>])?;
```

- Its confidence is its courage times its health. A foe in sight makes
  chasing worth more the braver and nearer, fleeing worth more the weaker
  and nearer. A foe lost from sight is chased to where it was last seen for
  a while. The choice it holds counts a little more, so it does not flicker.
- `mind` reads the choice as a number, 0 to 4 for `ROAM`, `CHASE`,
  `STRIKE`, `FLEE` and `HOME` (the crate's constants); `after` tells
  whether it is chasing or striking a given foe.
- What it chooses is a `walk` added in `PrePhysics`, so any physics engine
  that walks characters moves it.
- The state is a `Brain` component on the character, in plain single
  precision, so brains save with the world, roll back and replay bit for
  bit.

## License

Licensed under either of [Apache License, Version 2.0](https://github.com/visoui/viso/blob/HEAD/LICENSE-APACHE) or [MIT license](https://github.com/visoui/viso/blob/HEAD/LICENSE-MIT) at your option.
