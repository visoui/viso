//! A view's radial menu: a context menu's press on what it holds opens the
//! ring round the press, a click on a wedge reports the item's place, and a
//! disabled item is passed over.
#![cfg(feature = "headless")]

use std::time::Duration;

use viso::__test_support::{DrivenApp, drive_scripted};
use viso::platform::{
    KeyCode as Key, Modifiers as RawModifiers, PointerButtons as RawButtons,
    PointerPhase as RawPhase, RawEvent, RawKey, RawPointer, WindowId,
};
use viso::prelude::*;
use viso::ui::{NodeId, WindowConfig};

const STEP: Duration = Duration::from_millis(16);
const WIN: WindowId = WindowId(1);
const MID: f64 = 200.0;

viso::component! {
    Ring {
        state picked: I64 = -1
        state picks: I64 = 0
        state items: List<RadialChoice> = [
            RadialChoice { label: "Copy" },
            RadialChoice { label: "Paste" },
            RadialChoice { label: "Share" },
            RadialChoice { label: "Delete", enabled: false },
        ]
        view {
            Column {
                width: fill
                height: fill
                RadialMenu {
                    width: 400dp
                    height: 400dp
                    items: items
                    label: "Edit"
                    on selected_changed(e) { picked = e.value as I64; picks += 1 }
                    Text("Hold here") { width: fill; height: fill }
                }
                Text("picked {picked} of {picks}") { width: 200dp; height: 20dp }
                Button("Fewer") { on click { items = [RadialChoice { label: "Only" }] } }
            }
        }
    }
}

struct RingApp;

impl Application for RingApp {
    fn new(cx: &mut AppCx) -> Self {
        cx.load_font(&include_bytes!("../../text/tests/fixtures/DejaVuSans-subset.ttf")[..]);
        RingApp
    }

    fn window_config(&self) -> WindowConfig {
        WindowConfig {
            caption: false,
            size: (400.0, 480.0),
            ..Default::default()
        }
    }

    fn build(&mut self, cx: &mut BuildCx<'_>) {
        Ring::build(cx);
    }
}

fn redraw() -> RawEvent {
    RawEvent::RedrawRequested { window: WIN }
}

fn mouse(x: f64, y: f64, buttons: RawButtons, phase: RawPhase) -> RawEvent {
    RawEvent::Pointer(RawPointer::mouse(
        WIN,
        x,
        y,
        buttons,
        RawModifiers::default(),
        phase,
    ))
}

fn click(x: f64, y: f64, buttons: RawButtons) -> Vec<RawEvent> {
    vec![
        mouse(x, y, RawButtons::NONE, RawPhase::Moved),
        mouse(x, y, buttons, RawPhase::Down),
        mouse(x, y, RawButtons::NONE, RawPhase::Up),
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

fn run(steps: &[Vec<RawEvent>]) -> DrivenApp<RingApp> {
    let mut script = vec![redraw(), redraw()];
    script.extend(steps.iter().flatten().cloned());
    script.extend([redraw(), redraw()]);
    drive_scripted::<RingApp>(script, STEP)
}

fn all(app: &DrivenApp<RingApp>) -> Vec<NodeId> {
    let store = app.store();
    let mut out = Vec::new();
    let mut stack = vec![app.root().expect("mounted")];
    while let Some(id) = stack.pop() {
        out.push(id);
        stack.extend(store.arena().children(id));
    }
    out.sort_by_key(|id| id.index());
    out
}

fn with_role(app: &DrivenApp<RingApp>, role: Role) -> Vec<NodeId> {
    all(app)
        .into_iter()
        .filter(|&id| app.store().semantics(id).is_some_and(|s| s.role == role))
        .collect()
}

fn ring_open(app: &DrivenApp<RingApp>) -> bool {
    with_role(app, Role::Menu)
        .first()
        .is_some_and(|&ring| app.store().shows(ring))
}

fn labels(app: &DrivenApp<RingApp>) -> Vec<String> {
    with_role(app, Role::MenuItem)
        .iter()
        .map(|&id| {
            app.store()
                .semantics(id)
                .unwrap()
                .label
                .clone()
                .unwrap_or_default()
        })
        .collect()
}

fn says(app: &DrivenApp<RingApp>, text: &str) -> bool {
    all(app).into_iter().any(|id| {
        app.store().semantics(id).and_then(|s| s.label.as_deref()) == Some(text)
            && app.store().shows(id)
    })
}

fn middle(app: &DrivenApp<RingApp>, text: &str) -> (f64, f64) {
    let id = all(app)
        .into_iter()
        .find(|&id| app.store().semantics(id).and_then(|s| s.label.as_deref()) == Some(text))
        .unwrap_or_else(|| panic!("nothing is labelled `{text}`"));
    let r = app.store().bounds(id);
    (f64::from(r.x + r.w * 0.5), f64::from(r.y + r.h * 0.5))
}

#[test]
fn a_secondary_press_opens_the_ring_and_a_click_on_a_wedge_reports_its_place() {
    let app = run(&[]);
    assert!(!ring_open(&app), "the ring waits for a press");
    assert!(says(&app, "Hold here"), "what it holds shows");

    let app = run(&[click(MID, MID, RawButtons::SECONDARY)]);
    assert!(ring_open(&app));
    let ring = with_role(&app, Role::Menu)[0];
    assert_eq!(
        app.store().semantics(ring).unwrap().label.as_deref(),
        Some("Edit")
    );
    let r = app.store().bounds(ring);
    assert_eq!((r.x + r.w * 0.5, r.y + r.h * 0.5), (MID as f32, MID as f32));
    assert_eq!(labels(&app), ["Copy", "Paste", "Share", "Delete"]);

    // The right wedge, then the disabled left one, which does nothing.
    let app = run(&[
        click(MID, MID, RawButtons::SECONDARY),
        click(MID + 60.0, MID + 3.0, RawButtons::PRIMARY),
    ]);
    assert!(says(&app, "picked 1 of 1"), "Paste is the second item");
    assert!(!ring_open(&app), "a pick closes it");
    let app = run(&[
        click(MID, MID, RawButtons::SECONDARY),
        click(MID - 60.0, MID + 3.0, RawButtons::PRIMARY),
    ]);
    assert!(says(&app, "picked -1 of 0"), "Delete is disabled");

    // A held press that flicks and lets go past the ring picks too.
    let app = run(&[vec![
        mouse(MID, MID, RawButtons::NONE, RawPhase::Moved),
        mouse(MID, MID, RawButtons::SECONDARY, RawPhase::Down),
        redraw(),
        mouse(
            MID + 5.0,
            MID + 140.0,
            RawButtons::SECONDARY,
            RawPhase::Moved,
        ),
        redraw(),
        mouse(MID + 5.0, MID + 140.0, RawButtons::NONE, RawPhase::Up),
        redraw(),
        redraw(),
    ]]);
    assert!(says(&app, "picked 2 of 1"), "Share is below");
    assert!(!ring_open(&app));
}

#[test]
fn the_keyboard_picks_and_new_items_rebuild_the_ring() {
    let app = run(&[
        click(MID, MID, RawButtons::SECONDARY),
        key(Key::Left),
        key(Key::Enter),
    ]);
    assert!(says(&app, "picked 2 of 1"), "Left passes Delete for Share");

    let fewer = middle(&run(&[]), "Fewer");
    let app = run(&[
        click(fewer.0, fewer.1, RawButtons::PRIMARY),
        click(MID, MID, RawButtons::SECONDARY),
    ]);
    assert_eq!(labels(&app), ["Only"]);
    let app = run(&[
        click(fewer.0, fewer.1, RawButtons::PRIMARY),
        click(MID, MID, RawButtons::SECONDARY),
        click(MID, MID - 60.0, RawButtons::PRIMARY),
    ]);
    assert!(says(&app, "picked 0 of 1"));
}
