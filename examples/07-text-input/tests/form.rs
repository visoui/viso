//! The submit waits for a complete, valid form; each problem shows by its
//! field.

use std::time::Duration;

use viso::__test_support::{DrivenApp, drive_accessible};
use viso_example_07_text_input::App;

fn app() -> DrivenApp<App> {
    drive_accessible::<App>(Duration::from_millis(16))
}

use viso::platform::AccessAction;

fn fill(app: &mut DrivenApp<App>, field: &str, text: &str) {
    assert!(app.act(field, AccessAction::Focus), "{field} is published");
    app.type_text(text);
}

fn submit_disabled(app: &DrivenApp<App>) -> bool {
    app.labelled("Create account")
        .expect("the submit")
        .state
        .disabled
}

#[test]
fn the_submit_waits_for_a_valid_form() {
    let mut app = app();
    assert!(submit_disabled(&app));
    fill(&mut app, "Name", "Ada");
    fill(&mut app, "Email", "ada");
    fill(&mut app, "Password", "analytical");
    assert!(app.says("An email has an @ in it."));
    assert!(submit_disabled(&app), "an invalid form cannot be sent");
    fill(&mut app, "Email", "@engine.org");
    assert!(!app.says("An email has an @ in it."));
    assert!(!submit_disabled(&app));
    assert!(app.click("Create account"));
    assert!(app.says("Welcome, Ada."));
}

#[test]
fn the_birthday_is_an_optional_date_field() {
    let app = app();
    let field = app.labelled("Birthday").expect("the date field");
    assert_eq!(field.value.as_deref(), None, "no day yet: {field:?}");
    assert!(app.says("Birthday (optional)"));
}

#[test]
fn a_short_password_is_named() {
    let mut app = app();
    fill(&mut app, "Password", "short");
    assert!(app.says("At least 8 characters."));
}
