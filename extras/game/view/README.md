# viso-game-view

The Viso game runtime on a view. When a view's module declares systems
that implement the `viso::game` traits, the view's root starts a game
session that the window's frame loop advances; `GameViewport` shows its
World, drawn as a 3D scene (or flat, through an orthographic rig), and its
sounds play on the app's output device. An app depends on this crate to
run games; the headless runtime underneath is `viso-game`, re-exported as
`viso_game`. `viso new my_game --template game` starts a project on it.

```toml
[dependencies]
viso = "0.1"
viso-game-view = "0.1"
```

```text
import viso::game::{FixedUpdate, FixedFrame}

system Score implements FixedUpdate {
    state points = 0
    @query fn score() -> I64 { points }
    action fixed_update(frame: FixedFrame) { points += 1 }
}

export component Hud {
    view {
        Stack {
            width: fill
            height: fill
            GameViewport { width: fill; height: fill }
            Text("Score: {game.score()}") { width: 100dp; height: 20dp }
        }
    }
}
```

- Views read the game through its systems' `@query` functions on `game`;
  each query a view observes runs once a frame and updates the view only
  when its value changed. `game.pause()`, `game.resume()` and
  `game.is_paused()` control it.
- Keys no UI node takes, and the gamepads, reach the game's input.
- `install_plugin` has every session add a plugin, such as
  `viso-game-rigid`'s physics engine. `set_session_executor` chooses
  whether ticks run in the frame (`SessionExecutor::Inline`, the default in
  a dev run) or on a simulation thread of their own
  (`SessionExecutor::Thread`).
- A reload swaps the session's build at a tick boundary, keeping the World,
  the entities and compatible states. `game_session` reaches the session a
  view root runs, and `install_game_audio` replaces the default output
  device.
- With the `editor` feature (default), a paused game's bodies can be picked
  and dragged in the viewport, and in a development session each finished
  drag is written into its scene's source.
- `render_sheet` draws a headless run as a sheet of frames, what
  `viso test game --sheet` hands back.

## License

Licensed under either of [Apache License, Version 2.0](https://github.com/visoui/viso/blob/HEAD/LICENSE-APACHE) or [MIT license](https://github.com/visoui/viso/blob/HEAD/LICENSE-MIT) at your option.
