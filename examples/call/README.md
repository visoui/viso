# Call — one-to-one voice and video calls

Sign in with a name, see who else is online, and call them: a voice call
or a video call, straight between the two devices over WebRTC. A small
signaling server introduces the two sides; the call itself goes peer to
peer. A call coming in rings as the system's own call, so it can be
answered from the lock screen on a phone.

The views are `.vs`; the calls are a native library of the app's own, in
Rust, over the `viso-ext` plugins:

| Plugin | Used for |
|---|---|
| `viso-rtc` | The call: `Peer`, the microphone (`add_audio`), the camera (`add_video` + `send_camera`), the other side's pictures (`RemoteVideo::show_as("remote")`, shown by `Video { url: "live:remote" }`), `stats()` and `Event::Quality` |
| `viso-net` | The WebSocket to the signaling server, with a keepalive and reconnects |
| `viso-call` | Ringing and the system's call screen: CallKit on iOS, Telecom on Android, a notification on the desktop; the call's sound starts on `CallEvent::AudioStarted` |
| `viso-audio` | The earpiece / loudspeaker route (`routes`, `set_route`) |
| `viso-camera` | The preview (`CameraView`), which is also what the call sends |

## What it shows

| Screen | What is on it |
|---|---|
| Sign in | Your name and the server's address; a name that will not do is said under the field (`name_problem`), and a server that cannot be reached or a name already taken comes back as a notice |
| Online now | Everyone signed in on the server, each with a call and a video-call button; your own name and whether the link is up (it reconnects by itself) |
| Incoming call | Who calls and whether with video; Answer and Decline. On iOS and Android the system's own call screen rings too |
| The call | The other side's pictures across the whole screen (their avatar on a voice call), your camera in a corner; who, the call's clock, a quality indicator (three bars from `viso_rtc::Quality`) and a line of stats (round trip, bitrates each way, codecs, direct or relayed, loss); Mute, Camera on/off, Speaker (earpiece / loudspeaker, where the device has the choice) and Hang up |

On a phone each screen fills it in turn. On a wide window (the size class
`Expanded`) the people stay in a column on the left and the call shows
beside them.

## How it fits together

```text
.vs views ── actions ──► call::sign_in / dial / answer / hang_up / set_muted …
    ▲                                   │ (a command queue)
    │                                   ▼
    └─ task next(seen) ◄── Status ── driver thread: WebSocket, viso-call events,
                                     the Peer's events, a one-second tick
```

- **Rust to `.vs`** uses only `fn`, `action` and `task` natives. The client
  publishes a `Status` record (link, people online, the call's phase, peer,
  mute/camera/speaker, the clock, quality, stats, the last notice) with a
  version number. `call::next(seen)` is a task that finishes once the
  version is past `seen`; `app.vs` starts it with `keep_latest`, and its
  `success` takes the new status and starts it again. Whatever the client
  hears — a call ringing, the other side answering, someone going offline —
  reaches the views as it happens, with no polling.
- **The driver** runs on a thread of its own (`viso_net::block_on`), so the
  signaling and the ringing do not depend on the UI drawing frames. It
  waits on all its sources at once: commands from the views, the socket,
  the system's call events (`Calls::events`), the peer's events, and the next deadline.
- **A call**: the caller's `start_outgoing` and `Signal::Call` ring the
  other side, which `report_incoming`s it (the system rings). Answering
  (in the app or on the system's screen) sends `Signal::Accept`. Each side
  opens its media — the `Peer`, the microphone, the camera — only once the
  call is going and the system said `AudioStarted`; the caller then sends
  the offer, the callee the answer, and both their candidates (held until
  the other side's description is in). `State::Connected` tells the
  system `connected`, and the clock starts. Hanging up, declining, a busy
  callee, a ring unanswered for 45 s, a call that does not connect within
  30 s, and the other side going offline each end the call with a notice
  that says why.

### The signaling protocol

JSON, one message per WebSocket text frame, told apart by `type`
(`protocol/src/lib.rs`):

```json
→ {"type":"hello","name":"ada"}
← {"type":"welcome","name":"ada","ice_servers":[{"urls":["stun:stun.l.google.com:19302"]}]}
← {"type":"presence","online":["ada","grace"]}
→ {"type":"send","to":"grace","signal":{"type":"call","id":"…","video":true}}
← {"type":"signal","from":"ada","signal":{"type":"accept","id":"…","video":true}}
← {"type":"unreachable","to":"lin"}
← {"type":"refused","reason":"ada is already online"}
```

The signals passed between two clients by name are `call`, `accept`,
`offer` and `answer` (with the SDP), `candidate`, and `hangup` (with a
reason: `ended`, `declined`, `busy`, `missed`, `failed`). Names are unique
on a server, case-insensitively, and at most 24 characters.

The server hands every client the ICE servers in its `welcome`, and the
app passes them to `viso_rtc::Config`: the STUN and TURN servers live in
one place.

## Running it

All commands run from this directory (`examples/call`). The example is a
Cargo workspace of its own because it uses plugins from the sibling
[`viso-ext`](../../../viso-ext) repository; check it out next to `viso`.
The `viso` CLI comes from this repository: `cargo install --path tools/cli`
from its root.

### 1. The signaling server

```bash
cargo run --release -p viso-example-call-server
# call-server listening on ws://0.0.0.0:8790
```

It is plain Rust (tungstenite over a `std` `TcpListener`, a thread per
connection) and prints who joins and leaves. Its options:

| Flag | Environment | Meaning |
|---|---|---|
| `--listen ADDR` | `CALL_LISTEN` | Where to listen; `0.0.0.0:8790` by default |
| `--stun URL` (repeatable) | `CALL_STUN` (comma-separated) | STUN servers the calls learn their public address from |
| `--turn URL` (repeatable) | `CALL_TURN` (comma-separated) | One TURN server's URLs (`turn:host:3478`, `turn:host:3478?transport=tcp`, `turns:…`) |
| `--turn-user USER` | `CALL_TURN_USER` | The TURN user, needed with `--turn` |
| `--turn-credential SECRET` | `CALL_TURN_CREDENTIAL` | The TURN credential, needed with `--turn` |

On one machine or one network no STUN or TURN is needed: the calls find
each other's local addresses. Across the internet give it a STUN server,
and a TURN server for networks that cannot reach each other directly:

```bash
cargo run --release -p viso-example-call-server -- \
    --stun stun:stun.l.google.com:19302 \
    --turn turn:turn.example.com:3478 --turn turn:turn.example.com:3478?transport=tcp \
    --turn-user ada --turn-credential secret
```

### 2. Two clients on the desktop

```bash
viso run -- --name ada --synthetic         # one window, hot reloading
cargo run -- --name grace --synthetic      # a second, in another terminal
```

`viso run` keeps one dev session per project on a machine, so the second
window comes from `cargo run` (or `viso run` from a copy of the project).
In ada's window, press the video button beside grace; grace's window rings;
answer it. The line under the call's clock tells what flows: the round
trip, the bitrate each way, the codecs and whether the path is direct.

The app's options, as flags on the desktop or as launch variables
(`viso run --env KEY=VALUE`, which is how they reach a phone or a page):

| Flag | Launch variable | Meaning |
|---|---|---|
| `--server URL` | `CALL_SERVER` | The signaling server; `ws://127.0.0.1:8790` by default, `ws://10.0.2.2:8790` (the host) on the Android emulator. A URL without a scheme is taken as `ws://` |
| `--name NAME` | `CALL_NAME` | Sign in with this name at once |
| `--synthetic` | `CALL_MEDIA=synthetic` | Send a test tone and a moving test pattern instead of the microphone and camera |

The synthetic media are for two windows on one machine (which would
otherwise both open the one camera and hear each other through the
speakers), for the simulators, and for the tests. Without them the app
captures the microphone and the camera, which the system asks the user's
leave for the first time.

### 3. A phone: the iOS simulator or the Android emulator

With the server running on the Mac:

```bash
# iOS simulator: the Mac's loopback is the simulator's.
viso ios simulator list
viso run ios --device <profile> --env CALL_NAME=lin --env CALL_MEDIA=synthetic

# Android emulator: the host is 10.0.2.2, the default there.
viso android emulator list
viso run android --device <profile> --env CALL_NAME=kim --env CALL_MEDIA=synthetic
```

Then call lin or kim from a desktop window, or a desktop window from
them. On a real phone, point `CALL_SERVER` at the Mac's address on the
network (`ws://192.168.1.20:8790`), and leave `CALL_MEDIA` out for the
real microphone and camera.

The call integration differs by platform: CallKit on iOS (the system's
incoming call screen, the call in Recents, answering on the lock screen;
the audio session is the system's to start), Telecom on Android (a
foreground service keeps the microphone and camera going), and on macOS,
Windows and Linux a notification that rings while the app's own screen
shows the call.

On Android the link to the server lasts only while the app is in front
or has a call under way. Recent Android (16, at least) cuts the
network of an app with no foreground service some 5 seconds after it
leaves the screen — the screen turned off, another app opened, a call
ended while the app was behind — and closes its sockets: the server says `kim left`, and the app's
tries to reconnect go nowhere until it comes back. Back in front
(`Lifecycle::Resumed`) it reconnects at once. The call's foreground
service keeps the app's network for as long as a call is under way, and
stops with it. A real app is rung in the background by a push (an FCM
data message through `viso-push`, which `viso-call` rings as the system's
call), not over its own socket; this example has no push server.

The iOS simulator has no call screen to host a CallKit call: the system
there ends every call the moment it is reported or placed. On the
simulator `viso-call` leaves the calls to the app, which rings and shows
them in its own screens; a real iPhone rings through CallKit. Neither the
simulator nor the emulator has an earpiece, so the Speaker button changes
nothing there.

### 4. The web

```bash
viso run web-gpu --env CALL_NAME=web
```

The call is the browser's own `RTCPeerConnection` behind `viso-rtc`'s
API, the microphone and the camera `getUserMedia`'s, the signaling the
browser's WebSocket; the driver runs on the page
(`wasm_bindgen_futures::spawn_local`). A browser lends no fonts, so the
page draws its text in the faces under `assets/fonts/` (Inter, and
DejaVu Sans for the arrows); the other platforms draw in their own. A
headless Chrome with fake devices makes a page to call without a camera:

```bash
"/Applications/Google Chrome.app/Contents/MacOS/Google Chrome" --headless=new \
    --user-data-dir=/tmp/call-chrome --enable-unsafe-webgpu \
    --use-fake-ui-for-media-stream --use-fake-device-for-media-stream \
    http://127.0.0.1:8000/
```

## Voice-only builds

The `video` feature (on by default) brings the camera, the video track and
the remote `Video` view. Without it the app makes voice calls alone and
carries no camera code:

```bash
cargo build --release --no-default-features
```

The macOS executable (Apple silicon, release: thin LTO, `panic = "abort"`):

| Build | Unstripped | Stripped |
|---|---|---|
| `video` (default) | 24.45 MB | 19.81 MB |
| voice only (`--no-default-features`) | 24.31 MB | 19.72 MB |

Leaving video out saves little, about 90 KB: what goes is the camera
(`viso-camera`) and the app's video paths, while `viso-rtc`'s video coding
(the platform's H.264, H.265 and AV1) and the framework's `Video` view are
in either build.

## Tests

```bash
cargo test --workspace
cargo clippy --workspace --all-targets -- -D warnings
cargo test --workspace --no-default-features
```

| Test | Covers |
|---|---|
| `src/lib.rs` `schema` | `natives.json` is what the native library declares (`BLESS=1` rewrites it) |
| `src/status.rs`, `src/driver.rs` | The clock, the stats line, server addresses |
| `protocol` | The JSON shapes and the name rules |
| `server/tests/protocol.rs` | Two clients over a real socket: welcome with the ICE servers, presence, unique names, relaying by name, unreachable, a second hello, presence after a disconnect |
| `tests/call.rs` | Two clients in one process calling through the server on loopback, the system's calls a mock each: a video call that connects and carries sound and pictures both ways (checked by the stats), mute, camera, hang up; declined, busy, missed, unreachable; a name taken, no server, a blank name; a link cut and held back (through a relay), reconnected at once when the app comes back to the front |
| `tests/views.rs` | The screens, headless, driven through their accessibility tree: the sign-in and its check, the people online, a call ringing in and answered, mute, hang up, the phone layout, a call declined there, signing out |
