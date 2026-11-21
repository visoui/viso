//! A transition eases the puck across; keyframes shake the card in place.

use std::time::Duration;

use viso::__test_support::{DrivenApp, drive_accessible};
use viso_example_animation::App;

fn app() -> DrivenApp<App> {
    drive_accessible::<App>(Duration::from_millis(16))
}

fn puck_x(app: &DrivenApp<App>) -> f32 {
    app.published_on_screen()
        .expect("published")
        .into_iter()
        .find(|n| n.label.as_deref().is_some_and(|l| l.starts_with("Puck")))
        .expect("the puck")
        .bounds
        .x
}

#[test]
fn the_puck_eases_to_its_new_place() {
    let mut app = app();
    let start = puck_x(&app);
    assert!(app.click("Move"));
    assert!(app.labelled("Puck, right").is_some());
    let early = puck_x(&app);
    app.settle(40);
    let end = puck_x(&app);
    assert!(early < end, "partway after a few frames: {start} {early} {end}");
    assert!((end - start - 360.0).abs() < 1.0, "there after the transition");
}

#[test]
fn a_shake_runs_and_counts() {
    let mut app = app();
    assert!(app.click("Shake"));
    app.settle(30);
    assert!(app.says("Shaken 1 times"));
}
