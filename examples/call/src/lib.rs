//! Call: one-to-one voice and video calls, written in `.vs` over a native
//! library of the app's own.
//!
//! Sign in with a name on a signaling server (the one under `server/`),
//! see who else is online and call them. A call coming in rings as the
//! system's own, through `viso-call`: CallKit on iOS, Telecom on Android, a
//! notification on the desktop, so it can be answered from the lock
//! screen; the call's sound starts once the system says it may. The call
//! itself is WebRTC from `viso-rtc`, peer to peer: the microphone, the
//! camera a `CameraView` previews, the other side's pictures in a `Video`
//! of `live:remote`. The call screen mutes, turns the camera off, moves
//! the sound between the earpiece and the loudspeaker, and shows how long
//! the call has gone and how its path fares.
//!
//! ```sh
//! cargo run --release -p viso-example-call-server
//! cargo run --release -- --server ws://127.0.0.1:8790 --name ada
//! ```
//!
//! The views drive a [`Client`]: actions ask it to sign in, dial, answer
//! and hang up; a task waits for its next [`Status`], which the root view
//! takes and waits again, so whatever the client hears — a call coming
//! in, the other side answering, someone going offline — reaches the
//! views as it happens.

mod client;
mod driver;
mod media;
mod status;

use std::sync::OnceLock;

use viso::native::{NativeData, NativeLibrary, native};
use viso::prelude::*;
use viso_example_call_protocol::{DEFAULT_PORT, check_name};

pub use client::{Capture, Client, Options};
pub use status::{Link, Phase, Quality, Status, clock};

/// The app's native libraries: what its views import from `call`.
pub static NATIVES: &[&NativeLibrary] = &[&CALL];

static CALL: NativeLibrary = NativeLibrary {
    path: "call",
    version: 1,
    functions: &[
        // The client's status now, and once it is other than the version
        // seen: a view takes it and waits again.
        native!(fn "status" |_cx| -> Status { Ok(client().status()) }),
        native!(task "next" async |_cx, seen: i64| -> Status {
            let client = client();
            Ok(async move { Ok(client.changed(seen).await) })
        }),
        // What is wrong with a name to sign in with; empty where nothing.
        native!(fn "name_problem" |_cx, name: String| -> String {
            Ok(check_name(&name).err().unwrap_or_default().to_owned())
        }),
        // How long a call has gone, as people read it.
        native!(fn "clock" |_cx, seconds: i64| -> String { Ok(status::clock(seconds)) }),
        native!(action "sign_in" |_cx, name: String, server: String| -> () {
            client().sign_in(name, server);
            Ok(())
        })
        .requires(&["network.http"]),
        native!(action "sign_out" |_cx| -> () {
            client().sign_out();
            Ok(())
        }),
        native!(action "dial" |_cx, name: String, video: bool| -> () {
            client().dial(name, video);
            Ok(())
        }),
        native!(action "answer" |_cx| -> () {
            client().answer();
            Ok(())
        }),
        native!(action "decline" |_cx| -> () {
            client().decline();
            Ok(())
        }),
        native!(action "hang_up" |_cx| -> () {
            client().hang_up();
            Ok(())
        }),
        native!(action "set_muted" |_cx, muted: bool| -> () {
            client().set_muted(muted);
            Ok(())
        }),
        native!(action "set_camera" |_cx, on: bool| -> () {
            client().set_camera(on);
            Ok(())
        }),
        native!(action "set_speaker" |_cx, on: bool| -> () {
            client().set_speaker(on);
            Ok(())
        }),
    ],
    types: &[Status::TYPE, Link::TYPE, Phase::TYPE, Quality::TYPE],
    traits: &[],
    derives: &[],
    widgets: &[],
    session: None,
};

/// The client the views drive, one for the app.
static CLIENT: OnceLock<Client> = OnceLock::new();

/// Sets the app's client up as `options` say, where it is not yet: a test
/// installs one of its own before the app starts.
pub fn install(options: impl FnOnce() -> Options) -> &'static Client {
    CLIENT.get_or_init(|| Client::new(options()))
}

fn client() -> &'static Client {
    install(|| system(Capture::Devices))
}

/// A client of the system's calls, its media made as `capture` says.
fn system(capture: Capture) -> Options {
    let calls =
        viso_call::Calls::new(viso_call::Config::new("Call").video(cfg!(feature = "video")));
    Options { calls, capture }
}

/// The server a client signs in to unless told: this machine's (the
/// host's, from the Android emulator).
pub fn default_server() -> String {
    let host = if cfg!(target_os = "android") {
        "10.0.2.2"
    } else {
        "127.0.0.1"
    };
    format!("ws://{host}:{DEFAULT_PORT}")
}

/// The app: the sign-in, the people online, the calls.
pub struct CallApp {
    server: String,
    name: String,
}

impl Application for CallApp {
    fn new(cx: &mut AppCx) -> Self {
        // A browser lends no fonts: the page draws in the faces under
        // `assets/fonts/`, the other platforms in their own.
        #[cfg(target_arch = "wasm32")]
        cx.use_packaged_fonts(viso::packaged_fonts!());
        #[cfg(not(target_arch = "wasm32"))]
        let _ = cx;
        let args: Vec<String> = std::env::args().skip(1).collect();
        let flag = |name: &str| {
            args.iter()
                .position(|arg| arg == name)
                .and_then(|at| args.get(at + 1))
                .cloned()
        };
        let synthetic = args.iter().any(|arg| arg == "--synthetic")
            || viso::platform::launch_var("CALL_MEDIA").is_some_and(|v| v == "synthetic");
        // The system's calls are set up as the app starts, so that a call
        // a push rang is heard.
        install(|| {
            system(if synthetic {
                Capture::Synthetic
            } else {
                Capture::Devices
            })
        });
        CallApp {
            server: flag("--server")
                .or_else(|| viso::platform::launch_var("CALL_SERVER"))
                .unwrap_or_else(default_server),
            name: flag("--name")
                .or_else(|| viso::platform::launch_var("CALL_NAME"))
                .unwrap_or_default(),
        }
    }

    fn window_config(&self) -> WindowConfig {
        WindowConfig {
            title: "Call".to_owned(),
            size: (1080.0, 720.0),
            edge_to_edge: true,
            ..WindowConfig::default()
        }
    }

    /// Back in the foreground, the server is reached again at once: a phone
    /// cuts the network of an app in the background that has no call.
    fn on_lifecycle(&mut self, _cx: &mut EventCx<'_>, event: viso::Lifecycle) {
        if event == viso::Lifecycle::Resumed {
            client().resumed();
        }
    }

    fn build(&mut self, cx: &mut BuildCx<'_>) {
        viso::view!(
            "app.vs",
            server: self.server.clone(),
            name: self.name.clone(),
            video: cfg!(feature = "video")
        )(cx);
    }
}

#[cfg(test)]
mod tests {
    #[test]
    fn schema() {
        viso::native::check(super::NATIVES, "natives.json");
    }
}
