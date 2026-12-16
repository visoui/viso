//! Timers and effects from Rust: a sleep a handler spawns writes state when
//! it ends unless its task is cancelled first, and the sleep an effect
//! spawned goes when the effect runs again.

use std::cell::Cell;
use std::time::Duration;

use viso::__test_support::{DrivenApp, drive_accessible};
use viso::prelude::*;
use viso::ui::{Axis, Component, FlexStyle, TaskId};
use viso::widgets::{button, label};

const DELAY: Duration = Duration::from_millis(300);

thread_local! {
    static LATER: Cell<Option<TaskId>> = const { Cell::new(None) };
}

struct Timers;

impl Application for Timers {
    fn new(cx: &mut AppCx) -> Self {
        cx.load_font(&include_bytes!("../../text/tests/fixtures/DejaVuSans-subset.ttf")[..]);
        Timers
    }

    fn build(&mut self, cx: &mut BuildCx<'_>) {
        let shown = cx.state_of(0);
        let armed = cx.state_of(0);
        let fired = cx.state_of(0);
        let status = cx.computed(move |cx| {
            format!(
                "shown={} armed={} fired={}",
                shown.get(cx).unwrap_or_default(),
                armed.get(cx).unwrap_or_default(),
                fired.get(cx).unwrap_or_default(),
            )
        });
        let root = cx.flex(
            FlexStyle {
                axis: Axis::Column,
                ..FlexStyle::default()
            },
            |cx| {
                label("").text_from(status).build(cx);
                button("Later")
                    .on_click(move |ev| {
                        let task = ev.spawn_then(viso::time::sleep(DELAY), move |cx, ()| {
                            shown.update(cx, |n| n + 1);
                        });
                        LATER.with(|later| later.set(Some(task)));
                    })
                    .build(cx);
                button("Never")
                    .on_click(|ev| {
                        if let Some(task) = LATER.with(Cell::take) {
                            ev.cancel_task(task);
                        }
                    })
                    .build(cx);
                button("Arm")
                    .on_click(move |ev| {
                        armed.update(ev, |n| n + 1);
                    })
                    .build(cx);
            },
        );
        // Each arming restarts the countdown: the sleep the last run spawned
        // goes with that run.
        cx.effect(root, move |cx| {
            if armed.get(cx).unwrap_or_default() > 0 {
                cx.spawn_then(viso::time::sleep(DELAY), move |cx, ()| {
                    fired.update(cx, |n| n + 1);
                });
            }
            None
        });
    }
}

fn app() -> DrivenApp<Timers> {
    LATER.with(|later| later.set(None));
    drive_accessible::<Timers>(Duration::from_millis(16))
}

#[test]
fn a_sleep_writes_state_when_it_ends_unless_cancelled() {
    let mut app = app();
    assert!(app.says("shown=0 armed=0 fired=0"));
    assert!(app.click("Later"));
    app.settle(4);
    assert!(app.says("shown=0 armed=0 fired=0"), "not before the delay");
    app.settle(24);
    assert!(app.says("shown=1 armed=0 fired=0"), "the delay passed");

    assert!(app.click("Later"));
    app.settle(4);
    assert!(app.click("Never"));
    app.settle(30);
    assert!(
        app.says("shown=1 armed=0 fired=0"),
        "a cancelled sleep writes nothing"
    );
}

#[test]
fn an_effect_running_again_cancels_the_sleep_it_spawned() {
    let mut app = app();
    assert!(app.click("Arm"));
    app.settle(8);
    assert!(app.click("Arm"));
    app.settle(8);
    assert!(app.says("shown=0 armed=2 fired=0"));
    app.settle(24);
    assert!(
        app.says("shown=0 armed=2 fired=1"),
        "only the last arming's sleep ends"
    );
}
