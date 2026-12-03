# viso-woff2

A small standalone WOFF2 decompressor. `decompress` turns a WOFF2 web font
into the equivalent sfnt bytes (a TrueType or OpenType font, or a TrueType
collection for a WOFF2 collection), which font parsers and shapers that only
read sfnt can then load. It is an optional extra for
[Viso](https://viso.im), used alongside the
[`viso`](https://crates.io/crates/viso) crate, but it depends on no Viso
crate and works on its own.

```rust
let woff2 = std::fs::read("font.woff2")?;
let Some(sfnt) = viso_woff2::decompress(&woff2) else {
    return Err("not a WOFF2 font this decoder reads".into());
};

// In a Viso app, from `Application::new`:
cx.load_font(sfnt);
```

Viso's font stack reads only sfnt (`.ttf`, `.otf`), so an app with WOFF2
fonts decompresses them here first and hands the result to
`AppCx::load_font`.

- WOFF2 stores a font's tables as one brotli stream. It is decoded by the
  pure-Rust `brotli-decompressor` crate, so this crate also builds for
  `wasm32-unknown-unknown`.
- Supported: the null transform, the `glyf`/`loca` transform version 0, the
  `hmtx` transform version 1, and collections (the `ttcf` flavor), rebuilt
  with their fonts sharing the tables they list.
- Every read is bounds-checked. A file that is not WOFF2, uses an unknown
  transform, or is malformed gives `None` rather than a panic.

## License

Licensed under either of [Apache License, Version 2.0](https://github.com/visoui/viso/blob/HEAD/LICENSE-APACHE) or [MIT license](https://github.com/visoui/viso/blob/HEAD/LICENSE-MIT) at your option.
