//! The window shows its one line of text.

use std::time::Duration;

use viso::__test_support::{DrivenApp, drive_accessible};
use viso_example_00_minimal::App;

fn app() -> DrivenApp<App> {
    drive_accessible::<App>(Duration::from_millis(16))
}

#[test]
fn it_says_hello() {
    assert!(app().says("Hello, Viso"));
}
