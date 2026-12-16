//! Rust state end to end: a text cell, a computed reading it, and a label
//! shown from the computed follow a handler's write in the same frame,
//! without the app writing a hook.

use std::time::Duration;

use viso::__test_support::{DrivenApp, drive_accessible};
use viso::prelude::*;
use viso::ui::{Axis, Component, FlexStyle, State};
use viso::widgets::{button, label};

struct Greeter;

impl Application for Greeter {
    fn new(cx: &mut AppCx) -> Self {
        cx.load_font(&include_bytes!("../../text/tests/fixtures/DejaVuSans-subset.ttf")[..]);
        Greeter
    }

    fn build(&mut self, cx: &mut BuildCx<'_>) {
        let name: State<String> = cx.state_of(String::from("Ada"));
        let count = cx.state_of(0);
        let greeting = cx.computed(move |cx| {
            let name = name.get(cx).unwrap_or_default();
            match count.get(cx).unwrap_or(0) {
                0 => format!("Hello, {name}"),
                n => format!("Hello, {name} ({n})"),
            }
        });
        cx.flex(
            FlexStyle {
                axis: Axis::Column,
                ..FlexStyle::default()
            },
            |cx| {
                label("").text_from(greeting).build(cx);
                label("").text_from(name).selectable().build(cx);
                button("Rename")
                    .on_click(move |ev| {
                        name.set(ev, String::from("Grace"));
                        count.update(ev, |n| n + 1);
                    })
                    .build(cx);
            },
        );
    }
}

fn app() -> DrivenApp<Greeter> {
    drive_accessible::<Greeter>(Duration::from_millis(16))
}

#[test]
fn a_label_shown_from_a_computed_follows_the_cells_it_reads() {
    let mut app = app();
    assert!(app.says("Hello, Ada"));
    assert!(app.click("Rename"));
    assert!(app.says("Hello, Grace (1)"), "{:?}", app.published());
    assert!(!app.says("Hello, Ada"));
    assert!(app.says("Grace"), "a selectable label follows too");
    assert!(app.click("Rename"));
    assert!(app.says("Hello, Grace (2)"));
}
