# Viso

**A Rust-native, GPU-first framework for building apps that run on the
desktop, on phones, in the browser and on embedded boards from one codebase.**

You describe the UI in the Viso language, in `.vs` files or small `ui!` /
`component!` blocks inside Rust, and write the rest of the app in ordinary Rust.
While you work, every edit reloads into the running app with its state kept. A
release build compiles the same sources ahead of time: no interpreter and no
source parsing at startup.

Documentation: [viso.im](https://viso.im)

## Why Viso

- **Instant iteration.** `viso run` applies each saved `.vs` edit to the
  running app in milliseconds, with its state, focus and scroll positions
  kept. A Rust edit rebuilds in the background and restarts the app with its
  state carried over.
- **Native speed in release.** Views compile to Rust ahead of time. A retained
  UI tree and precise invalidation mean a state change re-measures and repaints
  only the nodes bound to it: there is no `redraw()` to call and no virtual DOM
  to diff.
- **One renderer of its own.** A batching GPU renderer on Metal, Direct3D 12,
  Vulkan, OpenGL ES and WebGPU draws vector paint, text, images, SVG, custom
  shaders, wide-gamut and HDR color, and 3D scenes the same way on every
  platform.
- **Typed from end to end.** States, inputs, events and native calls are
  checked by the compiler, with diagnostics that carry a code, a source span
  and, where it is safe, a fix. Rust types and functions are imported into `.vs` without hand-written
  bindings.
- **Accessible by default.** Every official widget exposes semantics to the
  platform's screen reader, keyboard navigation and focus.
- **Tooling that machines can drive.** Every command can speak JSON. `viso
  inspect` reads the running app's nodes, layout, bindings and draw batches,
  and drives it with scripted input, for tests, for editors and for coding
  agents alike.

## Quick start

```bash
cargo install viso-cli      # the `viso` command
viso new my_app             # or --template game, web, library, workspace
cd my_app
viso run                    # build, launch, and hot reload on every save
```

`viso run ios` and `viso run android` run the same app on the iOS Simulator and
the Android Emulator; `viso serve` runs it in the browser. `viso doctor` checks
what your machine has for each target, and `viso android` / `viso ios` install
the SDKs and simulator profiles it needs.

## A first app

`src/app.vs`:

```vs
export component App {
    state clicks = 0

    view {
        Column {
            width: fill
            height: fill
            align: Align::center
            justify: Justify::center
            gap: 20dp
            Text("Clicked {clicks} times") { font_size: 28sp }
            Button("Click me") {
                on click { clicks += 1 }
            }
        }
    }
}
```

`src/main.rs`:

```rust
use viso::prelude::*;

struct App;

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

`state clicks = 0` is reactive: when the handler changes it, only the text
that reads it is shaped and painted again. A UI can also be written in plain
Rust through the same retained tree, with no `.vs` at all.

## The workflow

| Command | What it does |
|---|---|
| `viso run [ios\|android]` | Build and run, hot reloading `.vs` edits and warm restarting on Rust edits |
| `viso serve` | The same for the browser |
| `viso check`, `viso fmt` | Type-check and format the `.vs` sources without building |
| `viso test` | Run unit, UI scenario and game tests; `viso snapshot` holds scenarios to their image goldens |
| `viso inspect`, `viso profile` | Look into the running app, drive it, and sample its frames phase by phase |
| `viso package` | Build signed release artifacts: `.app`/`.dmg`, `.ipa`, APK and app bundle, MSIX, archives |
| `viso export` | Generate plain HTML and CSS, or a SolidJS component, from a view |
| `viso lsp` | The language server behind editor support for `.vs` |

## Platforms

| Platform | GPU backend |
|---|---|
| macOS | Metal |
| Windows | Direct3D 12 |
| Linux (X11, Wayland) | Vulkan |
| iOS | Metal |
| Android | Vulkan, or OpenGL ES 3 where Vulkan does not open |
| Web | WebGPU, a DOM page, or both |
| Embedded Linux | OpenGL ES 3, or CPU raster, over DRM/KMS |
| Headless | CPU raster, for tests |

See [platform support](https://viso.im/reference/platform-support) for what is
verified on each.

## What is in the box

- **UI**: flex, grid, flow, stack and absolute layout; virtual lists and grids;
  an official widget kit with menus, dialogs, tabs, docks, data grids, date and
  color pickers; navigation; themes and styles; transitions, animation and
  gestures; adaptive layouts for every window size.
- **Text**: shaping, BiDi, line breaking, font fallback, color emoji, rich text
  and IME-aware editing.
- **Rendering**: 2D vector paint, SVG, images and video, materials and
  backdrops, custom shaders written in `.vs`, wide-gamut and HDR color, and a
  3D scene renderer.
- **App services**: tasks and timers, resources, persistence, internationalization,
  deep links, clipboard and the platform's accessibility bridge.
- **Extras**, each its own crate: charts (`viso-charts`), a code editor
  (`viso-code-editor`), structured and rich text editors (`viso-editors`), a
  vector map (`viso-map`), LaTeX math (`viso-latex`), PDF output (`viso-pdf`),
  a terminal (`viso-terminal`), a web view (`viso-webview`) and OpenXR headsets
  (`viso-xr`).
- **Games**: the Game Profile runtime (`viso-game`, `viso-game-view`) with a
  fixed-step scheduler, a 3D world, audio and networked sessions, plus kits for
  rigid-body and multibody physics, vehicles, races, weather and character AI.

Normal apps depend on the `viso` crate alone; the other `viso-*` crates are its
parts and extras.

## Examples

The [`examples`](https://github.com/visoui/viso/tree/HEAD/examples) directory holds a numbered path through the basics
(`00-minimal` to `11-native-widget`), an example per feature, and full apps:

- **`gallery`**: every widget and framework feature, a page each.
- **`larder`**: a complete app of some three thousand lines of `.vs`.
- **`vcall`**: an adaptive messenger.
- **`spectra`**: the renderer: infinite vector zoom, shader art, glass, type.
- **`tabs`**: a browser-style tab strip in a self-drawn, see-through window.
- **`video-player`**, **`osm-map`**, **`code-editor`**: media, maps and editing.
- **`game2d`**, **`game3d`**, **`vale`**: games on the Game Profile.

Run any of them from its directory with `viso run`.

## Status

Viso is at 0.1.0, its first release. The architecture is settled; the public
API may still change before 1.0. It needs Rust 1.98 or newer. See the
[changelog](https://github.com/visoui/viso/blob/HEAD/CHANGELOG.md).

## License

The rendering core is licensed under the [Mozilla Public License, Version
2.0](https://github.com/visoui/viso/blob/HEAD/LICENSE-MPL): `viso-render`, `viso-gpu`, `viso-shader`, `viso-spirv`,
`viso-text` and `viso-glyph-a8`, each with the license text in its directory.
MPL-2.0 applies file by file: an app that links these crates may be under any
license, and only changes to their own files are shared when the app ships.

Every other crate is licensed under either of [Apache License, Version
2.0](https://github.com/visoui/viso/blob/HEAD/LICENSE-APACHE) or [MIT license](https://github.com/visoui/viso/blob/HEAD/LICENSE-MIT) at your option. Each
crate's `Cargo.toml` names its license. Vendored code keeps its own license:
`vendor/box3d` is MIT (Erin Catto's Box3D).

Unless you explicitly state otherwise, any contribution intentionally submitted
for inclusion in Viso by you shall be licensed under the license of the crate it
is submitted to, as above, without any additional terms or conditions.
