# viso-handle

The native handle types Viso's platform layer and GPU backends share.
`viso-platform` gives each window a `RawWindowHandle` and a GPU backend
creates its surface from it; a video source describes a frame it decoded as
an `ExternalImage`, which a backend samples in place as a texture. The types
live in a small leaf crate with no dependencies, so the crates that produce
them and the crates that consume them can name them without depending on
each other.

This crate is a part of [Viso](https://viso.im). Apps depend on the
[`viso`](https://crates.io/crates/viso) crate, which re-exports these types
as `viso::platform::RawWindowHandle` and under `viso::gpu`; depend on this one
directly only to write a GPU backend or a video source that hands its frames
to one.

It provides:

- `RawWindowHandle`: what a backend attaches a drawable to, one variant a
  platform (`AppKit`, `UiKit`, `Win32`, `Xcb`, `Wayland`, `AndroidNdk`,
  `WebCanvas`), plus `Scanout` for a display with no compositor and
  `Headless`.
- `ExternalImage`: a picture in memory another framework wrote
  (`IoSurface`, `DxgiShared`, `AndroidHardwareBuffer`, `DmaBuf`,
  `WebVideo`), with `ExternalHolds` and `ExternalHold` keeping its producer
  from writing into it while a frame in flight reads it.
- `Nv12` and `YuvMatrix`: a YUV picture in planes, and the matrix that
  converts it to RGB.
- The `Scanout` trait, with `ScanoutFormat`, `GbmTarget`, `PlaneImage` and
  `PlanePicture`: how a backend hands frames, and video pictures on planes of
  their own, to a KMS display.
- `PresentFeedback`: when a window's next frame is expected on screen, as
  the backend measured it.
- `hdr`: PQ and HLG to linear light, BT.2020 to BT.709, and tone mapping
  (`Transfer`, `decode`, `tone_map`).

## License

Licensed under either of [Apache License, Version 2.0](https://github.com/visoui/viso/blob/HEAD/LICENSE-APACHE) or [MIT license](https://github.com/visoui/viso/blob/HEAD/LICENSE-MIT) at your option.
