//! A view's `AdaptiveSplit`: its list and its detail side by side where the
//! window is wide enough, the list at `list_width`; narrower, one in front
//! of the other, the detail while `detail` is true. A back gesture with the
//! detail in front returns to the list, reporting it and writing `detail`
//! back. The panes build once: a page turn keeps what they hold.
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
    Mail {
        state reading = false
        state picked = 0
        state backs = 0
        view {
            AdaptiveSplit {
                side_by_side: SizeClass::Medium
                list_width: 240dp
                bind detail <=> reading
                on changed(e) { if !e.value { backs += 1 } }
                Column {
                    semantics.label: "Inbox"
                    Button("First") { on click { picked = 1; reading = true } }
                    Button("Second") { on click { picked = 2; reading = true } }
                }
                Column {
                    semantics.label: "Letter"
                    Text("Letter {picked}") { width: 200dp; height: 20dp }
                    Text("Backs {backs}") { width: 200dp; height: 20dp }
                }
            }
        }
    }
}

struct MailApp;

impl Application for MailApp {
    fn new(cx: &mut AppCx) -> Self {
        cx.load_font(&include_bytes!("../../text/tests/fixtures/DejaVuSans-subset.ttf")[..]);
        MailApp
    }

    fn window_config(&self) -> WindowConfig {
        WindowConfig {
            caption: false,
            ..Default::default()
        }
    }

    fn build(&mut self, cx: &mut BuildCx<'_>) {
        Mail::build(cx);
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
    out.extend([redraw(), redraw()]);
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

fn sized(width: u32) -> Vec<RawEvent> {
    vec![
        RawEvent::Resized {
            window: WIN,
            width,
            height: 600,
        },
        redraw(),
        redraw(),
    ]
}

/// The window `width` wide, then `steps`.
fn run(width: u32, steps: &[Vec<RawEvent>]) -> DrivenApp<MailApp> {
    let mut script = vec![redraw()];
    script.extend(sized(width));
    for step in steps {
        script.extend(step.iter().cloned());
    }
    script.push(redraw());
    drive_scripted::<MailApp>(script, STEP)
}

/// The node under `id` that `label` names.
fn find(store: &NodeStore, id: NodeId, label: &str) -> Option<NodeId> {
    if store.semantics(id).and_then(|s| s.label.as_deref()) == Some(label) {
        return Some(id);
    }
    let kids: Vec<NodeId> = store.arena().children(id).collect();
    kids.into_iter().find_map(|kid| find(store, kid, label))
}

fn node(app: &DrivenApp<MailApp>, label: &str) -> NodeId {
    find(app.store(), app.root().expect("mounted"), label)
        .unwrap_or_else(|| panic!("nothing is labelled `{label}`"))
}

fn shows(app: &DrivenApp<MailApp>, label: &str) -> bool {
    app.store().shows(node(app, label))
}

fn middle(app: &DrivenApp<MailApp>, label: &str) -> (f32, f32) {
    let r = app.store().world(node(app, label));
    (r.x + r.w * 0.5, r.y + r.h * 0.5)
}

#[test]
fn wide_the_list_stands_at_its_width_beside_the_detail() {
    let app = run(1000, &[]);
    let store = app.store();
    let (inbox, letter) = (node(&app, "Inbox"), node(&app, "Letter"));
    assert!(store.shows(inbox) && store.shows(letter));
    assert_eq!(store.world(inbox).w, 240.0, "the list at its width");
    assert!(store.world(letter).x >= 241.0, "the detail beside it");
    assert!(
        (store.world(letter).w - (1000.0 - 241.0)).abs() < 1.0,
        "the detail fills the rest: {}",
        store.world(letter).w
    );
    let at = middle(&app, "First");
    let app = run(1000, &[click(at)]);
    assert!(
        shows(&app, "Inbox") && shows(&app, "Letter"),
        "nothing folds"
    );
    assert!(shows(&app, "Letter 1"));
}

#[test]
fn narrow_the_detail_comes_in_front_and_back_returns_to_the_list() {
    let app = run(400, &[]);
    assert!(shows(&app, "Inbox") && !shows(&app, "Letter"), "the list");
    assert_eq!(app.store().world(node(&app, "Inbox")).w, 400.0, "it fills");
    let at = middle(&app, "Second");
    let app = run(400, &[click(at)]);
    assert!(!shows(&app, "Inbox") && shows(&app, "Letter"), "the detail");
    assert!(shows(&app, "Letter 2"));
    assert_eq!(app.store().world(node(&app, "Letter")).w, 400.0);
    let app = run(400, &[click(at), key(Key::Escape)]);
    assert!(shows(&app, "Inbox") && !shows(&app, "Letter"), "back");
    assert!(
        find(app.store(), app.root().unwrap(), "Backs 1").is_some(),
        "reported"
    );
    // Written back: the row brings the detail in again.
    let app = run(400, &[click(at), key(Key::Escape), click(at)]);
    assert!(!shows(&app, "Inbox") && shows(&app, "Letter"), "in again");
    // Widened again, both stand, the detail still holding its letter.
    let app = run(400, &[click(at), sized(1000)]);
    assert!(shows(&app, "Inbox") && shows(&app, "Letter"));
    assert!(shows(&app, "Letter 2"), "what the detail held");
}

#[test]
fn medium_is_wide_enough_when_side_by_side_says_so() {
    let app = run(700, &[]);
    assert!(shows(&app, "Inbox") && shows(&app, "Letter"));
}
