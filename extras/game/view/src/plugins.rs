//! The plugins a host has every game session add: a physics engine in
//! place of `arcade` (the rigid server, the planar one), or any other part
//! of the runtime. Installed once at start-up, before the first session; a
//! session started on a simulation thread makes its own there.

use std::sync::Mutex;

use viso_game::{GameError, Plugin, Scheduler};

/// What makes a plugin.
type MakePlugin = fn() -> Box<dyn Plugin>;

/// What makes each installed plugin, in the order installed.
static PLUGINS: Mutex<Vec<MakePlugin>> = Mutex::new(Vec::new());

/// Has every game session started from now on add the plugin `make` makes,
/// after those installed before; one named as an installed one takes its
/// place. A plugin with native libraries needs them in the natives the
/// game is compiled and linked against.
pub fn install_plugin(make: MakePlugin) {
    let name = make().name().to_owned();
    let mut plugins = PLUGINS.lock().unwrap_or_else(|e| e.into_inner());
    match plugins.iter().position(|m| m().name() == name) {
        Some(i) => plugins[i] = make,
        None => plugins.push(make),
    }
}

/// Adds the installed plugins to `game`.
///
/// # Errors
///
/// The first a game's determinism tier refuses (`E9104`).
pub(crate) fn add_installed(game: &mut Scheduler) -> Result<(), GameError> {
    let plugins = PLUGINS.lock().unwrap_or_else(|e| e.into_inner()).clone();
    for make in plugins {
        game.add_plugin(make())?;
    }
    Ok(())
}
