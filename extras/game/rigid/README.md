# viso-game-rigid

Rigid-body physics for Viso games, backed by Box3D (`viso-box3d`). `Rigid`
is a physics engine behind the game runtime's physics contract, in place of
the built-in arcade engine; the game's `.vs` runs unchanged on it. It is an
optional extra of the Viso game runtime (`viso-game` / `viso-game-view`).

An app has every game session step on it by installing its plugin at start:

```rust
impl Application for Game {
    fn new(_cx: &mut AppCx) -> Self {
        viso_game_view::install_plugin(|| Box::new(viso_game_rigid::RigidPhysics));
        // Or, for a side view's flat world:
        // viso_game_view::install_plugin(|| Box::new(viso_game_rigid::PlanarPhysics));
        Game
    }
    // …
}
```

A host running a game without a view starts it on the engine directly:

```rust
let mut game = Scheduler::with_physics(vm, seed, Box::new(Rigid::new()))?;
```

- `Rigid` owns its bodies, islands, contact graph and sleep state. It reads
  `Body`, `Collider`, `Transform`, `Velocity` and `Character` on the pages
  changed since its last step and writes back `Transform` and `Velocity`
  for the bodies the step moved, so a sleeping body costs it a page stamp per tick.
- Static cells become static bodies, made and dropped with their cells. A
  character is a kinematic capsule a mover walks through the rigid world.
- `Joint` entities become Box3D joints, and a body with a `Vehicle` (given
  in `.vs` by `kit.vehicle` and its `Wheels`) is a raycast vehicle carried
  on four sprung rays.
- `Rigid::planar` (`PlanarPhysics`) holds every body to the `x`–`y` plane
  it starts in, turning about `z`: the 2D server of a side view.
- A one-way collider (`Bundle.one_way()`, a tilemap's one-way tiles) stops
  only what comes down onto its top.
- `Rigid::new()` steps on `default_workers()` threads (half the machine's, at
  most four, two on a phone, one on the web); `Rigid::new().workers(n)` on `n`.
  The result is the same bits on any number.

`examples/game2d` steps on `PlanarPhysics`; `examples/game3d` and
`examples/vale` on `RigidPhysics`.

## License

Licensed under either of [Apache License, Version 2.0](https://github.com/visoui/viso/blob/HEAD/LICENSE-APACHE) or [MIT license](https://github.com/visoui/viso/blob/HEAD/LICENSE-MIT) at your option.

It builds on `viso-box3d`, the vendored Rust port of [Box3D](https://github.com/erincatto/box3d) by Erin Catto, which is under the [MIT license](https://github.com/visoui/viso/blob/HEAD/vendor/box3d/LICENSE).
