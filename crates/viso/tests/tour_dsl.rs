//! A view's `Tour`: the `TourStep`s in it, in reading order, are its
//! steps, and its `step` names the one whose bubble shows beside what it
//! holds, none while the walk is not running. Next and Back, and the right
//! and left arrows, go to the step after or before; Skip and Escape stop
//! the walk, and Done on the last stops it and reports `ended`.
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
    Walk {
        state tour: Option<U32> = None
        state ended = 0
        view {
            Column {
                width: 700dp
                height: 700dp
                padding: 20dp
                gap: 16dp
                Row {
                    height: 20dp
                    gap: 10dp
                    Text { width: 20dp; height: 20dp; visible: tour == None }
                    Text { width: 20dp; height: 20dp; visible: tour == Some(0) }
                    Text { width: 20dp; height: 20dp; visible: tour == Some(1) }
                    Text { width: 20dp; height: 20dp; visible: tour == Some(2) }
                    Text { width: 20dp; height: 20dp; visible: ended == 1 }
                }
                Button("Start") { on click { tour = Some(0) } }
                Tour {
                    bind step <=> tour
                    on ended { ended += 1 }
                    Column {
                        gap: 12dp
                        TourStep("Search") {
                            text: "Find anything from here."
                            Text("search box") { width: 160dp; height: 30dp }
                        }
                        Row {
                            gap: 12dp
                            TourStep("Inbox") {
                                text: "Your messages land here."
                                Text("inbox") { width: 160dp; height: 30dp }
                            }
                            TourStep("Settings") {
                                text: "Make it yours."
                                Text("settings") { width: 160dp; height: 30dp }
                            }
                        }
                    }
                }
            }
        }
    }
}

struct TourApp;

impl Application for TourApp {
    fn new(cx: &mut AppCx) -> Self {
        cx.load_font(&include_bytes!("../../text/tests/fixtures/DejaVuSans-subset.ttf")[..]);
        TourApp
    }

    fn window_config(&self) -> WindowConfig {
        WindowConfig {
            caption: false,
            ..Default::default()
        }
    }

    fn build(&mut self, cx: &mut BuildCx<'_>) {
        Walk::build(cx);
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

fn run(steps: &[Vec<RawEvent>]) -> DrivenApp<TourApp> {
    let mut script = vec![redraw(), redraw()];
    for step in steps {
        script.extend(step.iter().cloned());
    }
    script.push(redraw());
    drive_scripted::<TourApp>(script, STEP)
}

/// The shown node under `id` whose label is `label`, with `role`.
fn named(store: &NodeStore, id: NodeId, role: Role, label: &str) -> Option<NodeId> {
    if store.hidden(id) {
        return None;
    }
    if store
        .semantics(id)
        .is_some_and(|s| s.label.as_deref() == Some(label) && s.role == role)
    {
        return Some(id);
    }
    let kids: Vec<NodeId> = store.arena().children(id).collect();
    kids.into_iter()
        .find_map(|kid| named(store, kid, role, label))
}

fn shows(app: &DrivenApp<TourApp>, role: Role, label: &str) -> bool {
    named(app.store(), app.root().unwrap(), role, label).is_some()
}

fn middle(app: &DrivenApp<TourApp>, role: Role, label: &str) -> (f32, f32) {
    let node = named(app.store(), app.root().unwrap(), role, label)
        .unwrap_or_else(|| panic!("nothing shows `{label}`"));
    let r = app.store().world(node);
    (r.x + r.w * 0.5, r.y + r.h * 0.5)
}

/// Mark `which` of the row of marks: the walk stopped, at its first, its
/// second or its third step, and ended once.
fn marked(app: &DrivenApp<TourApp>, which: usize) -> bool {
    let store = app.store();
    let column = app.root().unwrap();
    let row = store.arena().children(column).next().unwrap();
    !store.hidden(store.arena().children(row).nth(which).unwrap())
}

/// The press on the bubble's button `label`, where the bubble shown after
/// `before` puts it.
fn press(before: &[Vec<RawEvent>], label: &str) -> Vec<RawEvent> {
    click(middle(&run(before), Role::Button, label))
}

#[test]
fn the_walk_starts_at_its_first_step_beside_what_it_explains() {
    let app = run(&[]);
    assert!(marked(&app, 0), "not running");
    assert!(!shows(&app, Role::Dialog, "Search"), "no bubble");
    let start = click(middle(&app, Role::Button, "Start"));
    let app = run(std::slice::from_ref(&start));
    assert!(marked(&app, 1), "at the first step");
    assert!(shows(&app, Role::Dialog, "Search"), "its bubble");
    assert!(shows(&app, Role::Label, "1 of 3"));
    let store = app.store();
    let bubble = named(store, app.root().unwrap(), Role::Dialog, "Search").unwrap();
    let target = named(store, app.root().unwrap(), Role::Label, "search box").unwrap();
    let (b, t) = (store.world(bubble), store.world(target));
    assert!(
        b.y >= t.y + t.h - 0.5,
        "below what it explains: {b:?} {t:?}"
    );
    assert_eq!(store.focused(), Some(bubble), "the bubble takes the focus");
}

#[test]
fn next_and_back_walk_the_steps_and_done_ends_the_walk() {
    let app = run(&[]);
    let start = click(middle(&app, Role::Button, "Start"));
    let mut steps = vec![start];
    steps.push(press(&steps, "Next"));
    let app = run(&steps);
    assert!(marked(&app, 2), "the second step");
    assert!(shows(&app, Role::Dialog, "Inbox") && !shows(&app, Role::Dialog, "Search"));
    steps.push(press(&steps, "Back"));
    assert!(marked(&run(&steps), 1), "back at the first");
    steps.push(press(&steps, "Next"));
    steps.push(press(&steps, "Next"));
    let app = run(&steps);
    assert!(marked(&app, 3), "the last step");
    assert!(
        shows(&app, Role::Button, "Done"),
        "Next reads Done on the last"
    );
    steps.push(press(&steps, "Done"));
    let app = run(&steps);
    assert!(marked(&app, 0) && marked(&app, 4), "stopped, and ended");
    assert!(!shows(&app, Role::Dialog, "Settings"), "no bubble");
}

#[test]
fn skip_and_the_keys_stop_or_walk_it() {
    let app = run(&[]);
    let start = click(middle(&app, Role::Button, "Start"));
    let skip = press(std::slice::from_ref(&start), "Skip");
    let app = run(&[start.clone(), skip]);
    assert!(marked(&app, 0) && !marked(&app, 4), "stopped, not ended");
    let app = run(&[start.clone(), key(Key::Right)]);
    assert!(marked(&app, 2), "the right arrow goes on");
    let app = run(&[start.clone(), key(Key::Right), key(Key::Left)]);
    assert!(marked(&app, 1), "the left one back");
    let app = run(&[start, key(Key::Escape)]);
    assert!(marked(&app, 0) && !marked(&app, 4), "Escape stops it");
}
