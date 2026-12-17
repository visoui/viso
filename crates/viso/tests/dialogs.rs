//! Dialogs in a line from Rust: a handler spawns `confirm`, `alert` or
//! `action_sheet`, the window shows it over everything with the focus on its
//! default button, and the task finishes with what was pressed. A second
//! dialog waits for the first; Escape cancels; a cancelled task's dialog
//! closes.

use std::time::Duration;

use viso::__test_support::{DrivenApp, drive_accessible};
use viso::dialog::{action_sheet, alert, confirm};
use viso::platform::{KeyCode, Modifiers, RawEvent, RawKey, SemanticsRole};
use viso::prelude::*;
use viso::ui::{Axis, FlexStyle};
use viso::widgets::{button, label};

const STEP: Duration = Duration::from_millis(16);

struct App;

impl Application for App {
    fn new(cx: &mut AppCx) -> Self {
        cx.load_font(&include_bytes!("../../text/tests/fixtures/DejaVuSans-subset.ttf")[..]);
        App
    }

    fn build(&mut self, cx: &mut BuildCx<'_>) {
        let said = cx.state_of(String::from("none"));
        let shown = cx.computed(move |cx| format!("said {}", said.get(cx).unwrap_or_default()));
        cx.flex(
            FlexStyle {
                axis: Axis::Column,
                ..FlexStyle::default()
            },
            |cx| {
                label("").text_from(shown).build(cx);
                button("Remove")
                    .on_click(move |ev| {
                        ev.spawn_then(
                            confirm("Delete the album?")
                                .message("Its photos go with it.")
                                .destructive("Delete"),
                            move |cx, yes| {
                                said.set(cx, format!("delete {yes}"));
                            },
                        );
                    })
                    .build(cx);
                button("Twice")
                    .on_click(move |ev| {
                        ev.spawn_then(alert("Saved"), move |cx, ()| {
                            said.set(cx, "saved".into());
                        });
                        ev.spawn_then(
                            action_sheet(["Take Photo", "Remove Photo"]).destructive(1),
                            move |cx, picked| {
                                said.set(cx, format!("picked {picked:?}"));
                            },
                        );
                    })
                    .build(cx);
                button("Remove for a while")
                    .on_click(move |ev| {
                        let task = ev.spawn_then(confirm("Delete the album?"), move |cx, yes| {
                            said.set(cx, format!("delete {yes}"));
                        });
                        // The modal dialog keeps the window from the pointer,
                        // so a timer withdraws it.
                        ev.spawn_then(viso::time::sleep(Duration::from_secs(1)), move |cx, ()| {
                            cx.cancel_task(task);
                        });
                    })
                    .build(cx);
            },
        );
    }
}

fn key(app: &mut DrivenApp<App>, code: KeyCode) {
    let window = app.window_id_at(0);
    let raw = |pressed| {
        RawEvent::Key(RawKey {
            window,
            code,
            logical: code.us_char(),
            pressed,
            repeat: false,
            modifiers: Modifiers::default(),
        })
    };
    app.step([raw(true), raw(false)], 20);
}

#[test]
fn a_confirmation_shows_over_the_window_and_answers_its_task() {
    let mut app = drive_accessible::<App>(STEP);
    assert!(app.says("said none"));
    assert!(app.click("Remove"));
    app.step([], 20);
    assert!(app.says("Delete the album?"), "{:?}", app.published());
    assert!(app.labelled("Delete").is_some() && app.labelled("Cancel").is_some());
    // Read as it opens: an alert dialog named by its title, its message the
    // description.
    let published = app.published().unwrap();
    let card = published
        .iter()
        .find(|n| {
            n.label.as_deref() == Some("Delete the album?") && n.role == SemanticsRole::AlertDialog
        })
        .unwrap_or_else(|| panic!("{published:?}"));
    assert_eq!(card.description.as_deref(), Some("Its photos go with it."));

    assert!(app.click("Delete"));
    app.step([], 30);
    assert!(app.says("said delete true"), "{:?}", app.published());
    assert!(app.labelled("Delete").is_none(), "the dialog went");

    // Escape cancels.
    assert!(app.click("Remove"));
    app.step([], 20);
    assert!(app.labelled("Delete").is_some());
    key(&mut app, KeyCode::Escape);
    app.step([], 30);
    assert!(app.says("said delete false"), "{:?}", app.published());
    assert!(app.labelled("Delete").is_none());
}

#[test]
fn a_second_dialog_waits_for_the_first_and_a_withdrawn_one_closes() {
    let mut app = drive_accessible::<App>(STEP);
    assert!(app.click("Twice"));
    app.step([], 20);
    assert!(app.says("Saved"), "the alert shows first");
    assert!(app.labelled("Take Photo").is_none(), "the sheet waits");

    assert!(app.click("OK"));
    app.step([], 40);
    assert!(app.says("said saved"), "{:?}", app.published());
    assert!(app.labelled("Take Photo").is_some(), "then the sheet shows");
    assert!(app.click("Remove Photo"));
    app.step([], 40);
    assert!(app.says("said picked Some(1)"), "{:?}", app.published());

    // A task cancelled while its dialog shows takes the dialog with it.
    assert!(app.click("Remove for a while"));
    app.settle(10);
    assert!(app.labelled("OK").is_some(), "{:?}", app.published());
    app.settle(80);
    assert!(app.labelled("OK").is_none(), "{:?}", app.published());
    assert!(app.says("said picked Some(1)"), "nothing answered it");
}
