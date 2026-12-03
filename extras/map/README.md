# viso-map

A vector map view for Viso apps. `map_view` shows a pyramid of square tiles
from any `TileSource`, drawn by a typed style: background, fills, lines,
circles, labels, rasters and hillshading. It pans, zooms, turns and tilts
under the pointer, the wheel, two fingers and the keys. It is an optional
extra for [Viso](https://viso.im), used alongside the
[`viso`](https://crates.io/crates/viso) crate.

```rust
use viso_map::style::builtin;
use viso_map::{Camera, LngLat, MapHandle, MemorySource, Marker, map_view};

let map: MapHandle = cx.handle();
map_view(MemorySource::new()) // or any TileSource
    .camera(Camera::new(LngLat::new(6.13, 49.61), 14.0))
    .style(builtin::shortbread_light())
    .languages(&["en", "fr", "de"])
    .size(Sizing::fill())
    .label("Map")
    .on_long_press(move |ev, p| {
        // Pin the place under the finger.
        map.set_marker(ev, Marker::new(1, p.place, |cx| { /* the marker's content */ }));
    })
    .handle(map)
    .build(cx);
```

Each tile is decoded and tessellated once, off the UI thread, into a retained
drawing. Panning, zooming between whole levels and rotating only move the
transform root the tiles sit in. Tilted, tiles are raised into 3D: their
drawings on the ground or over its relief, their buildings as solids.

- Sources: a `TileSource` answers a `TileId` with a tile's bytes later: a
  Mapbox Vector Tile, a PNG, JPEG or WebP raster, or an elevation tile. Any
  closure from a `TileId` to a future of the bytes is a source, and
  `MemorySource` serves tiles held in memory. The crate itself does no
  networking.
- Styles: `style::builtin` has light and dark styles for the OpenMapTiles
  and Shortbread schemas. A `Style` is plain data, and handing the view a new
  one rebuilds its tiles without fetching them again.
- Camera: `MapHandle` jumps, eases and flies (`jump_to`, `ease_to`,
  `fly_to`, `fit_bounds`), pans, zooms, rotates and tilts, and projects
  between places and points.
- Overlays: markers are ordinary components (`Marker`), gathered by a
  `Cluster` when close. There are also shapes (`Circle`, `Polyline`,
  `Polygon`), a position `Puck`, and GeoJSON shown like tile data
  (`GeoJson::parse`, `data`).
- Labels are shaped by Viso's text runtime, in the first of the reader's
  languages a feature has a name in. `features_at` queries what lies under a
  point.
- More layers: raster sources and hillshading (`RasterSource`, `Dem`),
  building shadows under a `Sun`, and weather (a `Radar` loop and `Wind`
  particles).
- Readers: `mvt` decodes and encodes vector tiles, and `ingest` reads
  GeoTIFF and Cloud Optimized GeoTIFF, GeoPackage and WKB.

A `.vs` page shows a map through a Rust widget of the app's own
(`viso::native::RustWidget`) that builds a `map_view` and steers it through
its `MapHandle`.

## License

Licensed under either of [Apache License, Version 2.0](https://github.com/visoui/viso/blob/HEAD/LICENSE-APACHE) or [MIT license](https://github.com/visoui/viso/blob/HEAD/LICENSE-MIT) at your option.
