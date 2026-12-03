# viso-image

Raster images on the CPU for Viso. It decodes PNG, JPEG, GIF, WebP, AVIF, BMP,
ICO, QOI, OpenEXR and Radiance HDR files into premultiplied texels ready for a
GPU texture, reads KTX2 textures in a format the device samples, and holds
the conversion a build runs on image assets.

This crate is a part of [Viso](https://viso.im). Apps depend on the
[`viso`](https://crates.io/crates/viso) crate, which brings in what they need;
depend on this one directly only to decode, convert or compare images in your
own code or tools. The renderer decodes assets with it, and the Viso CLI
converts and checks assets, writes icons and compares snapshots with it
without linking a renderer.

```rust
let image = viso_image::decode_raster(&std::fs::read("photo.jpg")?)?;
println!("{} x {}, {} bytes", image.width, image.height, image.texels.len());
```

- `decode_raster` decodes or reads an image and checks its size against
  `MAX_DIMENSION` and `MAX_PIXELS` from the header, before any pixel is
  allocated. `decode_raster_for` keeps a KTX2 texture's format where the
  device samples it.
- `animation`: the frames of an animated image, decoded as it plays
  (`Animation`, `is_animated`).
- `hdr`: OpenEXR and Radiance images decoded to linear float texels for HDR
  textures and environment maps (`decode_hdr`).
- `codec`, `resample`, `convert`, `vector`: the build-time conversion, with
  texel codecs including BC, ETC2, ASTC and UASTC, scaling to the display,
  the choice of format per target, and SVG rasterized into an image.
- `snapshot`: the image a headless snapshot captures, its PNG file and its
  comparison with a golden image (`compare`, `diff`).
- `encode_jpeg` writes a finished image as a JPEG file.

AVIF decoding is behind the `avif` feature. Without it, an AVIF file is a
format the build does not read.

## License

Licensed under either of [Apache License, Version 2.0](https://github.com/visoui/viso/blob/HEAD/LICENSE-APACHE) or [MIT license](https://github.com/visoui/viso/blob/HEAD/LICENSE-MIT) at your option.
