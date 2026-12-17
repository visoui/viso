//! A view's `RangeCalendar` and `DateRangePicker`: the framework builds
//! their parts inside them; a range picked writes the bound `DateRange`
//! back and runs the node's event, and a range written from outside shows
//! without a report.
#![cfg(feature = "headless")]

use std::time::Duration;

use viso::__test_support::{DrivenApp, drive_scripted};
use viso::platform::{
    Modifiers as RawModifiers, PointerButtons as RawButtons, PointerPhase as RawPhase, RawEvent,
    RawPointer, WindowId,
};
use viso::prelude::*;
use viso::ui::{NodeId, NodeStore, Role, WindowConfig};

const STEP: Duration = Duration::from_millis(16);
const WIN: WindowId = WindowId(1);

viso::component! {
    Ranges {
        state stay: Option<DateRange> = Some(DateRange {
            start: Date { year: 2026, month: 11, day: 2 },
            end: Date { year: 2026, month: 11, day: 3 },
        });
        state trip: Option<DateRange> = Some(DateRange {
            start: Date { year: 2026, month: 11, day: 12 },
            end: Date { year: 2026, month: 11, day: 18 },
        });
        state picks = 0;
        view {
            Column {
                width: 1000dp;
                height: 900dp;
                padding: 20dp;
                gap: 16dp;
                Row {
                    gap: 10dp;
                    Text {
                        width: 20dp; height: 20dp;
                        visible: stay == Some(DateRange {
                            start: Date { year: 2026, month: 11, day: 10 },
                            end: Date { year: 2026, month: 11, day: 14 },
                        });
                    }
                    Text { width: 20dp; height: 20dp; visible: picks > 0; }
                    Text {
                        width: 20dp; height: 20dp;
                        visible: trip == Some(DateRange {
                            start: Date { year: 2026, month: 11, day: 20 },
                            end: Date { year: 2026, month: 11, day: 22 },
                        });
                    }
                    Text {
                        width: 20dp; height: 20dp;
                        on click {
                            stay = Some(DateRange {
                                start: Date { year: 2026, month: 12, day: 1 },
                                end: Date { year: 2026, month: 12, day: 3 },
                            });
                        }
                    }
                }
                Row {
                    gap: 24dp;
                    RangeCalendar {
                        label: "Stay";
                        min_days: 2;
                        max_days: 7;
                        bind value <=> stay;
                        on changed(e) { picks += 1; }
                    }
                    DateRangePicker { width: 300dp; label: "Trip"; bind value <=> trip; }
                }
            }
        }
    }
}

struct RangesApp;

impl Application for RangesApp {
    fn new(cx: &mut AppCx) -> Self {
        cx.load_font(&include_bytes!("../../text/tests/fixtures/DejaVuSans-subset.ttf")[..]);
        RangesApp
    }

    fn window_config(&self) -> WindowConfig {
        WindowConfig {
            caption: false,
            ..Default::default()
        }
    }

    fn build(&mut self, cx: &mut BuildCx<'_>) {
        Ranges::build(cx);
    }
}

fn redraw() -> RawEvent {
    RawEvent::RedrawRequested { window: WIN }
}

fn mouse(at: (f32, f32), buttons: RawButtons, phase: RawPhase) -> Vec<RawEvent> {
    vec![
        RawEvent::Pointer(RawPointer::mouse(
            WIN,
            f64::from(at.0),
            f64::from(at.1),
            buttons,
            RawModifiers::default(),
            phase,
        )),
        redraw(),
    ]
}

fn click(at: (f32, f32)) -> Vec<RawEvent> {
    let mut out = mouse(at, RawButtons::NONE, RawPhase::Moved);
    out.extend(mouse(at, RawButtons::PRIMARY, RawPhase::Down));
    out.extend(mouse(at, RawButtons::PRIMARY, RawPhase::Up));
    out.push(redraw());
    out
}

fn run(steps: &[Vec<RawEvent>]) -> DrivenApp<RangesApp> {
    let mut script = vec![redraw(), redraw()];
    for step in steps {
        script.extend(step.iter().cloned());
    }
    script.push(redraw());
    drive_scripted::<RangesApp>(script, STEP)
}

/// The shown node under `id` whose label is `label`, with `role` if given.
fn named(store: &NodeStore, id: NodeId, role: Option<Role>, label: &str) -> Option<NodeId> {
    if store.hidden(id) {
        return None;
    }
    if store.semantics(id).is_some_and(|s| {
        s.label.as_deref() == Some(label) && role.is_none_or(|role| s.role == role)
    }) {
        return Some(id);
    }
    let kids: Vec<NodeId> = store.arena().children(id).collect();
    kids.into_iter()
        .find_map(|kid| named(store, kid, role, label))
}

fn find(app: &DrivenApp<RangesApp>, role: Option<Role>, label: &str) -> NodeId {
    named(app.store(), app.root().unwrap(), role, label)
        .unwrap_or_else(|| panic!("nothing shows `{label}`"))
}

fn middle_of(app: &DrivenApp<RangesApp>, node: NodeId) -> (f32, f32) {
    let r = app.store().world(node);
    (r.x + r.w * 0.5, r.y + r.h * 0.5)
}

fn middle(app: &DrivenApp<RangesApp>, role: Option<Role>, label: &str) -> (f32, f32) {
    middle_of(app, find(app, role, label))
}

/// Whether mark `which` of the row of marks shows.
fn marked(app: &DrivenApp<RangesApp>, which: usize) -> bool {
    let store = app.store();
    let column = app.root().unwrap();
    let row = store.arena().children(column).next().unwrap();
    !store.hidden(store.arena().children(row).nth(which).unwrap())
}

fn mark_at(app: &DrivenApp<RangesApp>, which: usize) -> (f32, f32) {
    let store = app.store();
    let column = app.root().unwrap();
    let row = store.arena().children(column).next().unwrap();
    middle_of(app, store.arena().children(row).nth(which).unwrap())
}

/// The month a calendar under `id` shows: its table's name.
fn month(app: &DrivenApp<RangesApp>, label: &str) -> String {
    fn table(store: &NodeStore, id: NodeId) -> Option<NodeId> {
        if store.semantics(id).is_some_and(|s| s.role == Role::Table) {
            return Some(id);
        }
        let kids: Vec<NodeId> = store.arena().children(id).collect();
        kids.into_iter().find_map(|kid| table(store, kid))
    }
    let store = app.store();
    let group = find(app, Some(Role::Group), label);
    let table = table(store, group).expect("its month");
    store
        .semantics(table)
        .and_then(|s| s.label.clone())
        .unwrap()
}

#[test]
fn two_presses_pick_a_range_and_one_from_outside_turns_the_month() {
    let app = run(&[]);
    assert_eq!(month(&app, "Stay"), "November 2026");
    let calendar = find(&app, Some(Role::Group), "Stay");
    let day = |app: &DrivenApp<RangesApp>, label: &str| {
        middle_of(
            app,
            named(app.store(), calendar, Some(Role::Cell), label).unwrap(),
        )
    };
    let ten = day(&app, "Tuesday, November 10, 2026");
    let fourteen = day(&app, "Saturday, November 14, 2026");
    let write = mark_at(&app, 3);
    let app = run(&[click(ten)]);
    assert!(!marked(&app, 1), "one press only starts it");
    let app = run(&[click(ten), click(fourteen)]);
    assert!(marked(&app, 0), "written back");
    assert!(marked(&app, 1), "reported");
    let app = run(&[click(write)]);
    assert_eq!(month(&app, "Stay"), "December 2026");
    assert!(!marked(&app, 1), "a write from outside is not a pick");
}

#[test]
fn the_picker_names_its_range_and_picks_another_in_its_panel() {
    let app = run(&[]);
    let field = find(&app, Some(Role::ComboBox), "Trip");
    assert_eq!(
        app.store().semantics(field).unwrap().value.as_deref(),
        Some("Thursday, November 12, 2026 to Wednesday, November 18, 2026")
    );
    let open = click(middle(&app, Some(Role::ComboBox), "Trip"));
    let app = run(std::slice::from_ref(&open));
    let panel = find(&app, Some(Role::Dialog), "Trip");
    let day = |label: &str| {
        middle_of(
            &app,
            named(app.store(), panel, Some(Role::Cell), label).unwrap(),
        )
    };
    let (twenty, twenty_two) = (
        day("Friday, November 20, 2026"),
        day("Sunday, November 22, 2026"),
    );
    let app = run(&[open, click(twenty), click(twenty_two)]);
    assert!(marked(&app, 2), "written back");
    assert!(app.store().hidden(panel), "a range picked closes the panel");
}
