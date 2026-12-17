//! A view's `Rating`, `Pagination` and `Breadcrumb`: the framework builds
//! their parts inside them; a score or a page chosen writes the bound value
//! back and runs the node's event, a value written from outside shows
//! without a report, and an earlier step chosen is reported by its index.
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
    Kit {
        state stars: U32 = 2
        state scored = 0
        state page: U32 = 1
        state paged = 0
        state went = 9
        view {
            Column {
                width: 900dp
                height: 600dp
                padding: 20dp
                gap: 16dp
                Row {
                    gap: 10dp
                    Text { width: 20dp; height: 20dp; visible: stars == 4 }
                    Text { width: 20dp; height: 20dp; visible: scored > 0 }
                    Text { width: 20dp; height: 20dp; visible: page == 3 }
                    Text { width: 20dp; height: 20dp; visible: paged > 0 }
                    Text { width: 20dp; height: 20dp; visible: went == 1 }
                    Text {
                        width: 20dp; height: 20dp
                        on click { stars = 5; page = 10 }
                    }
                }
                Rating {
                    label: "Score"
                    bind value <=> stars
                    on changed(e) { scored += 1 }
                }
                Pagination {
                    count: 20
                    bind current <=> page
                    on current_changed(e) { paged += 1 }
                }
                Breadcrumb {
                    steps: ["Home", "Library", "Data"]
                    on selected_changed(e) { went = e.value as I64 }
                }
            }
        }
    }
}

struct KitApp;

impl Application for KitApp {
    fn new(cx: &mut AppCx) -> Self {
        cx.load_font(&include_bytes!("../../text/tests/fixtures/DejaVuSans-subset.ttf")[..]);
        KitApp
    }

    fn window_config(&self) -> WindowConfig {
        WindowConfig {
            caption: false,
            ..Default::default()
        }
    }

    fn build(&mut self, cx: &mut BuildCx<'_>) {
        Kit::build(cx);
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

fn run(steps: &[Vec<RawEvent>]) -> DrivenApp<KitApp> {
    let mut script = vec![redraw(), redraw()];
    for step in steps {
        script.extend(step.iter().cloned());
    }
    script.push(redraw());
    drive_scripted::<KitApp>(script, STEP)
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

fn find(app: &DrivenApp<KitApp>, role: Role, label: &str) -> NodeId {
    named(app.store(), app.root().unwrap(), role, label)
        .unwrap_or_else(|| panic!("nothing shows `{label}`"))
}

fn middle_of(app: &DrivenApp<KitApp>, node: NodeId) -> (f32, f32) {
    let r = app.store().world(node);
    (r.x + r.w * 0.5, r.y + r.h * 0.5)
}

/// Whether mark `which` of the row of marks shows.
fn marked(app: &DrivenApp<KitApp>, which: usize) -> bool {
    let store = app.store();
    let column = app.root().unwrap();
    let row = store.arena().children(column).next().unwrap();
    !store.hidden(store.arena().children(row).nth(which).unwrap())
}

fn mark_at(app: &DrivenApp<KitApp>, which: usize) -> (f32, f32) {
    let store = app.store();
    let column = app.root().unwrap();
    let row = store.arena().children(column).next().unwrap();
    middle_of(app, store.arena().children(row).nth(which).unwrap())
}

/// The score the rating announces.
fn score(app: &DrivenApp<KitApp>) -> f32 {
    let id = find(app, Role::Slider, "Score");
    app.store().semantic_state(id).unwrap().value.unwrap()
}

/// Where star `n` (from one) of the rating lies.
fn star(app: &DrivenApp<KitApp>, n: usize) -> (f32, f32) {
    let row = find(app, Role::Slider, "Score");
    let star = app.store().arena().children(row).nth(n - 1).unwrap();
    middle_of(app, star)
}

/// Whether page button `n` shows as the current page.
fn current(app: &DrivenApp<KitApp>, n: u32) -> bool {
    let id = find(app, Role::Button, &format!("Page {n}"));
    app.store().semantic_state(id).unwrap().selected == Some(true)
}

#[test]
fn a_star_pressed_writes_the_score_back_and_reports_it() {
    let app = run(&[]);
    assert_eq!(score(&app), 2.0);
    let four = star(&app, 4);
    let app = run(&[click(four)]);
    assert_eq!(score(&app), 4.0);
    assert!(marked(&app, 0), "written back");
    assert!(marked(&app, 1), "reported");
}

#[test]
fn a_page_pressed_writes_the_page_back_and_reports_it() {
    let app = run(&[]);
    assert!(current(&app, 1));
    let three = middle_of(&app, find(&app, Role::Button, "Page 3"));
    let app = run(&[click(three)]);
    assert!(current(&app, 3));
    assert!(marked(&app, 2), "written back");
    assert!(marked(&app, 3), "reported");
}

#[test]
fn values_written_from_outside_show_without_a_report() {
    let app = run(&[]);
    let write = mark_at(&app, 5);
    let app = run(&[click(write)]);
    assert_eq!(score(&app), 5.0);
    assert!(current(&app, 10), "the page shows");
    assert!(!marked(&app, 1) && !marked(&app, 3), "no reports");
}

#[test]
fn an_earlier_step_is_a_link_reported_by_its_index() {
    let app = run(&[]);
    let nav = find(&app, Role::Navigation, "Breadcrumb");
    let store = app.store();
    assert!(named(store, nav, Role::Link, "Home").is_some());
    assert!(
        named(store, nav, Role::Label, "Data").is_some(),
        "the current place"
    );
    let library = middle_of(&app, find(&app, Role::Link, "Library"));
    let app = run(&[click(library)]);
    assert!(marked(&app, 4), "the step's index");
}
