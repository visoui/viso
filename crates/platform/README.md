# viso-platform

The OS layer of Viso: windows and their drawable surfaces, the OS event pump,
raw pointer, keyboard, IME, scroll and gesture events, the clipboard, drag
and drop, cursors, the system appearance, the app's lifecycle, menus, the
tray and dock badge, gamepads, audio output and the accessibility bridge.
At most one native backend is compiled per target (macOS, iOS, Android, Windows,
Wayland and X11 on Linux and the BSDs, DRM/KMS on embedded Linux, the web),
beside a deterministic headless backend that is always there. It does not
know about UI: the code above it receives every event through the
`AppHandler` trait it implements.

This crate is a part of [Viso](https://viso.im). Apps depend on the
[`viso`](https://crates.io/crates/viso) crate, which re-exports it as
`viso::platform` (and `Menu`, `Accel`, `MenuCommandId` and `SystemAction` in
its prelude); depend on this one directly only to drive windows and events
without Viso's UI and frame loop.

```rust
use viso_platform::{AppHandler, ControlFlow, PlatformApp, RawEvent, WindowConfig};

struct Hello;

impl AppHandler for Hello {
    fn handle(&mut self, app: &mut dyn PlatformApp, event: RawEvent) -> ControlFlow {
        match event {
            RawEvent::AppLaunched => {
                let config = WindowConfig { title: "Hello".into(), ..WindowConfig::default() };
                app.create_window(config).expect("a window");
                ControlFlow::Wait
            }
            RawEvent::WindowClosed { .. } => ControlFlow::Exit,
            _ => ControlFlow::Wait,
        }
    }
}

fn main() {
    let mut app = viso_platform::create_app()
        .unwrap_or_else(|_| viso_platform::create_headless_app());
    app.run(&mut Hello);
}
```

`create_app` answers `PlatformError::NoBackend` on a target without a native
backend. A `Window` gives its scale factor, its size in physical pixels and
the `RawWindowHandle` a GPU backend creates its surface from.

The Linux features `x11` and `wayland` (both on by default) pick the desktop
backends; `kms` adds the embedded backend, used when no Wayland or X11
session is running.

## License

Licensed under either of [Apache License, Version 2.0](https://github.com/visoui/viso/blob/HEAD/LICENSE-APACHE) or [MIT license](https://github.com/visoui/viso/blob/HEAD/LICENSE-MIT) at your option.
