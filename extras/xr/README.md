# viso-xr

OpenXR headset support for Viso. `Xr` opens a session on the headset the
device's OpenXR runtime knows, on the GLES or the Vulkan backend, and each
frame hands back each eye's pose, frustum, camera and swapchain image for the
renderer to draw into. It is an optional extra for [Viso](https://viso.im),
used alongside the [`viso`](https://crates.io/crates/viso) crate. It works
below the UI, with Viso's GPU backends and renderer (`viso-gpu`,
`viso-render`, also re-exported as `viso::gpu` and `viso::render`).

```rust
use viso_gpu::Gles3Backend;
use viso_render::Renderer;
use viso_xr::{SessionState, Xr, XrOptions};

let mut gpu = Gles3Backend::new();
let mut xr = Xr::new(&mut gpu, &XrOptions::default())?;
let mut renderer = Renderer::new(&mut gpu, xr.format());
loop {
    let Some(mut frame) = xr.begin_frame(&mut gpu)? else {
        if xr.state() == SessionState::Exiting {
            break;
        }
        continue;
    };
    for eye in &mut frame.eyes {
        let [w, h] = eye.size;
        // Draw the scene through `eye.camera`, then:
        renderer.render_to_texture(&mut gpu, eye.target, [0.0, 0.0, 0.0, 1.0], [w as f32, h as f32]);
    }
    xr.end_frame(&mut gpu, frame)?;
}
xr.close(&mut gpu);
```

`Xr::new` binds the session to a GLES backend's EGL context. `Xr::new_vulkan`
opens one whose Vulkan instance and device the runtime makes
(`XR_KHR_vulkan_enable2`) and hands the backend back. Where the device draws
two views a pass, `XrFrame::views` holds both eyes as one array's layers for
a single stereo pass.

- Depth: where the runtime takes it (`XR_KHR_composition_layer_depth`), each
  eye has a depth image (`Eye::depth`) for the compositor to reproject by.
- Panels: a `Panel` is a flat rectangle in the world showing a view drawn
  into its own image (`Xr::add_panel`), composited as a quad of its own.
  Controllers' aim rays and hands' pointing and pinching touch it:
  `Xr::panel_events` are the pointer moves, presses and releases at its
  pixels, and `Xr::aim` is where each pointer meets it.
- Input: `Xr::input` holds the controllers of the common profiles (poses,
  trigger, grip, thumbstick, buttons) and, where the runtime tracks them, the
  hands' joints. `Xr::vibrate` pulses a controller.
- Passthrough: the runtime's camera layer (`XR_FB_passthrough`) or the
  display's own blending (`Xr::set_passthrough`).

The OpenXR loader is opened at run time, so nothing links against it. A build
runs where no runtime is, and `Xr::new` reports it with an `XrError`.
Sessions are available on Linux and Android. Elsewhere the crate holds only
the pose and panel math (`Pose`, `Fov`, `eye_camera`, `Panel`, `ray_along`).

## License

Licensed under either of [Apache License, Version 2.0](https://github.com/visoui/viso/blob/HEAD/LICENSE-APACHE) or [MIT license](https://github.com/visoui/viso/blob/HEAD/LICENSE-MIT) at your option.
