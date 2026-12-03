# viso-gpu

A small GPU abstraction for Viso: devices, buffers, textures, samplers,
pipelines, bind groups, surfaces and frames, over one backend per target
chosen at compile time. The renderer holds the concrete `Backend` type, so a
frame makes no dynamic dispatch per draw. Resource handles carry a
generation, so a stale handle never resolves to a different live resource.

This crate is a part of [Viso](https://viso.im). Apps depend on the
[`viso`](https://crates.io/crates/viso) crate, which brings in what they need;
depend on this one directly only to drive Viso's GPU backends from your own
renderer or tool.

The backends in this crate, and where each is the one a build uses:

- `MetalBackend`: macOS and iOS.
- `D3D12Backend`: Windows.
- `VulkanBackend`: Linux (feature `native-vulkan`, on by default). The
  `vulkan` feature builds it on other targets as well, such as macOS through
  MoltenVK.
- `Gles3Backend`: OpenGL ES 3 over EGL, on Linux and Android with the `gles`
  feature, for GPUs whose drivers are GL only.
- `AndroidBackend`: Vulkan where the device opens it, else OpenGL ES 3. The
  `VISO_GPU` launch variable (`vulkan` or `gles`) chooses instead.
- `WebBackend`: WebGPU where the browser opens a device, else the CPU raster
  shown through the canvas's 2D context.
- `CpuRaster`: the software raster. With the `headless` feature it draws to
  memory with no device and no window; with the `cpu` feature it draws to the
  windows the platform gives it, such as a KMS scanout. It is also the backend
  of targets with no other.

`create_device` opens this build's `Backend`, and `try_create_device` returns
`None` when there is no device to open yet, such as after a lost device. Every
backend implements the `GpuBackend` trait. The formats and descriptors it
takes come from [`viso-gpu-abi`](https://crates.io/crates/viso-gpu-abi) and
are re-exported here.

## License

Licensed under the [Mozilla Public License, Version 2.0](https://github.com/visoui/viso/blob/HEAD/LICENSE-MPL). MPL-2.0 applies file by file: an app that links this crate may be under any license, and only changes to this crate's own files are shared when the app ships.
