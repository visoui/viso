//! Viso TV: a video page written in `.vs` over the app's own Rust widget.
//!
//! The page (`app.vs`) is a player with bullet comments flying over it, the
//! bar that sends them, speed, loop, skip and autoplay, the collection's
//! episodes, the uploader, likes, coins and favorites, and the comments
//! under it; two columns on a wide window, one on a phone. The player is
//! [`Player`], a widget of this package: the platform's own decoder (and,
//! for HLS, its adaptive streaming) under the framework's controls, with
//! the skip and progress reports the page needs.
//!
//! ```sh
//! cargo run --release --manifest-path examples/video-player/Cargo.toml
//! cargo run --release --manifest-path examples/video-player/Cargo.toml -- ~/Movies/clip.mp4 --mute
//! ```
//!
//! A path or URL on the command line (or the `VIDEO` launch variable)
//! plays first; `--mute` (or `VIDEO_MUTE=1`) starts silent. "Choose a file"
//! opens the system's picker, and a file dropped on the player plays.

mod pick;
mod player;

use viso::native::{NativeLibrary, NativeWidget, WidgetImpl, native};
use viso::prelude::*;

pub use player::Player;

/// The app's native libraries: what its views import from `tv`.
pub static NATIVES: &[&NativeLibrary] = &[&TV];

/// The app's Rust widgets.
pub static WIDGETS: &[WidgetImpl] = &[WidgetImpl {
    name: "Player",
    new: || Box::<Player>::default(),
}];

static TV: NativeLibrary = NativeLibrary {
    path: "tv",
    version: 1,
    functions: &[
        // The system's picker; the path or URL the player opens, none when
        // the user cancels.
        native!(task "pick_video" async |_cx| -> Option<String> {
            let reply = pick::dialog();
            Ok(async move { Ok(pick::located(reply.await)) })
        }),
        // What a path or URL is called: its last segment.
        native!(fn "file_name" |_cx, path: String| -> String { Ok(pick::file_name(&path)) }),
    ],
    types: &[],
    traits: &[],
    derives: &[],
    widgets: &[NativeWidget::rust("Player")
        .properties(&[&player::PROPERTIES])
        .events(&[&player::EVENTS])],
    session: None,
};

/// The app: the page, opening what it was started with.
pub struct Tv {
    source: String,
    muted: bool,
}

impl Application for Tv {
    fn new(cx: &mut AppCx) -> Self {
        // The faces in `assets/fonts/`, if it holds any; text draws in the
        // platform's fonts otherwise.
        cx.use_packaged_fonts(viso::packaged_fonts!());
        let args: Vec<String> = std::env::args().skip(1).collect();
        let source = args
            .iter()
            .find(|arg| !arg.starts_with("--"))
            .cloned()
            .or_else(|| viso::platform::launch_var("VIDEO"))
            .unwrap_or_default();
        let muted = args.iter().any(|arg| arg == "--mute")
            || viso::platform::launch_var("VIDEO_MUTE").is_some_and(|v| v == "1");
        Tv { source, muted }
    }

    fn window_config(&self) -> WindowConfig {
        WindowConfig {
            title: "Viso TV".to_owned(),
            size: (1280.0, 820.0),
            ..WindowConfig::default()
        }
    }

    fn build(&mut self, cx: &mut BuildCx<'_>) {
        viso::view!("app.vs", opened: self.source.clone(), muted: self.muted)(cx);
    }
}

#[cfg(test)]
mod tests {
    #[test]
    fn schema() {
        viso::native::check(super::NATIVES, "natives.json");
    }

    #[test]
    fn widgets() {
        viso::native::check_widgets(super::NATIVES, super::WIDGETS);
    }
}
