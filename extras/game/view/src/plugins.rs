//! The plugins a host has every game session add: a physics engine in
//! place of `arcade` (the rigid server, the planar one), or any other part
//! of the runtime. Installed once at start-up, before the first session; a
//! session started on a simulation thread makes its own there.

use std::sync::Mutex;

use viso_game::Plugin;

/// What makes a plugin.
type MakePlugin = fn() -> Box<dyn Plugin>;

/// What makes each installed plugin, in the order installed.
static PLUGINS: Mutex<Vec<MakePlugin>> = Mutex::new(Vec::new());

/// Has every game session started from now on add the plugin `make` makes,
/// after those installed before; one named as an installed one takes its
/// place. A plugin with native libraries needs them in the natives the
/// game is compiled and linked against. A build naming its engine
/// (`[simulation] physics`) takes only that one: a plugin giving another
/// adds the rest of what it gives without it.
pub fn install_plugin(make: MakePlugin) {
    let name = make().name().to_owned();
    let mut plugins = PLUGINS.lock().unwrap_or_else(|e| e.into_inner());
    match plugins.iter().position(|m| m().name() == name) {
        Some(i) => plugins[i] = make,
        None => plugins.push(make),
    }
}

/// A fresh plugin of each installed, in the order installed.
pub(crate) fn installed() -> Vec<Box<dyn Plugin>> {
    let plugins = PLUGINS.lock().unwrap_or_else(|e| e.into_inner()).clone();
    plugins.into_iter().map(|make| make()).collect()
}
