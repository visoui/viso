//! Actions write the state; the computed values and the effect follow.

use std::time::Duration;

use viso::__test_support::{DrivenApp, drive_accessible};
use viso_example_03_state::App;

fn app() -> DrivenApp<App> {
    drive_accessible::<App>(Duration::from_millis(16))
}

#[test]
fn the_computed_values_and_the_effect_follow_the_count() {
    let mut app = app();
    assert!(app.says("The count is even."));
    assert!(app.says("It changed 0 times."));
    assert!(app.click("Increase"));
    assert!(app.says("The count is odd."));
    assert!(app.says("It changed 1 times."));
    assert!(app.click("Increase"));
    assert!(app.click("Decrease"));
    assert!(app.says("The count is odd."));
    assert!(app.says("It changed 3 times."));
}

#[test]
fn the_total_follows_the_rows() {
    let mut app = app();
    assert!(app.says("Due: $10"));
    assert!(app.click("One more Coffee"));
    assert!(app.says("Due: $14"));
    assert!(app.click("One fewer Bagel"));
    assert!(app.click("One fewer Bagel"));
    assert!(app.click("One fewer Bagel"));
    assert!(app.says("Due: $8"), "a line never goes below none");
}
