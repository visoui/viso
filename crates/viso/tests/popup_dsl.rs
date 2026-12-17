//! A view's `Popup` and `Tooltip`: the popup's first child is its anchor
//! and the rest its content, shown below the anchor while `open`, its arrow
//! pointing at the anchor's middle; a press outside or Escape reports it
//! closed, a press on the anchor does not, and opening takes the focus into
//! the content and closing gives it back. A tooltip's bubble says its text
//! below its content once the pointer rests there, and goes as it leaves.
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
    Pop {
        state open = false;
        state closes = 0;
        state renamed = false;
        state fixed = false;
        view {
            Column {
                width: 600dp;
                height: 400dp;
                padding: 40dp;
                gap: 40dp;
                Popup {
                    placement: bottom_start;
                    arrow: if fixed { Option::None } else { Option::Some(#dfe3ea) };
                    bind open <=> open;
                    on changed(e) { closes += 1; }
                    Button("More") { width: 100dp; height: 30dp; on click { open = !open; } }
                    Column {
                        width: 160dp;
                        padding: 8dp;
                        background: #dfe3ea;
                        Button("Rename") {
                            width: fill;
                            height: 30dp;
                            on click { renamed = true; open = false; }
                        }
                    }
                }
                Tooltip("Saves your work") {
                    Button("Save") { width: 100dp; height: 30dp; }
                }
                Row {
                    gap: 10dp;
                    Text { width: 20dp; height: 20dp; visible: closes > 0; }
                    Text { width: 20dp; height: 20dp; visible: renamed; }
                    Text { width: 20dp; height: 20dp; on click { fixed = true; } }
                }
            }
        }
    }
}

struct PopApp;

impl Application for PopApp {
    fn new(cx: &mut AppCx) -> Self {
        cx.load_font(&include_bytes!("../../text/tests/fixtures/DejaVuSans-subset.ttf")[..]);
        PopApp
    }

    fn window_config(&self) -> WindowConfig {
        WindowConfig {
            caption: false,
            ..Default::default()
        }
    }

    fn build(&mut self, cx: &mut BuildCx<'_>) {
        Pop::build(cx);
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
    let mut out = mouse(at, RawButtons::PRIMARY, RawPhase::Down);
    out.extend(mouse(at, RawButtons::NONE, RawPhase::Up));
    out.push(redraw());
    out
}

fn hover(at: (f32, f32)) -> Vec<RawEvent> {
    mouse(at, RawButtons::NONE, RawPhase::Moved)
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

/// Frames for `ms` milliseconds, a wakeup before each.
fn wait(ms: u64) -> Vec<RawEvent> {
    (0..ms.div_ceil(16) + 1)
        .flat_map(|_| [RawEvent::Wakeup, redraw()])
        .collect()
}

fn run(steps: &[Vec<RawEvent>]) -> DrivenApp<PopApp> {
    let mut script = vec![redraw(), redraw()];
    for step in steps {
        script.extend(step.iter().cloned());
    }
    script.push(redraw());
    drive_scripted::<PopApp>(script, STEP)
}

fn column(app: &DrivenApp<PopApp>) -> Vec<NodeId> {
    let store = app.store();
    store.arena().children(app.root().unwrap()).collect()
}

/// The popup's arrow, if built, its anchor and its content.
fn popup(app: &DrivenApp<PopApp>) -> (Option<NodeId>, NodeId, NodeId) {
    let store = app.store();
    let kids: Vec<NodeId> = store.arena().children(column(app)[0]).collect();
    match kids.as_slice() {
        [arrow, anchor, content] => (Some(*arrow), *anchor, *content),
        [anchor, content] => (None, *anchor, *content),
        _ => panic!("a popup holds its anchor and content"),
    }
}

fn mark(app: &DrivenApp<PopApp>, which: usize) -> NodeId {
    let store = app.store();
    let row = column(app)[2];
    store.arena().children(row).nth(which).unwrap()
}

fn shows(app: &DrivenApp<PopApp>, which: usize) -> bool {
    !app.store().hidden(mark(app, which))
}

fn middle(store: &NodeStore, id: NodeId) -> (f32, f32) {
    let r = store.world(id);
    (r.x + r.w * 0.5, r.y + r.h * 0.5)
}

fn first_child(store: &NodeStore, id: NodeId) -> NodeId {
    store.arena().children(id).next().unwrap()
}

#[test]
fn a_popup_opens_its_content_below_its_anchor_with_the_focus() {
    let app = run(&[]);
    let (_, anchor, content) = popup(&app);
    assert!(app.store().hidden(content), "closed");
    let more = middle(app.store(), anchor);

    let app = run(&[click(more)]);
    let store = app.store();
    let (arrow, anchor, content) = popup(&app);
    assert!(!store.hidden(content), "open");
    let (a, c) = (store.world(anchor), store.world(content));
    assert_eq!(c.x, a.x, "its start lines up with the anchor's");
    assert!(c.y > a.y + a.h, "below the anchor, a gap away: {c:?} {a:?}");
    let arrow = arrow.expect("its arrow");
    assert!(!store.hidden(arrow));
    let tip = store.world(arrow);
    let tip_x = tip.x + tip.w * 0.5;
    assert!(
        (tip_x - (a.x + a.w * 0.5)).abs() < 1.0,
        "the arrow points at the anchor's middle: {tip:?} {a:?}"
    );
    assert!(
        store.focused().is_some_and(|f| f == content),
        "the focus goes into the content"
    );
    assert!(!shows(&app, 0), "opening reports nothing");
}

#[test]
fn a_press_outside_or_escape_closes_it_and_the_anchor_toggles_it() {
    let app = run(&[]);
    let more = middle(app.store(), popup(&app).1);
    let outside = (500.0, 380.0);

    let app = run(&[click(more), click(outside)]);
    let (_, _, content) = popup(&app);
    assert!(app.store().hidden(content), "a press outside closes it");
    assert!(shows(&app, 0), "and reports it");

    let app = run(&[click(more), key(Key::Escape)]);
    assert!(app.store().hidden(popup(&app).2), "Escape closes it");
    assert!(shows(&app, 0));

    let app = run(&[click(more), click(more)]);
    assert!(app.store().hidden(popup(&app).2), "the anchor closes it");
    assert!(!shows(&app, 0), "a press on the anchor is no dismissal");

    let app = run(&[click(more)]);
    let rename = middle(app.store(), first_child(app.store(), popup(&app).2));
    let app = run(&[click(more), click(rename)]);
    assert!(shows(&app, 1), "its content takes presses");
    assert!(app.store().hidden(popup(&app).2));
    assert!(!shows(&app, 0));
}

#[test]
fn an_arrow_taken_away_hides() {
    let app = run(&[]);
    let more = middle(app.store(), popup(&app).1);
    let drop = middle(app.store(), mark(&app, 2));
    let app = run(&[click(drop), click(more)]);
    let (arrow, _, content) = popup(&app);
    assert!(!app.store().hidden(content));
    assert!(arrow.is_none_or(|a| app.store().hidden(a)), "no arrow");
}

#[test]
fn a_tooltip_says_its_text_below_its_content_after_a_rest() {
    let app = run(&[]);
    let store = app.store();
    let tooltip = column(&app)[1];
    let kids: Vec<NodeId> = store.arena().children(tooltip).collect();
    let [save, bubble] = kids[..] else {
        panic!("a tooltip holds its content and its bubble");
    };
    assert!(store.hidden(bubble));
    assert_eq!(
        store.semantics(bubble).map(|s| (s.role, s.label.clone())),
        Some((Role::Tooltip, Some("Saves your work".to_owned())))
    );
    let on = middle(store, save);

    let app = run(&[hover(on), wait(200)]);
    assert!(app.store().hidden(bubble), "not yet");
    let app = run(&[hover(on), wait(600)]);
    let store = app.store();
    assert!(!store.hidden(bubble), "after its delay");
    let (s, b) = (store.world(save), store.world(bubble));
    assert!(b.y > s.y + s.h, "below the content");
    assert!(
        ((b.x + b.w * 0.5) - (s.x + s.w * 0.5)).abs() < 1.0,
        "centred on it"
    );

    let app = run(&[hover(on), wait(600), hover((500.0, 380.0)), wait(300)]);
    assert!(app.store().hidden(bubble), "leaving takes it away");
}
