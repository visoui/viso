//! A `VirtualList` of rows that are components with state of their own: a
//! row's state follows its key when the items reorder, a row scrolled out
//! and recycled drops its state, and the tasks its effects started end with
//! it.
#![cfg(feature = "headless")]

use viso::__test_support::{DrivenApp, drive_scripted};
use viso::platform::{
    Modifiers, PointerButtons, PointerPhase, RawEvent, RawPointer, RawScroll, ScrollPhase, WindowId,
};
use viso::prelude::*;
use viso::ui::WindowConfig;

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
        viso::view!("fixtures/tally_rows.vs")(cx);
    }
}

fn redraw() -> RawEvent {
    RawEvent::RedrawRequested { window: WIN }
}

fn click(x: f64, y: f64) -> Vec<RawEvent> {
    let at = |buttons, phase| {
        RawEvent::Pointer(RawPointer::mouse(
            WIN,
            x,
            y,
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

fn wheel(dy: f64) -> Vec<RawEvent> {
    vec![
        RawEvent::Scroll(RawScroll {
            window: WIN,
            x: 150.0,
            y: 150.0,
            delta_x: 0.0,
            delta_y: dy,
            modifiers: Modifiers::default(),
            phase: ScrollPhase::None,
        }),
        redraw(),
        redraw(),
    ]
}

/// The labels of the rows showing, top to bottom.
fn rows(app: &DrivenApp<App>) -> Vec<String> {
    let store = app.store();
    let mut out: Vec<(f32, String)> = Vec::new();
    let mut stack = vec![app.root().unwrap()];
    while let Some(id) = stack.pop() {
        if let Some(label) = store
            .semantics(id)
            .and_then(|s| s.label.clone())
            .filter(|l| l.starts_with("Row "))
        {
            out.push((store.world(id).y, label));
        }
        stack.extend(store.arena().children(id));
    }
    out.sort_by(|a, b| a.0.total_cmp(&b.0));
    out.into_iter().map(|(_, l)| l).collect()
}

/// The app with the hundred items mounted.
fn app() -> DrivenApp<App> {
    let mut app = drive_scripted::<App>(vec![redraw(), redraw(), redraw()], STEP);
    app.step(click(30.0, 10.0), 2);
    app
}

#[test]
fn a_rows_state_follows_its_key_when_the_items_reorder() {
    // Ten items, all on screen, so none is recycled as they move.
    let mut app = drive_scripted::<App>(vec![redraw(), redraw(), redraw()], STEP);
    app.step(click(50.0, 10.0), 2);
    assert_eq!(rows(&app).len(), 10);
    // Row 1 sits below row 0, under the buttons.
    app.step(click(150.0, 50.0), 2);
    assert_eq!(rows(&app)[1], "Row 1 1");
    app.step(click(10.0, 10.0), 2);
    let shown = rows(&app);
    assert_eq!(shown[0], "Row 9 0", "reversed");
    assert_eq!(shown[8], "Row 1 1", "row 1 keeps its taps at its new place");
    assert_eq!(
        shown[1], "Row 8 0",
        "row 8 holds no taps of the row it replaced"
    );
}

#[test]
fn a_recycled_row_drops_its_state_and_its_tasks() {
    let mut app = app();
    let mounted = rows(&app).len();
    assert_eq!(
        app.store().task_count(),
        mounted,
        "each mounted row's effect started its task"
    );
    app.step(click(150.0, 50.0), 2);
    assert_eq!(rows(&app)[1], "Row 1 1");
    app.step(wheel(10_000.0), 2);
    assert!(
        rows(&app).iter().all(|row| !row.starts_with("Row 1 ")),
        "scrolled out"
    );
    assert_eq!(
        app.store().task_count(),
        rows(&app).len(),
        "the tasks of the rows recycled ended with them"
    );
    app.step(wheel(-10_000.0), 2);
    assert_eq!(rows(&app)[1], "Row 1 0", "a recycled row starts over");
}
