//! The game runtime on a view: the session a view root runs when its
//! module's systems implement the `viso::game` traits, the `GameViewport`
//! widget showing its World, the World drawn as a 3D scene, the audio on the
//! app's output device, and the headless sheet of a run.
//!
//! An app depends on this package to run games; its manifest declares the
//! game's libraries, the viewport and the session host, so a view whose
//! module runs a game links them and starts the session where it mounts:
//!
//! ```toml
//! [dependencies]
//! viso-game-view = "…"
//! ```
//!
//! The headless runtime is [`viso_game`], which tools link without a view.

mod anim;
mod audio;
#[cfg(not(target_family = "wasm"))]
mod capture;
mod carve;
mod editor;
mod flat;
mod plugins;
mod ragdoll;
mod report;
mod scene;
mod scenery;
mod session;
mod sheet;
mod skyline;
mod threaded;
mod tube;
mod viewport;
mod voxel;

use viso_view::{SessionHost, WidgetImpl};

pub use audio::{
    AudioError, AudioFault, AudioFormat, AudioInput, AudioLink, AudioOutput, AudioStatus,
    GameAudio, audio_input,
};
pub use editor::{Command, Editor, EditorPointer, PlacedEdit, Placement, Press};
pub use plugins::install_plugin;
pub use scene::{CellBudget, WorldScene, camera_of, game_viewport, take_viewport_edits};
pub use session::{
    GameAudioDevice, GameAudioStart, GameReloadError, GameSession, HOST, StartedAudio,
    describe_fault, game_session, install_game_audio, mount_game,
};
pub use sheet::render as render_sheet;
pub use threaded::{SessionExecutor, set_session_executor};
pub use viso_game;
pub use viso_game::NATIVES;
pub use voxel::voxel_mesh;

/// The package's Rust widgets: `GameViewport`.
pub static WIDGETS: &[WidgetImpl] = &[WidgetImpl {
    name: "GameViewport",
    new: || Box::<viewport::Viewport>::default(),
}];

/// The package's session hosts: the `game` a view reads.
pub static SESSIONS: &[&SessionHost] = &[&HOST];

#[cfg(test)]
mod tests {
    #[test]
    fn schema() {
        viso_behavior::native::schema::check(super::NATIVES, "natives.json");
    }

    #[test]
    fn widgets() {
        viso_view::check_widgets(super::NATIVES, super::WIDGETS);
    }
}
