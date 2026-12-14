//! A keyed `for` of component instances, each with a state of its own: a
//! write to one row's state, a hover moving from row to row and a reorder
//! each reach the rows they change, and leave the others as they were.
#![cfg(feature = "headless")]

use viso::__test_support::{DrivenApp, drive_scripted};
use viso::platform::{Modifiers, PointerButtons, PointerPhase, RawEvent, RawPointer, WindowId};
use viso::prelude::*;
use viso::ui::{NodeId, WindowConfig};

const WIN: WindowId = WindowId(1);
const STEP: std::time::Duration = std::time::Duration::from_millis(16);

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
        let build = viso::view!("fixtures/own_rows.vs");
        let _ = build(cx);
    }
}

fn redraw() -> RawEvent {
    RawEvent::RedrawRequested { window: WIN }
}

fn pointer(x: f64, y: f64, buttons: PointerButtons, phase: PointerPhase) -> RawEvent {
    RawEvent::Pointer(RawPointer::mouse(
        WIN,
        x,
        y,
        buttons,
        Modifiers::default(),
        phase,
    ))
}

fn hover(y: f64) -> Vec<RawEvent> {
    vec![
        pointer(10.0, y, PointerButtons::NONE, PointerPhase::Moved),
        redraw(),
        redraw(),
    ]
}

fn click(y: f64) -> Vec<RawEvent> {
    vec![
        pointer(10.0, y, PointerButtons::NONE, PointerPhase::Moved),
        pointer(10.0, y, PointerButtons::PRIMARY, PointerPhase::Down),
        pointer(10.0, y, PointerButtons::PRIMARY, PointerPhase::Up),
        redraw(),
        redraw(),
    ]
}

/// The y of the middle of row `i` from the top.
fn row_y(i: usize) -> f64 {
    20.0 + 20.0 * i as f64 + 10.0
}

/// The labelled nodes, top to bottom.
fn labelled(app: &DrivenApp<App>) -> Vec<(String, NodeId)> {
    let store = app.store();
    let mut out: Vec<(f32, f32, String, NodeId)> = Vec::new();
    let mut stack = vec![app.root().unwrap()];
    while let Some(id) = stack.pop() {
        if let Some(label) = store.semantics(id).and_then(|s| s.label.clone()) {
            let at = store.world(id);
            out.push((at.y, at.x, label, id));
        }
        stack.extend(store.arena().children(id));
    }
    // A row's `Open` text sits at the row's corner: the row comes first.
    out.sort_by(|a, b| {
        a.0.total_cmp(&b.0)
            .then(a.1.total_cmp(&b.1))
            .then(a.2.starts_with("Open").cmp(&b.2.starts_with("Open")))
    });
    out.into_iter().map(|(_, _, l, id)| (l, id)).collect()
}

fn labels(app: &DrivenApp<App>) -> Vec<String> {
    labelled(app).into_iter().map(|(l, _)| l).collect()
}

fn node(app: &DrivenApp<App>, label: &str) -> NodeId {
    labelled(app)
        .into_iter()
        .find(|(l, _)| l == label)
        .expect(label)
        .1
}

fn start() -> DrivenApp<App> {
    drive_scripted::<App>(vec![redraw(), redraw()], STEP)
}

#[test]
fn a_rows_own_state_changes_that_row_alone() {
    let mut app = start();
    let rows: Vec<String> = (0..6).map(|n| format!("Row {n} false")).collect();
    assert_eq!(labels(&app), rows);
    app.step(click(row_y(2)), 2);
    let mut open = rows.clone();
    open[2] = "Row 2 true".into();
    open.insert(3, "Open 2".into());
    assert_eq!(labels(&app), open, "row 2 opened, its `if` mounted");
    app.step(click(row_y(4)), 2);
    app.step(click(row_y(2)), 2);
    let mut four = rows.clone();
    four[4] = "Row 4 true".into();
    four.insert(5, "Open 4".into());
    assert_eq!(labels(&app), four, "row 2 closed again, row 4 open");
}

#[test]
fn a_hover_moving_from_row_to_row_restyles_both() {
    let mut app = start();
    app.step(hover(row_y(1)), 2);
    let opacity =
        |app: &DrivenApp<App>, n: usize| app.store().opacity(node(app, &format!("Row {n} false")));
    assert_eq!(opacity(&app, 1), 0.5);
    assert_eq!(opacity(&app, 3), 1.0);
    app.step(hover(row_y(3)), 2);
    assert_eq!(opacity(&app, 1), 1.0, "row 1 is left");
    assert_eq!(opacity(&app, 3), 0.5);
    app.step(hover(250.0), 2);
    assert_eq!(opacity(&app, 3), 1.0, "no row is hovered");
}

#[test]
fn reordered_rows_keep_their_states_and_their_order() {
    let mut app = start();
    app.step(click(row_y(1)), 2);
    let one = node(&app, "Row 1 true");
    app.step(click(10.0), 2);
    let flipped: Vec<String> = labels(&app);
    assert_eq!(
        flipped,
        [
            "Row 5 false",
            "Row 4 false",
            "Row 3 false",
            "Row 2 false",
            "Row 1 true",
            "Open 1",
            "Row 0 false"
        ]
    );
    assert_eq!(node(&app, "Row 1 true"), one, "row 1 kept its node");
    app.step(click(row_y(0)), 2);
    assert_eq!(
        labels(&app)[..2],
        ["Row 5 true", "Open 5"],
        "the row now first takes the click"
    );
    app.step(click(10.0), 2);
    let back = labels(&app);
    assert_eq!(back[1..3], ["Row 1 true", "Open 1"]);
    assert_eq!(back[back.len() - 2..], ["Row 5 true", "Open 5"]);
}
