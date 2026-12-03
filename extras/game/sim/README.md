# viso-game

The runtime of the Viso Game Profile: the `viso::game` native schema the
`.vs` compiler checks games against, the fixed-step `Clock`, and the
`Scheduler` that runs a module's systems tick by tick on one `GameWorld`.
It runs headless; `viso-game-view` runs it on a view, with the viewport,
the 3D world and the audio, and is what an app depends on.

A game is a `system`, a component without a view that implements the
scheduler's traits:

```text
import viso::game::{Startup, GameStart, FixedUpdate, FixedFrame, Bundle}
import viso::input::InputAction
import viso::math::Vec3F32

system Stand implements Startup + FixedUpdate {
    action startup(cx: GameStart) {
        cx.spawn(Bundle::block(Vec3F32::new(40.0f32, 1.0f32, 40.0f32)).at(Vec3F32::new(0.0f32, -0.5f32, 0.0f32)))
        cx.spawn(Bundle::player().at(Vec3F32::new(0.0f32, 0.9f32, 0.0f32)))
    }

    action fixed_update(frame: FixedFrame) {
        if frame.input.held(InputAction::jump) {
            for id in frame.world.entities() {
                frame.physics.walk(id, 2.0, 0.0f32)
            }
        }
    }
}
```

A tool links the module against `viso_game::natives()` (or `natives_with`
its plugins) and drives it: `Scheduler::with_seed(vm, viso_game::DEFAULT_SEED)`,
then `step(ticks)`, `world()` and `take_faults()`.

- Every `Startup` hook runs once, as one transaction, before the first
  tick. A tick runs every `FixedUpdate`, every `PrePhysics`, the physics
  step, the contacts that began to every `CollisionListener`, and every
  `PostPhysics`, committing world commands after each phase. A frame runs
  the ticks the clock owes, then every `FrameUpdate`.
- The physics step is a `Physics` engine's: the built-in `Arcade` unless
  the host installs another (`Scheduler::with_physics`, or a `Plugin` such
  as `viso-game-rigid`'s). Plugins add components, resources, Rust systems
  and native libraries; the brains, multibody, race, vehicles and weather
  kits are plugins.
- Each tick reads a frozen `InputSnapshot`, and the world's seeded random
  source is the only randomness a hook has. A `GameSnapshot` captures the
  whole simulation; restoring it resumes tick for tick.
- Sessions for play over a network: rollback peers (`RollbackSession`) and
  a server with its clients (`ServerSession`,
  `ClientSession`); `viso-game-server` carries their packets over UDP.
- Input tapes (`InputTape`) and headless scenarios (`scenario`, what
  `viso test game` runs from `tests/game/`), logic reloads
  (`Scheduler::reload`) and the replay of recent play on reloaded code
  (`keep_history`, `replay_from`).
- The world is one entity space in a paged, versioned store (`storage`).
  Beside it are scenes and levels, tilemaps, voxel terrain, procedural
  content, soft bodies, navigation, the `quick` low-ceremony surface and
  audio systems run on the audio thread (`AudioHost`).
- Features: `std` (default), `dsl` (the headless scenario runner and
  reloads on the compiler) and `scene-edit` (the editor's writes into a
  scene's source).

## License

Licensed under either of [Apache License, Version 2.0](https://github.com/visoui/viso/blob/HEAD/LICENSE-APACHE) or [MIT license](https://github.com/visoui/viso/blob/HEAD/LICENSE-MIT) at your option.
