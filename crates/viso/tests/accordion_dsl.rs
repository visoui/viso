//! A view's `Accordion`: its `Disclosure` children are its sections, of
//! which one at most is open, the one its `open` names. A press on a
//! section's header opens it and shuts the one open, or shuts it when it is
//! the one open; Enter and Space do so on the section focused, and the
//! arrow keys, Home and End move the focus between the sections. Sections
//! a `for` repeats are sections too.
#![cfg(feature = "headless")]

use std::time::Duration;

use viso::__test_support::{DrivenApp, drive_scripted};
use viso::platform::{
    KeyCode as Key, Modifiers as RawModifiers, PointerButtons as RawButtons,
    PointerPhase as RawPhase, RawEvent, RawKey, RawPointer, WindowId,
};
use viso::prelude::*;
use viso::ui::{NodeId, NodeStore, WindowConfig};

const STEP: Duration = Duration::from_millis(16);
const WIN: WindowId = WindowId(1);

viso::component! {
    Faq {
        state open: Option<U32> = None
        state other: Option<U32> = None
        state topics = ["Billing", "Privacy"]
        view {
            Column {
                width: 600dp
                height: 900dp
                padding: 20dp
                gap: 16dp
                Row {
                    height: 20dp
                    gap: 10dp
                    Text { width: 20dp; height: 20dp; visible: open == None }
                    Text { width: 20dp; height: 20dp; visible: open == Some(0) }
                    Text { width: 20dp; height: 20dp; visible: open == Some(1) }
                    Text { width: 20dp; height: 20dp; visible: open == Some(2) }
                    Text { width: 20dp; height: 20dp; visible: other == Some(1) }
                }
                Accordion {
                    bind open <=> open
                    Disclosure {
                        Text("Shipping")
                        Text("Two to five days.")
                    }
                    Disclosure {
                        Text("Returns")
                        Text("Thirty days.")
                    }
                    Disclosure {
                        Text("Warranty")
                        Text("Two years.")
                    }
                }
                Accordion {
                    bind open <=> other
                    for topic in topics key topic {
                        Disclosure {
                            Text(topic)
                            Text("About {topic}.")
                        }
                    }
                }
            }
        }
    }
}

struct FaqApp;

impl Application for FaqApp {
    fn new(cx: &mut AppCx) -> Self {
        cx.load_font(&include_bytes!("../../text/tests/fixtures/DejaVuSans-subset.ttf")[..]);
        FaqApp
    }

    fn window_config(&self) -> WindowConfig {
        WindowConfig {
            caption: false,
            ..Default::default()
        }
    }

    fn build(&mut self, cx: &mut BuildCx<'_>) {
        Faq::build(cx);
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

fn run(steps: &[Vec<RawEvent>]) -> DrivenApp<FaqApp> {
    let mut script = vec![redraw(), redraw()];
    for step in steps {
        script.extend(step.iter().cloned());
    }
    script.push(redraw());
    drive_scripted::<FaqApp>(script, STEP)
}

/// The shown node under `id` whose label is `label`: a folded node shows
/// its first child only.
fn named(store: &NodeStore, id: NodeId, label: &str) -> Option<NodeId> {
    if store.hidden(id) {
        return None;
    }
    if store
        .semantics(id)
        .is_some_and(|s| s.label.as_deref() == Some(label))
    {
        return Some(id);
    }
    let kids: Vec<NodeId> = store.arena().children(id).collect();
    let shown = if store.folded(id) { 1 } else { kids.len() };
    kids.into_iter()
        .take(shown)
        .find_map(|kid| named(store, kid, label))
}

fn shows(app: &DrivenApp<FaqApp>, label: &str) -> bool {
    named(app.store(), app.root().unwrap(), label).is_some()
}

fn find(app: &DrivenApp<FaqApp>, label: &str) -> NodeId {
    named(app.store(), app.root().unwrap(), label)
        .unwrap_or_else(|| panic!("nothing shows `{label}`"))
}

fn middle(app: &DrivenApp<FaqApp>, label: &str) -> (f32, f32) {
    let r = app.store().world(find(app, label));
    (r.x + r.w * 0.5, r.y + r.h * 0.5)
}

/// Mark `which` of the row of marks: none open, the first, the second or
/// the third section of the first accordion open, the second of the other.
fn marked(app: &DrivenApp<FaqApp>, which: usize) -> bool {
    let store = app.store();
    let column = app.root().unwrap();
    let row = store.arena().children(column).next().unwrap();
    !store.hidden(store.arena().children(row).nth(which).unwrap())
}

fn header_state(app: &DrivenApp<FaqApp>, label: &str) -> (Option<bool>, Option<(u32, u32)>) {
    let state = app
        .store()
        .semantic_state(find(app, label))
        .unwrap_or_default();
    (state.expanded, state.position)
}

#[test]
fn every_section_starts_shut_and_its_header_says_where_it_stands() {
    let app = run(&[]);
    assert!(marked(&app, 0), "none open");
    assert!(shows(&app, "Shipping") && !shows(&app, "Two to five days."));
    assert!(!shows(&app, "Thirty days."));
    assert_eq!(header_state(&app, "Returns"), (Some(false), Some((2, 3))));
    assert_eq!(header_state(&app, "Privacy"), (Some(false), Some((2, 2))));
}

#[test]
fn a_header_pressed_opens_its_section_and_shuts_the_one_open() {
    let app = run(&[]);
    let (shipping, returns) = (middle(&app, "Shipping"), middle(&app, "Returns"));
    let app = run(&[click(shipping)]);
    assert!(marked(&app, 1), "the first open");
    assert!(shows(&app, "Two to five days."));
    assert_eq!(header_state(&app, "Shipping").0, Some(true));
    // The first's body pushes the second down.
    let returns = (returns.0, middle(&app, "Returns").1);
    let app = run(&[click(shipping), click(returns)]);
    assert!(marked(&app, 2), "the second open");
    assert!(!shows(&app, "Two to five days."), "the first shut");
    assert!(shows(&app, "Thirty days."));
}

#[test]
fn a_press_on_the_open_sections_header_shuts_it() {
    let app = run(&[]);
    let shipping = middle(&app, "Shipping");
    let app = run(&[click(shipping), click(shipping)]);
    assert!(marked(&app, 0), "none open");
    assert!(!shows(&app, "Two to five days."));
}

#[test]
fn the_keys_move_between_the_sections_and_open_the_one_focused() {
    let app = run(&[key(Key::Tab), key(Key::Enter)]);
    assert!(marked(&app, 1), "Tab reaches the first, Enter opens it");
    let app = run(&[key(Key::Tab), key(Key::Down), key(Key::Enter)]);
    assert!(marked(&app, 2), "Down then Enter opens the second");
    let app = run(&[key(Key::Tab), key(Key::End), key(Key::Space)]);
    assert!(marked(&app, 3), "End then Space opens the last");
    let app = run(&[
        key(Key::Tab),
        key(Key::Enter),
        key(Key::End),
        key(Key::Home),
        key(Key::Enter),
    ]);
    assert!(marked(&app, 0), "Home then Enter shuts the first");
}

#[test]
fn the_sections_a_for_repeats_open_by_their_place() {
    let app = run(&[]);
    let privacy = middle(&app, "Privacy");
    let app = run(&[click(privacy)]);
    assert!(marked(&app, 4), "the second of the repeated sections");
    assert!(shows(&app, "About Privacy.") && !shows(&app, "About Billing."));
    assert_eq!(header_state(&app, "Privacy").0, Some(true));
}
