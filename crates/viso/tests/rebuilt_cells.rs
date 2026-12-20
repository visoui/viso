//! Controls that build their parts again (the chips of a tag field) free the
//! cells of the parts they let go, and those that move them (the rows of a
//! transfer list) keep them: a loop leaves the live cell count where it
//! stood.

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
fn moving_items_across_and_back_leaves_the_cells_as_they_were() {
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

#[test]
fn moved_items_keep_the_item_order_on_their_new_side_and_their_marks_clear() {
    let mut app = app();
    let at = |app: &DrivenApp<Rebuilt>, label: &str| {
        let node = app.labelled(label).expect(label);
        (node.bounds.x, node.bounds.y, node.state.selected)
    };
    let left_x = at(&app, "One").0;
    // Three goes first, then One: on the right One sits above Three.
    assert!(app.click("Three"));
    assert!(app.click("Move to the right"));
    assert!(app.click("One"));
    assert_eq!(at(&app, "One").2, Some(true));
    assert!(app.click("Move to the right"));
    let (one, three, two) = (at(&app, "One"), at(&app, "Three"), at(&app, "Two"));
    assert!(one.0 > left_x && three.0 > left_x, "both moved right");
    assert_eq!(two.0, left_x, "Two stayed");
    assert!(one.1 < three.1, "One above Three");
    assert_eq!(one.2, Some(false), "a moved item is no longer marked");
}
