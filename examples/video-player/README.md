# Viso TV — a video player

A video page in the style of Bilibili, built with Viso: a player with full
transport controls, bullet comments (danmaku) flying over the picture, an
episode list, likes / coins / favorites, and comments. It plays HLS streams,
plain MP4 links, local files and a clip bundled in the app, on desktop, the
web, Android and iOS.

## What it shows

| Area | Features |
|---|---|
| Player | Picture fitted whole (letterboxed); transport bar with play/pause, elapsed time, scrubber, total time, mute and volume, full screen; tap the picture to show or hide the controls, which hide themselves after a few seconds of playing; double-tap the left or right side to skip 10 s back or forward |
| Bullet comments | Lines viewers wrote at a moment of the video fly right to left as it reaches that moment, each in a free lane; your own are boxed; toggle them on and off; send your own from the bar under the player |
| Playback bar | Previous / next episode, −10 s / +10 s, speed 0.5× – 2×, loop, autoplay the next episode |
| Episodes | Six episodes: two adaptive HLS streams, three MP4 downloads and one clip carried in the app that plays offline |
| Open | A link (MP4, WebM, `.m3u8`), a file from the system picker, a file dropped on the player, or a path/URL on the command line |
| Social | Like, coin (two at most), favorite, share (copies the link), follow the uploader, comments with likes, post a comment |
| Layout | Two columns on wide windows; one column, the side panel below the video, on phones |

## Keys

| Key | Does |
|---|---|
| Space, K | Play / pause |
| J / L | Back / forward 10 seconds |
| ← / → | Back / forward 5 seconds (player focused) |
| M | Mute |
| F | Full screen (player focused) |
| D | Show / hide bullet comments |
| [ / ] | Slower / faster |
| N / P | Next / previous episode |
| Enter in a field | Send the bullet comment, post the comment, play the link |

## Running it

All commands run from this directory (`examples/video-player`). The example
is a Cargo workspace of its own because it uses `viso-file-picker` from the
sibling [`viso-ext`](../../../viso-ext) repository; check it out next to
`viso`:

```text
code/
  viso/       this repository
  viso-ext/   plugin crates (file picker, networking, …)
```

Install the CLI once, from the repository root:

```bash
cargo install --path tools/cli
```

### Desktop (macOS, Windows, Linux)

```bash
viso run                               # hot reload: edit any .vs file while it runs
viso run -- ~/Movies/holiday.mp4       # play a file first
viso run -- https://example.com/live/index.m3u8
viso run -- --mute                     # start silent
```

Without the CLI:

```bash
cargo run --release -- ~/Movies/holiday.mp4
```

`VIDEO=<path or url>` and `VIDEO_MUTE=1` do the same as the arguments, and
work on every platform through `--env`:

```bash
viso run --env VIDEO=https://media.w3.org/2010/05/sintel/trailer.mp4 --env VIDEO_MUTE=1
```

Platform players: AVFoundation on macOS, Media Foundation on Windows,
GStreamer on Linux (install `gstreamer1.0-plugins-good`, `-bad` for HLS, and
`-libav` for H.264).

### Web (WebAssembly + WebGPU)

```bash
rustup target add wasm32-unknown-unknown
cargo install wasm-bindgen-cli
viso run web-gpu                       # opens the system browser
viso run web-gpu --browser chrome
```

The page needs a browser with WebGPU (Chrome, Edge, Safari 26+, Firefox with
WebGPU enabled). Videos play through the browser's own `<video>`, so:

- HLS (`.m3u8`) episodes play where the browser plays HLS natively (Safari,
  and Chrome on Android and recent desktop releases); MP4 episodes play everywhere;
- a link from another site plays only when that site sends CORS headers
  (all the bundled episodes do);
- a file picked or dropped plays from a `blob:` URL, never leaving the page;
- launch variables come from the page: `viso run web-gpu --env VIDEO=…`.

### Android

Needs the Android SDK and NDK (`ANDROID_HOME` or `ANDROID_SDK_ROOT`, the
NDK under `$ANDROID_HOME/ndk`) and the Rust target of the emulator:

```bash
rustup target add aarch64-linux-android   # x86_64-linux-android on Intel hosts
viso android doctor                       # checks the SDK, NDK and build tools
viso android emulator create phone        # once, if you have no emulator yet
viso run android
viso run android --env VIDEO=https://media.w3.org/2010/05/bunny/trailer.mp4
```

Videos play through the platform's MediaCodec player; a picked file comes
back as a `content://` URI the player opens directly. Arguments after `--`
are not passed on Android: use `--env`.

### iOS

Needs Xcode with an iOS simulator runtime:

```bash
rustup target add aarch64-apple-ios-sim
viso ios doctor
viso run ios
viso run ios -- --mute
```

The picker returns the file's bytes; the app keeps them in its temporary
directory and plays them from there.

### Release builds and packages

```bash
viso build --profile release              # desktop
viso package                              # .app/.dmg, .zip/.msix or .tar.gz
viso package web-gpu                      # dist/web-gpu/site, a static site
viso package android                      # .apk and .aab (debug keystore unless configured)
viso package ios                          # .ipa; needs a signing identity and provisioning profile
```

Signing is configured in `Viso.toml` (`[package.ios]`, `[package.android]`,
…); see `Viso_CLI.md` §27.

## How it is built

```text
src/
  lib.rs       the app, and the native library its .vs files import (`tv`)
  player.rs    `Player`: the framework's video with its controls, plus seek,
               speed and the events the page needs, as a Rust widget
  pick.rs      the system file picker, and where a picked file plays from
  app.vs       the page
  danmaku.vs   the bullet comments
  catalog.vs   episodes, bullet comments and comments (made-up data)
  kit.vs       colors, cards, buttons and list rows
assets/        the bundled clip, icons and font
natives.json   the schema of the native library, checked by `cargo test`
```

- The page is `.vs`; the player is a Rust widget (`Player`) because the page
  steers it — skipping, speed — beyond what the plain `Video` element takes.
  Its properties and events are declared in `player.rs` and listed in
  `natives.json`; after changing them, regenerate the schema:
  `BLESS=1 cargo test`.
- Bullet comments are ordinary nodes: each line mounts at the right edge and
  moves left with an 8-second linear transition, so the frame only moves
  transform roots and never lays out again.
- Choosing a file is a `task` awaiting the native `pick_video`, so the page
  stays responsive while the picker is open.

## Tests

```bash
cargo test
```

checks the native schema against `natives.json` and the small Rust helpers.

## Credits

Big Buck Bunny, Elephants Dream, Sintel and Tears of Steel are open movies by
the Blender Foundation (© Blender Foundation, CC BY 3.0,
<https://www.blender.org/about/projects/>). The streams are public test
streams hosted by Mux, Unified Streaming, the Internet Archive and the W3C.
The uploader, counts and comments are made up. Noto Sans is under the SIL
Open Font License (`assets/fonts/OFL.txt`).
