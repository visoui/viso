//! The app holds the scheme it picks, and lets the system's hold again.

use std::time::Duration;

use viso::__test_support::{DrivenApp, drive_accessible};
use viso_example_theme::App;

fn app() -> DrivenApp<App> {
    drive_accessible::<App>(Duration::from_millis(16))
}

#[test]
fn the_app_picks_a_scheme() {
    let mut app = app();
    assert!(app.click("Dark"));
    assert!(app.says("The scheme is dark."));
    assert!(app.click("Light"));
    assert!(app.says("The scheme is light."));
    assert!(app.click("System"));
    assert!(app.says("The scheme is light.") || app.says("The scheme is dark."));
}
