# viso-shader

The Viso shader compiler. It writes Viso's built-in primitive shaders and the
shaders apps declare in `.vs` files into the language each GPU backend reads:
MSL for Metal, SPIR-V for Vulkan, HLSL for Direct3D 12, WGSL for WebGPU and
GLSL ES for OpenGL ES. Each build makes only its own backend's language.

This crate is a part of [Viso](https://viso.im). Apps depend on the
[`viso`](https://crates.io/crates/viso) crate, which brings in what they need;
depend on this one directly only to compile or inspect Viso shaders in your
own tool.

It provides:

- `ir`: a typed shader IR that describes each built-in primitive's GPU
  interface once. The emitted code and the validated `InstanceSchema` both
  come from it.
- `program`: a user shader as typed data (`Program`), its interface, vertex
  and fragment entries and functions. The `.vs` front end lowers a checked
  `shader` declaration into one, and `Program::validate` rechecks it before any
  backend sees it. `program::interp` runs a program on the CPU for the
  software raster.
- `shader_code`: a built-in program in the `ShaderLang` the backend consumes.
- `manifest`: the fixed set of standard pipelines (`standard_manifest`), so
  they are built when the device opens rather than on a first draw.
- `kernel`: the renderer's compute kernels.
- `reload`: `ShaderPipeline` holds the last shader that compiled and
  validated, and `ShaderPipeline::reload` replaces it only on success, so a
  hot reload with an error keeps the last good one.

Errors in source text are reported as `viso-diag` diagnostics, the same shape
the `.vs` front end uses.

## License

Licensed under the [Mozilla Public License, Version 2.0](https://github.com/visoui/viso/blob/HEAD/LICENSE-MPL). MPL-2.0 applies file by file: an app that links this crate may be under any license, and only changes to this crate's own files are shared when the app ships.
