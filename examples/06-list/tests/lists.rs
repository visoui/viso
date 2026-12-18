//! Keyed rows come and go in place; the virtual list mounts what shows.

use std::time::Duration;

use viso::__test_support::{DrivenApp, drive_accessible};
use viso_example_06_list::App;

fn app() -> DrivenApp<App> {
    drive_accessible::<App>(Duration::from_millis(16))
}

use viso::platform::AccessAction;

#[test]
fn a_row_is_added_and_removed_by_its_key() {
    let mut app = app();
    assert!(app.says("Grace"));
    assert!(app.act("New name", AccessAction::Focus));
    app.type_text("Edsger");
    assert!(app.click("Add"));
    assert!(app.says("Edsger"));
    assert!(app.labelled("Remove Edsger").is_some());
    assert!(app.click("Remove Grace"));
    app.settle(20);
    assert!(app.says("Remove Grace?"), "it asks first");
    assert!(app.says("Grace"), "and keeps the name until it is answered");
    assert!(app.click("Remove"));
    app.settle(30);
    assert!(!app.says("Grace"));
    assert!(app.says("Ada") && app.says("Alan") && app.says("Edsger"));
}

#[test]
fn the_virtual_list_mounts_only_the_rows_in_view() {
    let app = app();
    assert!(app.says("Row 0"));
    assert!(
        !app.says("Row 9999"),
        "a row far out of view is not mounted"
    );
    let rows = app
        .published()
        .expect("published")
        .iter()
        .filter(|n| n.label.as_deref().is_some_and(|l| l.starts_with("Row ")))
        .count();
    assert!(rows < 60, "{rows} rows mounted of ten thousand");
}
