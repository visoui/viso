# viso-text

The text and font runtime of Viso: font resolution and fallback, shaping,
Unicode BiDi, line breaking and segmentation, paragraph layout, carets, hit
testing, selection and IME composition, and the glyph representations text
draws with.

This crate is a part of [Viso](https://viso.im). Apps depend on the
[`viso`](https://crates.io/crates/viso) crate, which brings in what they need;
depend on this one directly only to shape and lay out text with Viso's
runtime outside the Viso UI.

It is a pure algorithm layer and links no platform font API. What needs the
platform, resolving and rasterizing system faces and rasterizing color
glyphs, is a set of traits (`SystemFontProvider`, `ColorGlyphRasterizer`)
that the `viso` crate implements per platform. GPU textures and uploads live
in [`viso-render`](https://crates.io/crates/viso-render); this crate keeps
only the identity and residency of glyphs.

- Fonts: `FontRequest`, `FontResolver`, `FontCache`, app and packaged fonts
  (`PackagedFonts`), the system font catalog (`SystemFontCatalog`), fallback
  and variable font axes (`Variations`). `FontProvider` decides whether an app
  font, a system face or an external byte source answers a request.
- Shaping with `rustybuzz` (`Shaper`, `ShapedRun`), BiDi (`BidiInfo`), line
  breaking (`LineBreaker`) and segmentation (`Segmenter`) with ICU4X.
- Paragraphs laid out into lines (`paragraph`), with positions as typed
  offsets (`TextOffset`, `TextPosition`) and a bridge to UTF-16
  (`Utf16Bridge`) for platform input methods.
- Glyphs as one of five representations (`GlyphImageKind`): exact A8
  coverage by default, a multi-channel distance field under sustained
  transform, a retained outline at extreme scale, and RGBA or vector color
  glyphs for color faces.

The `complex-line-break` feature, on by default, adds ICU4X's models for
breaking Thai, Lao, Khmer and Myanmar text, which has no spaces between
words. Without it, those runs break only at spaces and punctuation, or between
graphemes when a run is wider than the line.

## License

Licensed under the [Mozilla Public License, Version 2.0](https://github.com/visoui/viso/blob/HEAD/LICENSE-MPL). MPL-2.0 applies file by file: an app that links this crate may be under any license, and only changes to this crate's own files are shared when the app ships.
