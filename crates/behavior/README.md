# viso-behavior

The bytecode Viso runs a view's behavior in, and its interpreter. The `.vs`
compiler lowers every `fn` and `action` body, computed value, state
initializer, input default and constant to a `Chunk` of `Op`s; a `Module`
holds the chunks and each component's layout, and is verified once when it is
built, so the interpreter never meets an out-of-range register, jump or
operand.

This crate is a part of [Viso](https://viso.im). Apps depend on the
[`viso`](https://crates.io/crates/viso) crate, which brings in what they
need; depend on this one directly only to run a compiled module in a host of
your own.

- A `Vm` runs chunks against an `Instance`, one component's state and
  inputs, under a `Budget`. Each outermost call is a transaction: its state
  writes and events commit together when it returns, and a `Fault` discards
  them.
- A module travels as bytes (`Module::encode`). `Module::decode_static`
  reads a `'static` blob, such as an embedded module, in place.
- A module that a build compiles to Rust (`aot::lower_module`) runs without
  bytecode; the `interpreter` feature, on by default, adds the interpreter.
- Values have one representation per source type (`Value`).
- The native bridge (`native`) to Rust functions and handle types, persisted
  state (`persist`), translated messages (`i18n`), typed input (`input`),
  navigation (`nav`) and the default theme (`theme`).

The crate is `no_std` + `alloc`. The `std` feature, on by default, adds
what needs an operating system: a timer thread and a monotonic clock, the
directory persistence backend `persist::DirStore`, and turning a native's
panic into a fault.

## License

Licensed under either of [Apache License, Version 2.0](https://github.com/visoui/viso/blob/HEAD/LICENSE-APACHE) or [MIT license](https://github.com/visoui/viso/blob/HEAD/LICENSE-MIT) at your option.
