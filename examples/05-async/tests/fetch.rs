//! A fetch lands after its wait; a second start supersedes the first.

use std::time::Duration;

use viso::__test_support::{DrivenApp, drive_accessible_frames};
use viso_example_05_async::App;

/// Bounded: off Apple systems the spinner beats every frame it shows, and
/// an unbounded run would carry on through the wait it spins for.
fn app() -> DrivenApp<App> {
    drive_accessible_frames::<App>(Duration::from_millis(16))
}

#[test]
fn a_fetch_lands_after_its_wait() {
    let mut app = app();
    assert!(app.says("Press Fetch."));
    assert!(app.click("Fetch"));
    assert!(
        app.labelled("Fetching").is_some(),
        "the spinner shows while it waits"
    );
    app.settle(40);
    assert!(app.says("Simplicity is prerequisite for reliability."));
    assert!(app.says("1 fetched, 0 superseded"));
    assert!(app.labelled("Fetching").is_none());
}

#[test]
fn a_later_start_supersedes_one_still_running() {
    let mut app = app();
    assert!(app.click("Fetch"));
    assert!(app.click("Fetch"));
    app.settle(40);
    assert!(app.says("1 fetched, 1 superseded"));
}
