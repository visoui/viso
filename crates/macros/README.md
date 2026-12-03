# viso-macros

Derives and compile-time code generation for Viso.

This crate is a part of [Viso](https://viso.im). Apps depend on the
[`viso`](https://crates.io/crates/viso) crate, which re-exports what they
use from here; depend on this one directly only for the `Encode` / `Decode`
derives of [`viso-ende`](https://crates.io/crates/viso-ende).

- `#[derive(NativeData)]`, re-exported as `viso::native::NativeData`: a Rust
  struct whose fields `.vs` reads, or a Rust enum `.vs` builds and matches,
  with its schema.
- `packaged_fonts!`, re-exported as `viso::packaged_fonts`: embeds the faces
  under the crate's `assets/fonts/` with their metadata, validated at build
  time. Build variables subset them to the characters the build uses and
  bake their glyphs at given sizes.
- `#[derive(GpuPod)]`, re-exported by `viso-gpu`: an explicit, validated GPU
  instance layout for a `#[repr(C)]` struct, with named per-field offsets.
- `#[derive(Encode, Decode)]`: a plain message's `viso-ende` codec, its
  fields in declaration order. `#[ende(...)]` attributes write integers as
  varints, cap a list's length when it is read, fix an enum variant's tag, or
  route a field through custom functions.

```rust
use viso::native::NativeData;

#[derive(NativeData)]
#[native(path = "api::Profile")]
pub struct Profile {
    pub name: String,
    pub followers: i64,
}
```

## License

Licensed under either of [Apache License, Version 2.0](https://github.com/visoui/viso/blob/HEAD/LICENSE-APACHE) or [MIT license](https://github.com/visoui/viso/blob/HEAD/LICENSE-MIT) at your option.
