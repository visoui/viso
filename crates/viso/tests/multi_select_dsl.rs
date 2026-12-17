//! A view's `MultiSelect`: the framework builds its field and its list of
//! check boxes inside it, the field naming what is checked, counting it past
//! `summary_after`, or showing the placeholder; a press opens the list and a
//! press on an option flips it with the list kept open, writing the bound
//! state back and running `changed`; the keys open the list, move in it and
//! flip; a choice from outside shows without a report.
#![cfg(feature = "headless")]

use std::time::Duration;

use viso::__test_support::{DrivenApp, drive_scripted};
use viso::platform::{
    KeyCode as Key, Modifiers as RawModifiers, PointerButtons as RawButtons,
    PointerPhase as RawPhase, RawEvent, RawKey, RawPointer, WindowId,
};
use viso::prelude::*;
use viso::ui::{NodeId, NodeStore, Role, WindowConfig};

const STEP: Duration = Duration::from_millis(16);
const WIN: WindowId = WindowId(1);

viso::component! {
    Picker {
        state colors: List<U32> = [];
        state picks = 0;
        view {
            Column {
                width: 600dp;
                height: 500dp;
                padding: 20dp;
                gap: 20dp;
                MultiSelect {
                    label: "Colors";
                    placeholder: "None yet";
                    options: ["Red", "Green", "Blue", "Gold"];
                    summary_after: 2;
                    bind chosen <=> colors;
                    on changed(e) { picks += 1; }
                }
                Row {
                    gap: 10dp;
                    Text { width: 20dp; height: 20dp; visible: colors.contains(0); }
                    Text { width: 20dp; height: 20dp; visible: colors.contains(2); }
                    Text { width: 20dp; height: 20dp; visible: picks > 0; }
                    Text { width: 20dp; height: 20dp; on click { colors = [1]; } }
                }
            }
        }
    }
}

struct PickerApp;

impl Application for PickerApp {
    fn new(cx: &mut AppCx) -> Self {
        cx.load_font(&include_bytes!("../../text/tests/fixtures/DejaVuSans-subset.ttf")[..]);
        PickerApp
    }

    fn window_config(&self) -> WindowConfig {
        WindowConfig {
            caption: false,
            ..Default::default()
        }
    }

    fn build(&mut self, cx: &mut BuildCx<'_>) {
        Picker::build(cx);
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

fn run(steps: &[Vec<RawEvent>]) -> DrivenApp<PickerApp> {
    let mut script = vec![redraw(), redraw()];
    for step in steps {
        script.extend(step.iter().cloned());
    }
    script.push(redraw());
    drive_scripted::<PickerApp>(script, STEP)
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

fn find(app: &DrivenApp<PickerApp>, role: Option<Role>, label: &str) -> Option<NodeId> {
    named(app.store(), app.root().unwrap(), role, label)
}

fn middle(app: &DrivenApp<PickerApp>, role: Option<Role>, label: &str) -> (f32, f32) {
    let node = find(app, role, label).unwrap_or_else(|| panic!("nothing shows `{label}`"));
    let r = app.store().world(node);
    (r.x + r.w * 0.5, r.y + r.h * 0.5)
}

/// What the field shows.
fn shown(app: &DrivenApp<PickerApp>) -> Option<String> {
    let field = find(app, Some(Role::ComboBox), "Colors")?;
    fn label(store: &NodeStore, id: NodeId) -> Option<String> {
        if let Some(s) = store.semantics(id).filter(|s| s.role == Role::Label) {
            return s.label.clone();
        }
        let kids: Vec<NodeId> = store.arena().children(id).collect();
        kids.into_iter().find_map(|kid| label(store, kid))
    }
    label(app.store(), field)
}

/// Whether mark `which` of the row of marks shows.
fn marked(app: &DrivenApp<PickerApp>, which: usize) -> bool {
    let store = app.store();
    let column = app.root().unwrap();
    let row = store.arena().children(column).nth(1).unwrap();
    !store.hidden(store.arena().children(row).nth(which).unwrap())
}

fn mark_at(app: &DrivenApp<PickerApp>, which: usize) -> (f32, f32) {
    let store = app.store();
    let column = app.root().unwrap();
    let row = store.arena().children(column).nth(1).unwrap();
    let r = store.world(store.arena().children(row).nth(which).unwrap());
    (r.x + r.w * 0.5, r.y + r.h * 0.5)
}

const BOX: Option<Role> = Some(Role::CheckBox);

/// Whether the check box `label` shows checked.
fn checked(app: &DrivenApp<PickerApp>, label: &str) -> bool {
    let node = find(app, BOX, label).unwrap_or_else(|| panic!("no `{label}`"));
    app.store()
        .semantic_state(node)
        .and_then(|s| s.checked)
        .unwrap_or(false)
}

#[test]
fn a_press_flips_an_option_and_keeps_the_list_open() {
    let app = run(&[]);
    assert_eq!(shown(&app).as_deref(), Some("None yet"));
    assert!(find(&app, BOX, "Green").is_none(), "closed");
    let field = middle(&app, Some(Role::ComboBox), "Colors");
    let open = run(&[click(field)]);
    assert!(find(&open, BOX, "Green").is_some(), "a press opens it");
    assert!(!checked(&open, "Red"));
    let (red, blue) = (middle(&open, BOX, "Red"), middle(&open, BOX, "Blue"));
    let app = run(&[click(field), click(red)]);
    assert!(find(&app, BOX, "Green").is_some(), "still open");
    assert!(checked(&app, "Red"));
    assert_eq!(shown(&app).as_deref(), Some("Red"));
    assert!(marked(&app, 0) && !marked(&app, 1), "written back");
    assert!(marked(&app, 2), "reported");
    let app = run(&[click(field), click(red), click(blue)]);
    assert_eq!(shown(&app).as_deref(), Some("Red, Blue"));
    assert!(marked(&app, 0) && marked(&app, 1));
    let app = run(&[click(field), click(red), click(blue), click(red)]);
    assert_eq!(
        shown(&app).as_deref(),
        Some("Blue"),
        "a second press clears it"
    );
    assert!(!marked(&app, 0) && marked(&app, 1));
    let app = run(&[click(field), click(red), click((560.0, 450.0))]);
    assert!(
        find(&app, BOX, "Green").is_none(),
        "a press outside closes it"
    );
    assert_eq!(shown(&app).as_deref(), Some("Red"));
}

#[test]
fn the_keys_open_the_list_move_in_it_and_flip() {
    let app = run(&[]);
    let field = middle(&app, Some(Role::ComboBox), "Colors");
    // A press opens it; Escape closes it, the focus back on the field, and
    // Down opens it again on Red.
    let app = run(&[
        click(field),
        key(Key::Escape),
        key(Key::Down),
        key(Key::Space),
        key(Key::Down),
        key(Key::Enter),
        key(Key::Down),
        key(Key::Space),
    ]);
    assert!(find(&app, BOX, "Green").is_some(), "open");
    assert!(checked(&app, "Red") && checked(&app, "Green") && checked(&app, "Blue"));
    assert_eq!(shown(&app).as_deref(), Some("3 chosen"), "counted past two");
    let app = run(&[
        click(field),
        key(Key::Escape),
        key(Key::Down),
        key(Key::End),
        key(Key::Space),
        key(Key::Escape),
    ]);
    assert!(find(&app, BOX, "Green").is_none(), "Escape closes it");
    assert_eq!(shown(&app).as_deref(), Some("Gold"));
}

#[test]
fn a_choice_from_outside_shows_without_a_report() {
    let app = run(&[]);
    let write = mark_at(&app, 3);
    let field = middle(&app, Some(Role::ComboBox), "Colors");
    let app = run(&[click(write), click(field)]);
    assert_eq!(shown(&app).as_deref(), Some("Green"));
    assert!(checked(&app, "Green") && !checked(&app, "Red"));
    assert!(
        !marked(&app, 2),
        "a write from outside is not a user's choice"
    );
}
