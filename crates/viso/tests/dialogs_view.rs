//! A `.vs` view asks for an alert, a confirmation and an action sheet in a
//! line through `viso::dialog`, and its task finishes with the answer.
#![cfg(feature = "headless")]

use std::time::Duration;

use viso::__test_support::drive_accessible;
use viso::prelude::*;

const STEP: Duration = Duration::from_millis(16);

struct App;

impl Application for App {
    fn new(cx: &mut AppCx) -> Self {
        cx.load_font(&include_bytes!("../../text/tests/fixtures/DejaVuSans-subset.ttf")[..]);
        App
    }

    fn build(&mut self, cx: &mut BuildCx<'_>) {
        viso::view!("fixtures/dialogs.vs")(cx);
    }
}

#[test]
fn a_view_awaits_a_confirmation_an_action_sheet_and_an_alert() {
    let mut app = drive_accessible::<App>(STEP);
    assert!(app.says("said none"), "{:?}", app.published());

    assert!(app.click("Remove"));
    app.settle(20);
    assert!(app.says("Delete the album?"), "{:?}", app.published());
    assert!(app.says("Its photos go with it."));
    assert!(app.click("Delete"));
    app.settle(30);
    assert!(app.says("said delete true"), "{:?}", app.published());
    assert!(app.labelled("Delete").is_none(), "the dialog went");

    assert!(app.click("Photo"));
    app.settle(30);
    assert!(app.click("Remove Photo"), "{:?}", app.published());
    app.settle(40);
    assert!(app.says("said picked 1"), "{:?}", app.published());

    assert!(app.click("Photo"));
    app.settle(30);
    assert!(app.click("Cancel"), "{:?}", app.published());
    app.settle(40);
    assert!(app.says("said picked -1"), "{:?}", app.published());

    // A record built in a handler, handed to the task that asks.
    assert!(app.click("Reset"));
    app.settle(20);
    assert!(app.says("Start afresh?"), "{:?}", app.published());
    assert!(app.click("Start afresh"));
    app.settle(30);
    assert!(app.says("said reset true"), "{:?}", app.published());

    assert!(app.click("Save"));
    app.settle(20);
    assert!(app.says("Saved"));
    assert!(app.click("OK"));
    app.settle(30);
    assert!(app.says("said saved"), "{:?}", app.published());
}
