//! A `VirtualList`'s items changing: a row put in at the start or taken out
//! of the middle keeps every other row as it was, a key reading something
//! besides its item keys every item again, and two items sharing a key
//! leave the list as it was.
#![cfg(feature = "headless")]

use viso::__test_support::{DrivenApp, drive_scripted};
use viso::platform::{Modifiers, PointerButtons, PointerPhase, RawEvent, RawPointer, WindowId};
use viso::prelude::*;
use viso::ui::{NodeId, WindowConfig};

const WIN: WindowId = WindowId(1);
const STEP: std::time::Duration = std::time::Duration::from_millis(16);

viso::component! {
    Items {
        state all: List<I64> = [0, 1, 2, 3, 4, 5, 6, 7, 8, 9];
        state times = 1;
        view {
            Column {
                width: 300dp;
                height: 300dp;
                Row {
                    width: 300dp;
                    height: 20dp;
                    Text { width: 20dp; height: 20dp; on click {
                        let mut out: List<I64> = [-1];
                        for v in all { out.push(v); }
                        all = out;
                    } }
                    Text { width: 20dp; height: 20dp; on click {
                        let mut out: List<I64> = [];
                        for v in all { if v != 2 { out.push(v); } }
                        all = out;
                    } }
                    Text { width: 20dp; height: 20dp; on click { times = 3 - times; } }
                    Text { width: 20dp; height: 20dp; on click { all.push(5); } }
                }
                VirtualList {
                    width: 300dp;
                    height: 280dp;
                    estimated_extent: 20dp;
                    for i in all key i * times {
                        Row {
                            width: fill;
                            height: 20dp;
                            semantics.label: "Row {i}";
                        }
                    }
                }
            }
        }
    }
}

struct App;

impl Application for App {
    fn new(_cx: &mut AppCx) -> Self {
        App
    }

    fn window_config(&self) -> WindowConfig {
        WindowConfig {
            caption: false,
            size: (300.0, 300.0),
            ..Default::default()
        }
    }

    fn build(&mut self, cx: &mut BuildCx<'_>) {
        let _ = Items::build(cx);
    }
}

fn redraw() -> RawEvent {
    RawEvent::RedrawRequested { window: WIN }
}

fn click(x: f64) -> Vec<RawEvent> {
    let at = |buttons, phase| {
        RawEvent::Pointer(RawPointer::mouse(
            WIN,
            x,
            10.0,
            buttons,
            Modifiers::default(),
            phase,
        ))
    };
    vec![
        at(PointerButtons::NONE, PointerPhase::Moved),
        at(PointerButtons::PRIMARY, PointerPhase::Down),
        at(PointerButtons::PRIMARY, PointerPhase::Up),
        redraw(),
        redraw(),
        redraw(),
    ]
}

/// The rows showing, top to bottom: each one's label and node.
fn rows(app: &DrivenApp<App>) -> Vec<(String, NodeId)> {
    let store = app.store();
    let mut out: Vec<(f32, String, NodeId)> = Vec::new();
    let mut stack = vec![app.root().unwrap()];
    while let Some(id) = stack.pop() {
        if let Some(label) = store
            .semantics(id)
            .and_then(|s| s.label.clone())
            .filter(|l| l.starts_with("Row "))
        {
            out.push((store.world(id).y, label, id));
        }
        stack.extend(store.arena().children(id));
    }
    out.sort_by(|a, b| a.0.total_cmp(&b.0));
    out.into_iter().map(|(_, l, id)| (l, id)).collect()
}

fn labels(rows: &[(String, NodeId)]) -> Vec<&str> {
    rows.iter().map(|(l, _)| l.as_str()).collect()
}

fn node(rows: &[(String, NodeId)], label: &str) -> NodeId {
    rows.iter().find(|(l, _)| l == label).expect(label).1
}

fn run(steps: &[Vec<RawEvent>]) -> DrivenApp<App> {
    let mut app = drive_scripted::<App>(vec![redraw(), redraw(), redraw()], STEP);
    for step in steps {
        app.step(step.iter().cloned(), 2);
    }
    app
}

#[test]
fn a_row_put_in_or_taken_out_keeps_the_others() {
    let mut app = run(&[]);
    let before = rows(&app);
    assert_eq!(labels(&before)[..3], ["Row 0", "Row 1", "Row 2"]);
    app.step(click(10.0), 2);
    let after = rows(&app);
    assert_eq!(labels(&after)[..4], ["Row -1", "Row 0", "Row 1", "Row 2"]);
    for label in ["Row 0", "Row 5", "Row 9"] {
        assert_eq!(node(&before, label), node(&after, label), "{label} kept");
    }
    let y = |rows: &[(String, NodeId)], label| app.store().world(node(rows, label)).y;
    assert_eq!(y(&after, "Row 0") - y(&after, "Row -1"), 20.0);
    app.step(click(30.0), 2);
    let gone = rows(&app);
    assert_eq!(
        labels(&gone)[..4],
        ["Row -1", "Row 0", "Row 1", "Row 3"],
        "row 2 taken out"
    );
    assert_eq!(node(&after, "Row 3"), node(&gone, "Row 3"));
}

#[test]
fn a_key_reading_more_than_its_item_keys_every_item_again() {
    let mut app = run(&[]);
    let before = rows(&app);
    app.step(click(50.0), 2);
    let after = rows(&app);
    assert_eq!(labels(&after), labels(&before));
    assert_ne!(
        node(&before, "Row 1"),
        node(&after, "Row 1"),
        "a new key builds the row again"
    );
}

#[test]
fn two_items_sharing_a_key_leave_the_list_as_it_was() {
    let mut app = run(&[]);
    let before = rows(&app);
    app.step(click(70.0), 2);
    let after = rows(&app);
    assert_eq!(labels(&after), labels(&before));
    assert_eq!(node(&before, "Row 4"), node(&after, "Row 4"));
}
