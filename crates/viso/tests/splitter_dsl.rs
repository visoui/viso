//! A view's `Splitter`: its two children are its panes, and a bar the
//! compiler puts between them moves under the pointer and the keys, sizing
//! them within their minimums. Its `at` says where the bar stands, a share
//! or a pane's extent, and `changed` reports each move.
#![cfg(feature = "headless")]

use std::time::Duration;

use viso::__test_support::{DrivenApp, drive_scripted};
use viso::platform::{
    KeyCode as Key, Modifiers as RawModifiers, PointerButtons as RawButtons,
    PointerPhase as RawPhase, RawEvent, RawKey, RawPointer, WindowId,
};
use viso::prelude::*;
use viso::ui::{NodeId, NodeStore, Rect, Role, WindowConfig};

const STEP: Duration = Duration::from_millis(16);
const WIN: WindowId = WindowId(1);

viso::component! {
    Panes {
        state split: SplitAt = SplitAt::fraction(0.25)
        state moves = 0
        view {
            Column {
                width: 800dp
                height: 600dp
                gap: 10dp
                Splitter {
                    width: 606dp
                    height: 200dp
                    label: "Panes"
                    bind at <=> split
                    min_lead: 100dp
                    min_trail: 150dp
                    on changed(e) { moves += 1 }
                    Column { Text("lead") {} }
                    Column { Text("trail") {} }
                }
                Splitter {
                    width: 200dp
                    height: 186dp
                    axis: column
                    at: SplitAt::start(80dp)
                    label: "Rows"
                    Column { Text("top") {} }
                    Column { Text("bottom") {} }
                }
                Row {
                    height: 20dp
                    gap: 10dp
                    Button("Even") { on click { split = SplitAt::fraction(0.5) } }
                    Text { width: 20dp; height: 20dp; visible: split == SplitAt::fraction(0.5) }
                    Text { width: 20dp; height: 20dp; visible: moves > 0 }
                }
            }
        }
    }
}

struct PanesApp;

impl Application for PanesApp {
    fn new(cx: &mut AppCx) -> Self {
        cx.load_font(&include_bytes!("../../text/tests/fixtures/DejaVuSans-subset.ttf")[..]);
        PanesApp
    }

    fn window_config(&self) -> WindowConfig {
        WindowConfig {
            caption: false,
            ..Default::default()
        }
    }

    fn build(&mut self, cx: &mut BuildCx<'_>) {
        Panes::build(cx);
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

fn run(steps: &[Vec<RawEvent>]) -> DrivenApp<PanesApp> {
    let mut script = vec![redraw(), redraw()];
    for step in steps {
        script.extend(step.iter().cloned());
    }
    script.push(redraw());
    drive_scripted::<PanesApp>(script, STEP)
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

fn bar_of(app: &DrivenApp<PanesApp>, label: &str) -> NodeId {
    named(app.store(), app.root().unwrap(), Role::Separator, label)
        .unwrap_or_else(|| panic!("no bar `{label}`"))
}

/// The panes either side of the bar `label`, and the bar.
fn rects(app: &DrivenApp<PanesApp>, label: &str) -> (Rect, Rect, Rect) {
    let store = app.store();
    let bar = bar_of(app, label);
    let splitter = store.parent(bar).unwrap();
    let kids: Vec<NodeId> = store.arena().children(splitter).collect();
    assert_eq!(kids.len(), 3, "two panes and the bar");
    (
        store.world(kids[0]),
        store.world(kids[1]),
        store.world(kids[2]),
    )
}

fn middle(r: Rect) -> (f32, f32) {
    (r.x + r.w * 0.5, r.y + r.h * 0.5)
}

/// A press on the bar `label` and a drag of it by `dx`.
fn drag(app: &DrivenApp<PanesApp>, label: &str, dx: f32) -> Vec<RawEvent> {
    let (_, bar, _) = rects(app, label);
    let at = middle(bar);
    let mut out = mouse(at, RawButtons::NONE, RawPhase::Moved);
    out.extend(mouse(at, RawButtons::PRIMARY, RawPhase::Down));
    out.extend(mouse(
        (at.0 + dx * 0.5, at.1),
        RawButtons::PRIMARY,
        RawPhase::Moved,
    ));
    out.extend(mouse(
        (at.0 + dx, at.1),
        RawButtons::PRIMARY,
        RawPhase::Moved,
    ));
    out.extend(mouse((at.0 + dx, at.1), RawButtons::PRIMARY, RawPhase::Up));
    out
}

/// Mark `which`: the split an even share, or moved.
fn marked(app: &DrivenApp<PanesApp>, which: usize) -> bool {
    let store = app.store();
    let column = app.root().unwrap();
    let row = store.arena().children(column).nth(2).unwrap();
    !store.hidden(store.arena().children(row).nth(which + 1).unwrap())
}

fn near(a: f32, b: f32) -> bool {
    (a - b).abs() < 0.6
}

#[test]
fn the_bar_stands_between_its_panes_where_at_says() {
    let app = run(&[]);
    let (lead, bar, trail) = rects(&app, "Panes");
    assert!(
        near(lead.w, 150.0) && near(bar.w, 6.0) && near(trail.w, 450.0),
        "{lead:?} {bar:?} {trail:?}"
    );
    assert!(near(bar.x, lead.x + 150.0) && near(bar.h, 200.0), "{bar:?}");
    let state = app.store().semantic_state(bar_of(&app, "Panes")).unwrap();
    assert_eq!(state.value, Some(25.0), "a share reads as its percentage");
    let (top, rows, bottom) = rects(&app, "Rows");
    assert!(
        near(top.h, 80.0) && near(rows.h, 6.0) && near(bottom.h, 100.0),
        "{top:?} {rows:?} {bottom:?}"
    );
    assert!(near(rows.w, 200.0), "the bar spans the splitter: {rows:?}");
}

#[test]
fn a_drag_moves_the_bar_within_the_panes_least_and_reports_it() {
    let app = run(&[]);
    let half = drag(&app, "Panes", 150.0);
    let app = run(std::slice::from_ref(&half));
    let (lead, _, trail) = rects(&app, "Panes");
    assert!(
        near(lead.w, 300.0) && near(trail.w, 300.0),
        "{lead:?} {trail:?}"
    );
    assert!(
        marked(&app, 0) && marked(&app, 1),
        "an even share, reported"
    );
    let far = drag(&app, "Panes", -400.0);
    let app = run(&[half.clone(), far]);
    assert!(
        near(rects(&app, "Panes").0.w, 100.0),
        "the leading pane keeps its least"
    );
    let app0 = run(&[]);
    let app = run(&[drag(&app0, "Panes", 600.0)]);
    assert!(
        near(rects(&app, "Panes").2.w, 150.0),
        "the trailing pane keeps its least"
    );
}

#[test]
fn the_keys_step_the_bar_and_code_sets_it() {
    let app = run(&[]);
    let (_, bar, _) = rects(&app, "Panes");
    let focus = click(middle(bar));
    let app = run(&[focus.clone(), key(Key::Right)]);
    assert!(near(rects(&app, "Panes").0.w, 160.0), "Right steps it 10dp");
    let app = run(&[focus.clone(), key(Key::Home)]);
    assert!(
        near(rects(&app, "Panes").0.w, 100.0),
        "Home: the leading pane's least"
    );
    let app = run(&[focus.clone(), key(Key::End)]);
    assert!(
        near(rects(&app, "Panes").2.w, 150.0),
        "End: the trailing pane's least"
    );
    let app = run(&[]);
    let even = click(center_of(&app, "Even"));
    let app = run(&[even]);
    assert!(near(rects(&app, "Panes").0.w, 300.0), "the code's share");
    assert!(marked(&app, 0) && !marked(&app, 1), "told, not moved");
}

fn center_of(app: &DrivenApp<PanesApp>, label: &str) -> (f32, f32) {
    let node = named(app.store(), app.root().unwrap(), Role::Button, label).unwrap();
    middle(app.store().world(node))
}
