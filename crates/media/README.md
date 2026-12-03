# viso-media

Audio and video playback through the operating system's own player, for Viso.
A `VideoPlayer` plays a file, a URL or bytes through AVFoundation on macOS and
iOS, Media Foundation on Windows, GStreamer on Linux and the BSDs (loaded at
run time, so a system without it only fails to open videos), `MediaPlayer` on
Android, and a hidden `<video>` element on the web. The platform decodes in
hardware, keeps sound and picture in step and drives the audio device. A
target with no player opens nothing and returns `VideoError::Unsupported`.

This crate is a part of [Viso](https://viso.im). Apps depend on the
[`viso`](https://crates.io/crates/viso) crate, which plays its `video` view
(`viso::widgets::video`) through this crate; depend on this one directly only to
drive a player yourself, or to provide cameras or other live pictures.

```rust
use viso_media::{VideoEvent, VideoPlayer, VideoSource};

let mut player = VideoPlayer::open(&VideoSource::Url("https://example.com/clip.mp4".into()))?;

// Each frame, on the thread that runs the loop:
while let Some(event) = player.poll() {
    if let VideoEvent::Ready(_) = event {
        player.play();
    }
}
if let Some(frame) = player.frame() {
    // Show it: frame.native() for the GPU, or copy it out with copy_rgba.
}
```

The player is steered with `play`, `pause`, `seek`, `set_rate`, `set_volume`,
`set_muted` and `set_looping`, and polled from the loop's thread for what
changed (`VideoEvent`) and the picture to show now (`Frame`).

A `VideoSource::Camera` plays a camera live through the provider installed
with `provide_cameras`, and `cameras` lists the cameras it offers. A
`LiveSource` plays any other live pictures, such as a screen or a call,
through `VideoPlayer::live`. On Android the activity is handed over first
with `attach_android`.

## License

Licensed under either of [Apache License, Version 2.0](https://github.com/visoui/viso/blob/HEAD/LICENSE-APACHE) or [MIT license](https://github.com/visoui/viso/blob/HEAD/LICENSE-MIT) at your option.
