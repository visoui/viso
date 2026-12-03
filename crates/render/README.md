# viso-render

The renderer of Viso. The UI hands it each frame's paint primitives as plain
data, and the renderer decides the rest: batching, atlases, clips and layers,
GPU uploads and the order of passes. No caller places a batch boundary by
hand.

This crate is a part of [Viso](https://viso.im). Apps depend on the
[`viso`](https://crates.io/crates/viso) crate, which brings in what they need;
depend on this one directly only to draw Viso primitives from your own host,
outside the `viso` app loop.

`Renderer` is generic over the [`viso-gpu`](https://crates.io/crates/viso-gpu)
backend. `Renderer::new` sets it up for a surface format, `upload` takes a
frame's `&[Primitive]` and `submit` draws it. It provides:

- Primitives (`Primitive`): quads, rounded rectangles, ellipses, capsules,
  lines, shadows, gradients and mesh gradients, borders, images, glyph runs,
  vector paths, meshes, frosted materials, user shader brushes, layers, color
  effects and 3D scenes.
- Batching that merges adjacent primitives into the fewest draws that still
  replay them in paint order (`batch`).
- A render graph that orders the frame's offscreen layers, blur passes and the
  surface pass from what each reads and writes (`graph`).
- Atlases for glyph coverage, color glyphs, distance fields, glyph curves,
  gradient lookup tables and masks.
- A retained scene that keeps the primitive stream between frames, and the
  damage each frame makes to the surface (`scene`, `damage`).
- The 3D scene lane: lit, depth-tested meshes drawn into their own target and
  composited like an image (`scene3d`, `Renderer::swap_scene`).
- SVG documents from [`viso-svg`](https://crates.io/crates/viso-svg) lowered to
  the same primitives (`svg`).

## License

Licensed under the [Mozilla Public License, Version 2.0](https://github.com/visoui/viso/blob/HEAD/LICENSE-MPL). MPL-2.0 applies file by file: an app that links this crate may be under any license, and only changes to this crate's own files are shared when the app ships.
