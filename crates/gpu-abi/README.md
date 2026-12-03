# viso-gpu-abi

The formats and ABI types a Viso GPU backend reads, described without linking
a backend: what the shader compiler and the backends must agree on.

This crate is a part of [Viso](https://viso.im). Apps depend on the
[`viso`](https://crates.io/crates/viso) crate, which brings in what they need;
depend on this one directly only to describe or check GPU resources and
instance layouts in a tool that links no backend. `viso-gpu` re-exports all of
it next to its backends.

It provides:

- `instance`: an instance struct's layout (`InstanceLayout`) and the layout a
  shader declares (`InstanceSchema`), checked against each other.
- `program`: a user program's code (`ProgramCode`), its ABI (`ProgramAbi`) and
  the CPU program the software raster runs (`CpuProgram`).
- `resource`: the descriptors and formats of buffers, textures, samplers and
  pipelines (`BufferDesc`, `TextureDesc`, `TextureFormat`, `SamplerDesc`,
  `PipelineDesc`, `ShaderLang`, `Caps` and others).
- `scene`: the vertex, instance and uniform layouts of the 3D scene
  (`SceneVertex`, `SceneInstance`, `FrameUniforms`, `MaterialUniforms` and
  others).
- `glyph_curves`: glyph outlines stored as quadratic curves in texels, read
  per pixel to their exact coverage at any size.
- `srgb`: sRGB transfer helpers.
- The typed handles a backend returns: `BufferId`, `TextureId`, `SamplerId`,
  `PipelineId`, `BindGroupId`, `SurfaceId`.

## License

Licensed under either of [Apache License, Version 2.0](https://github.com/visoui/viso/blob/HEAD/LICENSE-APACHE) or [MIT license](https://github.com/visoui/viso/blob/HEAD/LICENSE-MIT) at your option.
