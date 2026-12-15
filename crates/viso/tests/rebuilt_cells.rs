//! Controls that build their parts again (the chips of a tag field, the rows
//! of a transfer list) free the cells of the parts they let go: a rebuild
//! loop leaves the live cell count where it stood.

use std::time::Duration;

use viso::__test_support::{DrivenApp, drive_accessible};
use viso::platform::AccessAction;
use viso::prelude::*;
use viso::ui::{Axis, Component, FlexStyle};
use viso::widgets::{tag_field, transfer};

struct Rebuilt;

impl Application for Rebuilt {
    fn new(cx: &mut AppCx) -> Self {
        cx.load_font(&include_bytes!("../../text/tests/fixtures/DejaVuSans-subset.ttf")[..]);
        Rebuilt
    }

    fn build(&mut self, cx: &mut BuildCx<'_>) {
        cx.flex(
            FlexStyle {
                axis: Axis::Column,
                ..FlexStyle::default()
            },
            |cx| {
                tag_field("Labels").tags(["a", "b"]).build(cx);
                transfer(["One", "Two", "Three"]).build(cx);
            },
        );
    }
}

fn app() -> DrivenApp<Rebuilt> {
    drive_accessible::<Rebuilt>(Duration::from_millis(16))
}

fn live(app: &DrivenApp<Rebuilt>) -> usize {
    app.states().live_count()
}

#[test]
fn moving_items_across_rebuilds_the_rows_and_frees_the_old_ones() {
    let mut app = app();
    let start = live(&app);
    for _ in 0..3 {
        assert!(app.click("One"));
        assert!(app.click("Move to the right"));
        assert!(app.click("One"));
        assert!(app.click("Move to the left"));
    }
    assert_eq!(live(&app), start);
}

#[test]
fn a_tag_added_and_taken_back_leaves_the_cells_as_they_were() {
    let mut app = app();
    let start = live(&app);
    for tag in ["c", "d", "e"] {
        assert!(app.act("Labels", AccessAction::Focus));
        app.type_text(&format!("{tag},"));
        assert!(app.says(tag), "{tag} is a tag");
        assert!(app.act(tag, AccessAction::Remove));
        assert!(!app.says(tag), "{tag} is taken back");
    }
    assert_eq!(live(&app), start);
}
