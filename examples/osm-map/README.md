# Viso Maps — OpenStreetMap

A map app built with Viso on OpenStreetMap's own public services:

| Service | Used for |
|---|---|
| [tile.openstreetmap.org](https://operations.osmfoundation.org/policies/tiles/) | The standard map layer (raster tiles) |
| [Nominatim](https://nominatim.org/release-docs/latest/api/Overview/) | Searching places and addresses; the address under a dropped pin |
| [Overpass API](https://wiki.openstreetmap.org/wiki/Overpass_API) | Cafes, restaurants, parks, museums… around the view |

It runs on desktop, the web, Android and iOS from the same code.

## What it shows

- **The map**: drag to pan; scroll, pinch or double-tap to zoom; two fingers
  or Alt-drag to turn and tilt. The arrow keys, `+` and `-` work once the map
  has the focus. Zoom, face-north and back-to-start buttons sit on the right.
- **Search**: type a place or an address and press Enter. Results near the
  view come first. They are listed with their distance from the view's
  center, marked on the map and framed.
- **Places nearby**: pick a category chip to find places of that kind around
  the view's center. After you move the map, *Search this area* looks again.
- **Dropped pin**: long-press anywhere to drop a pin. Its address is looked up.
- **Place card**: shows the name, kind, address, opening hours, phone, web
  site, coordinates and distance. It has *Copy coordinates* and *Open on
  OpenStreetMap*. On a phone the card sits at the bottom.
- **Escape** closes the card or clears the results.
- Tiles are kept in a disk cache (256 MB, off the web), so places you have
  seen draw at once, even offline.

## Running it

All commands run from this directory (`examples/osm-map`). The example is a
Cargo workspace of its own. It uses `viso-tiles` and `viso-net` from the
sibling [`viso-ext`](../../../viso-ext) repository, so check that out next
to `viso`:

```text
code/
  viso/       this repository
  viso-ext/   plugin crates (networking, tiles, …)
```

Install the CLI once, from the repository root:

```bash
cargo install --path tools/cli
```

The map opens over London. Pass `lat,lon[,zoom]` to open somewhere else, as
an argument or as the `MAP_CENTER` launch variable.

### Desktop (macOS, Windows, Linux)

```bash
viso run                                    # hot reload: edit app.vs while it runs
viso run -- 48.8584,2.2945,16               # the Eiffel Tower
viso run --env MAP_CENTER=35.6812,139.7671  # Tokyo Station
```

Without the CLI:

```bash
cargo run --release -- 40.7580,-73.9855,15
```

### Web (WebAssembly + WebGPU)

```bash
rustup target add wasm32-unknown-unknown
cargo install wasm-bindgen-cli
viso run web-gpu
viso run web-gpu --browser chrome --env MAP_CENTER=52.5163,13.3777,15
```

The page needs a browser with WebGPU (Chrome, Edge, Safari 26+, or Firefox
with WebGPU enabled). OpenStreetMap's tile, Nominatim and Overpass servers
all send CORS headers, so the page calls them directly. The browser sends
its own `User-Agent` and `Referer`. There is no disk cache on the web; the
browser's HTTP cache takes its place.

### Android

You need the Android SDK and NDK (`ANDROID_HOME` or `ANDROID_SDK_ROOT`, with
the NDK under `$ANDROID_HOME/ndk`), plus the Rust target for your emulator:

```bash
rustup target add aarch64-linux-android     # x86_64-linux-android on Intel hosts
viso android doctor
viso android emulator create phone          # once, if you have no emulator yet
viso run android
viso run android --env MAP_CENTER=-33.8568,151.2153,15
```

`network` in `Viso.toml`'s `[package.permissions]` becomes the `INTERNET`
permission. Arguments after `--` are not passed on Android, so use `--env`.

### iOS

You need Xcode with an iOS simulator runtime:

```bash
rustup target add aarch64-apple-ios-sim
viso ios doctor
viso run ios
viso run ios -- 37.8199,-122.4783,14
```

### Release builds and packages

```bash
viso build --profile release
viso package                                # desktop
viso package web-gpu                        # dist/web-gpu/site, a static site
viso package android                        # .apk and .aab
viso package ios                            # .ipa; needs a signing identity and provisioning profile
```

## How it is built

```text
src/
  lib.rs     the app, and the native library its view imports (`osm`)
  map.rs     `OsmMap`: extras/map's view over OpenStreetMap's tiles, as a Rust widget
  osm.rs     the Nominatim and Overpass lookups, read into `Place`s
  app.vs     the page: panel, results, place card, buttons, credit
assets/      icons and the font
natives.json the schema of the native library, checked by `cargo test`
```

- The page is `.vs`. Lookups are `task`s that await the natives
  `osm::search`, `osm::reverse` and `osm::nearby`, so the page stays
  responsive while they run. `TaskPolicy::keep_latest` drops an answer that
  a newer question replaced.
- The map is a Rust widget (`OsmMap`) because the page steers it: it marks
  places, frames them, flies to one, zooms and turns. It also reports taps,
  long presses, marker taps and where the camera came to rest. Its
  properties and events are declared in `map.rs` and listed in
  `natives.json`. After changing them, regenerate the schema with
  `BLESS=1 cargo test`.
- Tiles come through `viso-tiles`' `XyzSource` and are decoded off the UI
  thread. Panning and zooming between whole levels only move the layer they
  sit in.

## Using OpenStreetMap's services responsibly

The services are run by volunteers and donations, and each has a usage
policy. This example follows them:

- Every request names the app with a `User-Agent`. Change `USER_AGENT` in
  `src/osm.rs` to your own app and contact before you ship anything.
- Lookups run only when the user asks: on Enter, a chip, a long press.
  There is no search-as-you-type, and no bulk or background downloading of
  tiles.
- Tiles are cached and reused, as the tile policy requires.
- The map shows the attribution "© OpenStreetMap contributors", linked to
  <https://www.openstreetmap.org/copyright>.

For an app with real traffic, use a commercial tile provider or your own
tile server and geocoder. Change `TILES` in `src/map.rs` and the endpoints
in `src/osm.rs`.

## Tests

```bash
cargo test
```

checks the native schema against `natives.json`, and checks that sample
Nominatim and Overpass answers read as places.

## Credits

Map data and tiles © [OpenStreetMap contributors](https://www.openstreetmap.org/copyright),
available under the Open Database Licence. Noto Sans is under the SIL Open
Font License (`assets/fonts/OFL.txt`).
