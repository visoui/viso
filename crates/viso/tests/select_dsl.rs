//! A view's `Select`: the framework builds its field and list inside it,
//! showing the placeholder until an option is chosen; a press opens the
//! list and a press on an option chooses it, writing the bound state back
//! and running `selected_changed`; the keys open the list and choose in it;
//! a choice from outside shows, and new options build it again.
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
    Chooser {
        state fruit: Option<U32> = Option::None;
        state picks = 0;
        state more = false;
        view {
            Column {
                width: 600dp;
                height: 500dp;
                padding: 20dp;
                gap: 20dp;
                Select {
                    label: "Fruit";
                    placeholder: "Pick one";
                    options: if more { ["Apple", "Pear", "Plum", "Quince"] } else { ["Apple", "Pear", "Plum"] };
                    bind selected <=> fruit;
                    on selected_changed(e) { picks += 1; }
                }
                Row {
                    gap: 10dp;
                    Text { width: 20dp; height: 20dp; visible: fruit == Option::Some(1); }
                    Text { width: 20dp; height: 20dp; visible: fruit == Option::Some(2); }
                    Text { width: 20dp; height: 20dp; visible: picks > 0; }
                    Text { width: 20dp; height: 20dp; on click { fruit = Option::Some(2); } }
                    Text { width: 20dp; height: 20dp; on click { more = true; } }
                }
            }
        }
    }
}

struct ChooserApp;

impl Application for ChooserApp {
    fn new(cx: &mut AppCx) -> Self {
        cx.load_font(&include_bytes!("../../text/tests/fixtures/DejaVuSans-subset.ttf")[..]);
        ChooserApp
    }

    fn window_config(&self) -> WindowConfig {
        WindowConfig {
            caption: false,
            ..Default::default()
        }
    }

    fn build(&mut self, cx: &mut BuildCx<'_>) {
        Chooser::build(cx);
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

fn run(steps: &[Vec<RawEvent>]) -> DrivenApp<ChooserApp> {
    let mut script = vec![redraw(), redraw()];
    for step in steps {
        script.extend(step.iter().cloned());
    }
    script.push(redraw());
    drive_scripted::<ChooserApp>(script, STEP)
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

fn find(app: &DrivenApp<ChooserApp>, role: Option<Role>, label: &str) -> Option<NodeId> {
    named(app.store(), app.root().unwrap(), role, label)
}

fn middle(app: &DrivenApp<ChooserApp>, role: Option<Role>, label: &str) -> (f32, f32) {
    let node = find(app, role, label).unwrap_or_else(|| panic!("nothing shows `{label}`"));
    let r = app.store().world(node);
    (r.x + r.w * 0.5, r.y + r.h * 0.5)
}

/// What the field shows.
fn shown(app: &DrivenApp<ChooserApp>) -> Option<String> {
    let field = find(app, Some(Role::ComboBox), "Fruit")?;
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
fn marked(app: &DrivenApp<ChooserApp>, which: usize) -> bool {
    let store = app.store();
    let column = app.root().unwrap();
    let row = store.arena().children(column).nth(1).unwrap();
    !store.hidden(store.arena().children(row).nth(which).unwrap())
}

fn mark_at(app: &DrivenApp<ChooserApp>, which: usize) -> (f32, f32) {
    let store = app.store();
    let column = app.root().unwrap();
    let row = store.arena().children(column).nth(1).unwrap();
    let r = store.world(store.arena().children(row).nth(which).unwrap());
    (r.x + r.w * 0.5, r.y + r.h * 0.5)
}

const OPTION: Option<Role> = Some(Role::ListOption);

#[test]
fn the_field_shows_the_placeholder_until_a_press_on_an_option_chooses_it() {
    let app = run(&[]);
    assert_eq!(shown(&app).as_deref(), Some("Pick one"));
    assert!(find(&app, OPTION, "Pear").is_none(), "closed");
    let field = middle(&app, Some(Role::ComboBox), "Fruit");
    let app = run(&[click(field)]);
    assert!(find(&app, OPTION, "Pear").is_some(), "a press opens it");
    let pear = middle(&app, OPTION, "Pear");
    let app = run(&[click(field), click(pear)]);
    assert!(find(&app, OPTION, "Pear").is_none(), "a choice closes it");
    assert_eq!(shown(&app).as_deref(), Some("Pear"));
    assert!(marked(&app, 0) && marked(&app, 2), "written back, reported");
}

#[test]
fn the_keys_open_the_list_and_choose_in_it() {
    let app = run(&[]);
    let field = middle(&app, Some(Role::ComboBox), "Fruit");
    let pear = {
        let open = run(&[click(field)]);
        middle(&open, OPTION, "Pear")
    };
    // Pear chosen; Space opens the list on it, Down moves on, Enter takes Plum.
    let app = run(&[
        click(field),
        click(pear),
        key(Key::Space),
        key(Key::Down),
        key(Key::Enter),
    ]);
    assert_eq!(shown(&app).as_deref(), Some("Plum"));
    assert!(marked(&app, 1));
    assert!(find(&app, OPTION, "Pear").is_none(), "closed");
    // Escape closes it unchanged.
    let app = run(&[
        click(field),
        click(pear),
        key(Key::Space),
        key(Key::Down),
        key(Key::Escape),
    ]);
    assert_eq!(shown(&app).as_deref(), Some("Pear"));
}

#[test]
fn a_choice_from_outside_shows_and_new_options_build_it_again() {
    let app = run(&[]);
    let plum = mark_at(&app, 3);
    let app = run(&[click(plum)]);
    assert_eq!(shown(&app).as_deref(), Some("Plum"));
    assert!(
        !marked(&app, 2),
        "a write from outside is not a user's choice"
    );
    let more = mark_at(&app, 4);
    let field = middle(&app, Some(Role::ComboBox), "Fruit");
    let app = run(&[click(plum), click(more), click(field)]);
    assert_eq!(
        shown(&app).as_deref(),
        Some("Plum"),
        "kept across the rebuild"
    );
    assert!(find(&app, OPTION, "Quince").is_some(), "the new option");
}
