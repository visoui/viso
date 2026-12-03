# viso-runtime

The frame loop of Viso. Its `Scheduler` is the platform's event handler: it
turns raw platform events into input samples, collects the reasons a window
needs a frame (input, a state change, an animation, a finished task, a
resize) and runs a frame only when there is one, idling otherwise. A frame
calls the `FrameDriver` once for each phase in `FramePhase::ORDER`, from
`CollectInput` through `Layout`, `Submit` and `UpdateSemantics` to
`PostFrameCleanup`. The crate knows nothing about UI or drawing; the driver
fills the phases in.

This crate is a part of [Viso](https://viso.im). Apps depend on the
[`viso`](https://crates.io/crates/viso) crate, which re-exports it as
`viso::runtime` (and `Lifecycle` at its root) and drives it with its own
driver; depend on this one directly only to run a frame loop of your own on
`viso-platform`.

```rust
use viso_platform::{WindowConfig, WindowId};
use viso_runtime::{FrameDriver, FramePhase, InputSample, Instant, RuntimeCx, Scheduler};

struct Blank;

impl FrameDriver for Blank {
    fn on_launch(&mut self, cx: &mut RuntimeCx<'_>) {
        cx.create_window(WindowConfig::default()).expect("a window");
    }
    fn on_geometry(&mut self, _window: WindowId, _scale: f64, _width: u32, _height: u32) {}
    fn on_input(&mut self, _sample: InputSample, _at: Instant) {}
    fn run_phase(&mut self, _phase: FramePhase, _cx: &mut RuntimeCx<'_>) {}
}

fn main() {
    let app = viso_platform::create_app()
        .unwrap_or_else(|_| viso_platform::create_headless_app());
    Scheduler::new(app, Blank).run();
}
```

The other `FrameDriver` hooks have defaults: window focus, menus, the tray,
the app's `Lifecycle`, gamepads, `wants_animation` and
`next_timer_deadline`. `TaskSet` runs futures on the loop thread, woken from
any thread. Frame time comes from a `FrameClock`: `WallClock` in an app,
`ManualClock` or `FixedStepClock` in a headless test through
`Scheduler::with_clock`.

## License

Licensed under either of [Apache License, Version 2.0](https://github.com/visoui/viso/blob/HEAD/LICENSE-APACHE) or [MIT license](https://github.com/visoui/viso/blob/HEAD/LICENSE-MIT) at your option.
