# Viso Vector Map — OpenStreetMap vector tiles

A map of the world drawn by Viso itself from OpenStreetMap's
[vector tiles](https://vector.openstreetmap.org/), in the app's own style.

The `osm-map` example shows the standard raster layer: pictures of the map
someone else drew. This one fetches the map's *data*, the
[Shortbread](https://shortbread-tiles.org/) tiles, and decides how it looks
in Rust (`src/style.rs`). extras/map's view tessellates and draws it, so
it stays crisp at every zoom and turn, its labels upright and in the
reader's language, and its buildings stand when the map leans.

## What it shows

- **Three themes**, switched live: *Streets*, a full-color map; *Light*, a
  quiet grey one to lay data over; *Dark*, for night.
- **Roads** in a hierarchy: amber motorways and trunk roads, white streets
  with a thin warm casing, every width growing with the zoom. Tunnels lie
  faint under the ground and bridges are cased over what they cross. Main
  roads carry their numbers on shields.
- **Labels** haloed in the land's color. Countries and cities are ranked by
  size, with capitals a size up. Neighbourhoods are in spaced capitals.
  Street names bend along their streets. Water names are in blue.
- **Places of interest** under round badges colored by kind (food, shops,
  culture, lodging, parks, health, transport, education, money,
  services). Landmarks appear from zoom 15 and everyday places from 16.5.
  Railway and metro stations come first.
- **Local names / English**: labels in each place's own language, or in
  English where OpenStreetMap has it.
- **Lean the map** (the cube button) to see the buildings standing. *Face
  north* lays it flat again. The map pans, zooms, turns and tilts under the
  pointer, the wheel, two fingers and the keys.
- Tiles are kept in a disk cache (512 MB, off the web) for at least a week,
  as the tile service asks.
- **Each platform's window.** On a Mac the map reaches the window's top
  with the traffic lights over it. Moving the pointer up to them brings in a
  frosted title bar that drags the window, as Apple's Maps does. Full
  screen, the system shows its own bar. Windows and Linux keep the
  framework's caption and its buttons. On a phone the map fills the screen,
  under the status bar, and the cards and credit keep clear of the notch and
  the home indicator.

## Running it

The example is a Cargo workspace of its own. It uses `viso-tiles` and
`viso-net` from the sibling [`viso-ext`](../../../viso-ext) repository, so
check that out next to `viso`. From this directory:

```bash
viso run                                    # hot reload: edit app.vs while it runs
viso run -- 35.6595,139.7005,16             # Shibuya
viso run --env MAP_CENTER=48.8584,2.2945,16 # the Eiffel Tower
cargo run --release -- 40.7580,-73.9855,15  # without the CLI
```

The map opens over London. Pass `lat,lon[,zoom]` to open somewhere else, as
an argument or as the `MAP_CENTER` launch variable. `MAP_TILES` names
another server of Shortbread tiles (a `{z}/{x}/{y}` template), e.g. one you
host yourself.

## Changing the look

`src/style.rs` is the whole style. Each theme is a `Palette` of colors over
one set of layers: land cover, water, buildings, three passes of streets
(tunnels, ground, bridges), boundaries and labels. Road widths are per
class at zooms 5, 10, 14 and 18. To adjust a color, edit the palette. To
add a layer, push a `Layer` that reads one of the Shortbread layers.
`src/icons.rs` maps OpenStreetMap tags to badges.

## The tile service

vector.openstreetmap.org is run by the OpenStreetMap Foundation under its
[tile usage policy](https://operations.osmfoundation.org/policies/vector/).
The app sends a `User-Agent` naming itself, caches tiles, shows the
attribution, and links to *Improve this map*. Don't use it for bulk
downloads. A busy app should host its own tiles (for example with
[Tilemaker](https://tilemaker.org/) and the Shortbread config) and point
`MAP_TILES` at them.

Map data © OpenStreetMap contributors, available under the
[Open Database Licence](https://www.openstreetmap.org/copyright). Icons in
`assets/maki` are from Mapbox's [Maki](https://github.com/mapbox/maki)
set, released under CC0.
