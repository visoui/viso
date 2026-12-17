//! A view's `Calendar`, `DatePicker`, `TimePicker` and `WheelPicker`: the
//! framework builds their parts inside them; a pick writes the bound date,
//! time or index back and runs the node's event, and a value written from
//! outside shows without a report.
#![cfg(feature = "headless")]

use std::time::Duration;

use viso::__test_support::{DrivenApp, drive_scripted};
use viso::platform::{
    KeyCode as Key, Modifiers as RawModifiers, PointerButtons as RawButtons,
    PointerPhase as RawPhase, RawEvent, RawKey, RawPointer, RawText, WindowId,
};
use viso::prelude::*;
use viso::ui::{NodeId, NodeStore, Role, WindowConfig};

const STEP: Duration = Duration::from_millis(16);
const WIN: WindowId = WindowId(1);

viso::component! {
    Dates {
        state day: Option<Date> = Some(Date { year: 2026, month: 11, day: 12 });
        state due: Option<Date> = None;
        state at: Option<Time> = Some(Time { hour: 9, minute: 30 });
        state size: U32 = 2;
        state picks = 0;
        view {
            Column {
                width: 1000dp;
                height: 900dp;
                padding: 20dp;
                gap: 16dp;
                Row {
                    gap: 10dp;
                    Text { width: 20dp; height: 20dp; visible: day == Some(Date { year: 2026, month: 11, day: 20 }); }
                    Text { width: 20dp; height: 20dp; visible: picks > 0; }
                    Text { width: 20dp; height: 20dp; visible: due != None; }
                    Text { width: 20dp; height: 20dp; visible: size == 3; }
                    Text { width: 20dp; height: 20dp; on click { day = Some(Date { year: 2026, month: 12, day: 25 }); } }
                    Text { width: 20dp; height: 20dp; visible: at == Some(Time { hour: 10, minute: 30 }); }
                }
                Row {
                    gap: 24dp;
                    Calendar {
                        label: "Day";
                        bind value <=> day;
                        on changed(e) { picks += 1; }
                    }
                    Column {
                        gap: 16dp;
                        DatePicker { label: "Due"; placeholder: "Due date"; bind value <=> due; }
                        TimePicker { label: "Alarm"; bind value <=> at; }
                        WheelPicker {
                            label: "Size";
                            options: ["XS", "S", "M", "L", "XL"];
                            bind selected <=> size;
                        }
                    }
                }
            }
        }
    }
}

struct DatesApp;

impl Application for DatesApp {
    fn new(cx: &mut AppCx) -> Self {
        cx.load_font(&include_bytes!("../../text/tests/fixtures/DejaVuSans-subset.ttf")[..]);
        DatesApp
    }

    fn window_config(&self) -> WindowConfig {
        WindowConfig {
            caption: false,
            ..Default::default()
        }
    }

    fn build(&mut self, cx: &mut BuildCx<'_>) {
        Dates::build(cx);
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
    out.extend(mouse(at, RawButtons::NONE, RawPhase::Up));
    out.push(redraw());
    out
}

fn typed(text: &str) -> Vec<RawEvent> {
    vec![
        RawEvent::Text(RawText {
            window: WIN,
            text: text.to_owned(),
        }),
        redraw(),
        redraw(),
    ]
}

fn key(code: Key) -> Vec<RawEvent> {
    let raw = |pressed| {
        RawEvent::Key(RawKey {
            window: WIN,
            code,
            logical: code.us_char(),
            pressed,
            repeat: false,
            modifiers: RawModifiers::default(),
        })
    };
    vec![raw(true), raw(false), redraw(), redraw()]
}

/// Frames for the motion a step starts to settle.
fn settle() -> Vec<RawEvent> {
    vec![redraw(); 60]
}

fn run(steps: &[Vec<RawEvent>]) -> DrivenApp<DatesApp> {
    let mut script = vec![redraw(), redraw()];
    for step in steps {
        script.extend(step.iter().cloned());
    }
    script.push(redraw());
    drive_scripted::<DatesApp>(script, STEP)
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

fn find(app: &DrivenApp<DatesApp>, role: Option<Role>, label: &str) -> Option<NodeId> {
    named(app.store(), app.root().unwrap(), role, label)
}

fn middle(app: &DrivenApp<DatesApp>, role: Option<Role>, label: &str) -> (f32, f32) {
    let node = find(app, role, label).unwrap_or_else(|| panic!("nothing shows `{label}`"));
    let r = app.store().world(node);
    (r.x + r.w * 0.5, r.y + r.h * 0.5)
}

/// Whether mark `which` of the row of marks shows.
fn marked(app: &DrivenApp<DatesApp>, which: usize) -> bool {
    let store = app.store();
    let column = app.root().unwrap();
    let row = store.arena().children(column).next().unwrap();
    !store.hidden(store.arena().children(row).nth(which).unwrap())
}

fn mark_at(app: &DrivenApp<DatesApp>, which: usize) -> (f32, f32) {
    let store = app.store();
    let column = app.root().unwrap();
    let row = store.arena().children(column).next().unwrap();
    let r = store.world(store.arena().children(row).nth(which).unwrap());
    (r.x + r.w * 0.5, r.y + r.h * 0.5)
}

fn label(app: &DrivenApp<DatesApp>, id: NodeId) -> String {
    app.store()
        .semantics(id)
        .and_then(|s| s.label.clone())
        .unwrap_or_default()
}

/// The month the calendar shows: its table's name.
fn month(app: &DrivenApp<DatesApp>) -> String {
    let store = app.store();
    fn table(store: &NodeStore, id: NodeId) -> Option<NodeId> {
        if store.semantics(id).is_some_and(|s| s.role == Role::Table) {
            return Some(id);
        }
        let kids: Vec<NodeId> = store.arena().children(id).collect();
        kids.into_iter().find_map(|kid| table(store, kid))
    }
    let group = find(app, Some(Role::Group), "Day").expect("the calendar");
    let table = table(store, group).expect("its month");
    label(app, table)
}

#[test]
fn a_press_on_a_day_picks_it_and_a_date_from_outside_turns_the_month() {
    let app = run(&[]);
    assert_eq!(month(&app), "November 2026");
    let day = middle(&app, None, "Friday, November 20, 2026");
    // The marks before it show only while they hold, so it is found before.
    let write = mark_at(&app, 4);
    let app = run(&[click(day)]);
    assert!(marked(&app, 0), "written back");
    assert!(marked(&app, 1), "reported");
    let app = run(&[click(write)]);
    assert_eq!(month(&app), "December 2026");
    assert!(!marked(&app, 1), "a write from outside is not a pick");
}

#[test]
fn the_date_picker_opens_its_calendar_and_enter_picks() {
    let app = run(&[]);
    let field = middle(&app, Some(Role::ComboBox), "Due");
    let open = run(&[click(field)]);
    assert!(
        find(&open, Some(Role::Dialog), "Due").is_some(),
        "the calendar opens"
    );
    let app = run(&[click(field), key(Key::Enter)]);
    assert!(
        find(&app, Some(Role::Dialog), "Due").is_none(),
        "a pick closes it"
    );
    assert!(marked(&app, 2), "written back");
}

#[test]
fn the_time_pickers_hour_steps_with_up() {
    let app = run(&[]);
    let hour = middle(&app, Some(Role::SpinButton), "Hours");
    let app = run(&[click(hour), key(Key::Up)]);
    assert!(marked(&app, 5), "10:30 written back");
}

#[test]
fn a_press_on_a_wheels_option_rests_it_in_the_band() {
    let app = run(&[]);
    let wheel = find(&app, Some(Role::Slider), "Size").expect("the wheel");
    let r = app.store().world(wheel);
    // Five rows of 32: M rests in the middle, L below it.
    let below = (r.x + r.w * 0.5, r.y + 32.0 * 3.5);
    let app = run(&[click(below), settle()]);
    assert!(marked(&app, 3), "L chosen and written back");
    let state = app.store().semantic_state(wheel).unwrap();
    assert_eq!(state.value, Some(3.0));
}
