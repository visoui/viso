# viso-glyph-a8

The exact A8 coverage of a glyph: one byte of ink per device pixel, either
rasterized from the font's outline or read from pages baked ahead of time.
Both paths give the same pixels, so a baked glyph and a rasterized one look
identical.

This crate is a part of [Viso](https://viso.im). Apps depend on the
[`viso`](https://crates.io/crates/viso) crate, which brings in what they need
(its `packaged_fonts!` macro bakes with this crate and the text runtime reads
the result); depend on this one directly only to rasterize or bake glyph
coverage in your own tool.

```rust
let font = std::fs::read("Inter.ttf")?;

// Glyph 36 of face 0 at 32 device pixels per em.
let glyph = viso_glyph_a8::rasterize_coverage(&font, 0, 36, 32.0).expect("a usable face");
// glyph.coverage holds glyph.width * glyph.height bytes, top row first,
// placed at (glyph.left, glyph.top) from the pen.

// Bake glyphs 36 and 37 at 13 and 16 pixels per em, then read one back.
let blob = viso_glyph_a8::bake_face(&font, 0, &[36, 37], &[13, 16]).expect("bakeable");
let face = viso_glyph_a8::BakedFace::parse(&blob).expect("a valid blob");
let baked = face.coverage(36, 16);
```

- `rasterize_coverage`, `rasterize_coverage_at` and `rasterize_coverage_phased`
  read the outline with `ttf-parser` and accumulate it with
  `ab_glyph_rasterizer` (feature `raster`, on by default).
- `rasterize_coverage_smoothed` grows the outline the way macOS font
  smoothing does.
- `HintedFace` fits outlines to the pixel grid vertically, as FreeType's light
  hinting does (feature `hint`).
- `BakedFace` reads baked pages in place, from the binary's read-only data,
  and decodes them with integer arithmetic. Without `raster` the crate is
  `no_std` with `alloc` and holds this reader alone.

## License

Licensed under the [Mozilla Public License, Version 2.0](https://github.com/visoui/viso/blob/HEAD/LICENSE-MPL). MPL-2.0 applies file by file: an app that links this crate may be under any license, and only changes to this crate's own files are shared when the app ships.
