# viso-dev-protocol

The messages the `viso` CLI and a running Viso app exchange during
development. `viso run` (the host) and the app's dev runtime speak framed
`viso-ende` binary messages over the dev channel (`wire`): the runtime
introduces itself with a `RuntimeHello`, and the host sends patches for the
`.vs` files and assets it reloads.

This crate is a part of [Viso](https://viso.im). Apps depend on the
[`viso`](https://crates.io/crates/viso) crate, which brings in what they
need; depend on this one directly only to write a tool that talks to a
running Viso app.

It provides:

- `wire`: the frame format and the message families of each direction.
- `patch`: the typed UI patch the runtime commits for a reloaded `.vs` file,
  with no compiler present.
- `resource`: the asset patch, its bytes sent ahead as `BlobChunk`s and
  assembled by `Blobs`.
- `query`: questions about a running session and their answers.
- `inspect`: the `Census` of each window's nodes and their details, for a
  tool to inspect and select nodes.
- `profile`: what a profiled frame cost, on the UI thread and the GPU.
- `headless`: how a tool launches a headless build and what it reports.
- `tape`: the UI input a window took, frame by frame, to record and replay.

The runtime fills these in and the CLI reads them; the CLI links no runtime
to do so.

## License

Licensed under either of [Apache License, Version 2.0](https://github.com/visoui/viso/blob/HEAD/LICENSE-APACHE) or [MIT license](https://github.com/visoui/viso/blob/HEAD/LICENSE-MIT) at your option.
