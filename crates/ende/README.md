# viso-ende

The binary encode/decode layer Viso's compiled modules, packages and dev
messages are written in. It has a compact wire format with a bounded
decoder: every read checks the bytes left, so decoding untrusted input
never panics and never reads past the slice, and a list's count is checked
against its cap and the remaining bytes before any item is read.

This crate is a part of [Viso](https://viso.im). Apps depend on the
[`viso`](https://crates.io/crates/viso) crate, which brings in what they
need; depend on this one directly only to read or write Viso's binary
formats, or to use the codec on its own. It depends on no other crate.

```rust
use viso_ende::{Decoder, Encoder};

let mut enc = Encoder::new();
enc.write_str("frame");
enc.write_varint(42);
let bytes = enc.into_bytes();

let mut dec = Decoder::new(&bytes);
let name = dec.read_str()?;
let count = dec.read_varint()?;
dec.finish()?;
```

- `Encode` and `Decode` for strings, lists, options, tuples and arrays, and
  `EncodeVarint` / `DecodeVarint` for the same shapes with varint
  integers. `#[derive(Encode, Decode)]` from
  [`viso-macros`](https://crates.io/crates/viso-macros) writes a message's
  codec.
- Execute-in-place support: `Encoder::align` / `Decoder::align`, a section
  table (`SectionWriter` / `Sections`) that splits a blob into aligned
  sections a reader finds directly, and `Aligned` for a `static` blob. The
  decoder borrows strings and byte strings from its input, so a blob in
  mapped memory is read where it lies.
- A small JSON writer (`JsonWriter`) and a bounded reader (`JsonValue`),
  `base64`, the `ProtocolTag` payloads start with, and `content_hash`.

The crate is `no_std` + `alloc`; the `std` feature, on by default, turns a
`DecodeError` into a `std::io::Error`.

## License

Licensed under either of [Apache License, Version 2.0](https://github.com/visoui/viso/blob/HEAD/LICENSE-APACHE) or [MIT license](https://github.com/visoui/viso/blob/HEAD/LICENSE-MIT) at your option.
