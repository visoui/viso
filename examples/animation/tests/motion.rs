//! A transition eases the puck across; keyframes shake the card in place.

use std::time::Duration;

use viso::__test_support::{DrivenApp, drive_scripted_frames};
use viso::platform::{AccessRequest, RawEvent, WindowId};
use viso_example_animation::App;

/// The app with an assistive technology listening, run a frame budget at a
/// time so a transition is seen partway.
fn app() -> DrivenApp<App> {
    let window = WindowId(1);
    let redraw = || RawEvent::RedrawRequested { window };
    let mut script = vec![
        redraw(),
        RawEvent::Accessibility {
            window,
            request: AccessRequest::Activated,
        },
    ];
    script.extend(std::iter::repeat_n(redraw(), 6));
    drive_scripted_frames::<App>(script, Duration::from_millis(16), 8)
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
    assert!(
        early < end,
        "partway after a few frames: {start} {early} {end}"
    );
    assert!(
        (end - start - 360.0).abs() < 1.0,
        "there after the transition"
    );
}

#[test]
fn a_shake_runs_and_counts() {
    let mut app = app();
    assert!(app.click("Shake"));
    app.settle(30);
    assert!(app.says("Shaken 1 times"));
}
