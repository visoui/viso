# Viso

Viso is a Rust-native, GPU-first framework for apps that run on the desktop, on
phones, in the browser and on embedded boards from one codebase.

You describe the UI in the Viso language (`.vs` files, or small `ui!` /
`component!` blocks in Rust) and write the rest of the app in ordinary Rust.
While you work, `viso run` hot reloads every `.vs` edit into the running app and
keeps its state. A release build compiles the same sources ahead of time: no
interpreter, no source parsing at startup. Underneath, a retained UI tree,
precise invalidation and a batching GPU renderer keep frames cheap.

Documentation: [viso.im](https://viso.im)

## Quick start

```bash
cargo install viso-cli      # the `viso` command
viso new my_app
cd my_app
viso run                    # build, launch, and hot reload on every edit
viso test                   # the scenario tests in tests/ui
```

`viso run ios`, `viso run android` and `viso serve` run the same app on the iOS
Simulator, the Android Emulator and in the browser. `viso doctor` checks what
your machine has for each target.

## A taste

```vs
import viso::i18n::tr

export component App {
    state clicks = 0

    view {
        Column {
            width: fill
            height: fill
            align: Align::center
            justify: Justify::center
            gap: 20dp
            Text(tr("app.clicks", count: clicks)) { font_size: 28sp }
            Button(tr("app.click")) {
                on click { clicks += 1 }
            }
        }
    }
}
```

```rust
use viso::prelude::*;

pub struct App;

impl Application for App {
    fn new(_cx: &mut AppCx) -> Self {
        App
    }

    fn build(&mut self, cx: &mut BuildCx<'_>) {
        viso::view!("app.vs")(cx);
    }
}

fn main() {
    viso::run::<App>();
}
```

`state clicks = 0` is reactive: when the handler changes it, only the text bound
to it is measured and painted again. There is no `redraw()` to call and no tree
to diff.

## Platforms

| Platform | GPU backend |
|---|---|
| macOS | Metal |
| Windows | Direct3D 12 |
| Linux (X11, Wayland) | Vulkan |
| iOS | Metal |
| Android | Vulkan, or OpenGL ES 3 where Vulkan does not open |
| Web | WebGPU, a DOM page, or both |
| Embedded Linux | OpenGL ES 3 or CPU raster over DRM/KMS |
| Headless | CPU raster, for tests |

See [platform support](https://viso.im/reference/platform-support) for what is
verified on each.

## What is in the box

- **UI**: a retained tree with flex, grid, stack and absolute layout, virtual
  lists, an official widget kit, themes, animation, gestures, accessibility on
  every platform, and IME-aware text editing.
- **Text**: shaping, BiDi, line breaking, font fallback and color emoji.
- **Rendering**: 2D vector paint, SVG, images, custom `.vs` shaders, and a 3D
  scene renderer.
- **Tooling**: `viso` creates, runs, checks, formats, tests, profiles, inspects,
  packages and exports apps; `viso-lsp` is the language server for editors.
- **Extras**: charts, a code editor, a vector map, LaTeX math, PDF, a terminal,
  a web view, OpenXR, and the game runtime (`viso-game`, `viso-game-view`).

Normal apps depend on the `viso` crate alone; the other `viso-*` crates are its
parts and extras.

## License

The rendering core is licensed under the [Mozilla Public License, Version
2.0](LICENSE-MPL): `viso-render`, `viso-gpu`, `viso-shader`, `viso-spirv`,
`viso-text` and `viso-glyph-a8`, each with the license text in its directory.
MPL-2.0 applies file by file: an app that links these crates may be under any
license, and only changes to their own files are shared when the app ships.

Every other crate is licensed under either of [Apache License, Version
2.0](LICENSE-APACHE) or [MIT license](LICENSE-MIT) at your option. Each
crate's `Cargo.toml` names its license. Vendored code keeps its own license:
`vendor/box3d` is MIT (Erin Catto's Box3D).

Unless you explicitly state otherwise, any contribution intentionally submitted
for inclusion in Viso by you shall be licensed under the license of the crate it
is submitted to, as above, without any additional terms or conditions.
