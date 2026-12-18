//! A view's `AdaptiveNavigation`: its destinations a bar below the page of
//! the one selected where the window is compact, a rail before it where
//! medium, a sidebar where expanded. Pressing a destination selects it,
//! reporting it and writing `selected` back; code selecting one turns the
//! page as well. The pages build once: a turn keeps what they hold.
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
    Places {
        state tab: U32 = 0
        state picks = 0
        state more = false
        state count = 0
        view {
            AdaptiveNavigation {
                destinations: if more {
                    [
                        NavigationDestination { label: "Home", icon: Some(IconName::dot) },
                        NavigationDestination { label: "Search", icon: Some(IconName::search) },
                        NavigationDestination { label: "Dates", icon: Some(IconName::calendar) },
                        NavigationDestination { label: "Extra" },
                    ]
                } else {
                    [
                        NavigationDestination { label: "Home", icon: Some(IconName::dot) },
                        NavigationDestination { label: "Search", icon: Some(IconName::search) },
                        NavigationDestination { label: "Dates", icon: Some(IconName::calendar) },
                    ]
                }
                bind selected <=> tab
                on selected_changed(e) { picks += 1 }
                Column {
                    semantics.label: "Home page"
                    Button("Count") { on click { count += 1 } }
                    Text("Counted {count}") { width: 200dp; height: 20dp }
                    Button("To dates") { on click { tab = 2 } }
                    Button("More") { on click { more = true } }
                }
                Column {
                    semantics.label: "Search page"
                    Text("Picks {picks}") { width: 200dp; height: 20dp }
                }
                Column {
                    semantics.label: "Dates page"
                    Text("Tab {tab}") { width: 200dp; height: 20dp }
                }
                Column {
                    semantics.label: "Extra page"
                }
            }
        }
    }
}

struct NavApp;

impl Application for NavApp {
    fn new(cx: &mut AppCx) -> Self {
        cx.load_font(&include_bytes!("../../text/tests/fixtures/DejaVuSans-subset.ttf")[..]);
        NavApp
    }

    fn window_config(&self) -> WindowConfig {
        WindowConfig {
            caption: false,
            ..Default::default()
        }
    }

    fn build(&mut self, cx: &mut BuildCx<'_>) {
        Places::build(cx);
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
fn run(width: u32, steps: &[Vec<RawEvent>]) -> DrivenApp<NavApp> {
    let mut script = vec![redraw()];
    script.extend(sized(width));
    for step in steps {
        script.extend(step.iter().cloned());
    }
    script.push(redraw());
    drive_scripted::<NavApp>(script, STEP)
}

/// The node under `id` that `label` names.
fn find(store: &NodeStore, id: NodeId, label: &str) -> Option<NodeId> {
    if store.semantics(id).and_then(|s| s.label.as_deref()) == Some(label) {
        return Some(id);
    }
    let kids: Vec<NodeId> = store.arena().children(id).collect();
    kids.into_iter().find_map(|kid| find(store, kid, label))
}

fn node(app: &DrivenApp<NavApp>, label: &str) -> NodeId {
    find(app.store(), app.root().expect("mounted"), label)
        .unwrap_or_else(|| panic!("nothing is labelled `{label}`"))
}

fn shows(app: &DrivenApp<NavApp>, label: &str) -> bool {
    app.store().shows(node(app, label))
}

fn middle(app: &DrivenApp<NavApp>, label: &str) -> (f32, f32) {
    let r = app.store().world(node(app, label));
    (r.x + r.w * 0.5, r.y + r.h * 0.5)
}

/// The node under `id` whose semantics are a tab captioned `label`.
fn tab(app: &DrivenApp<NavApp>, label: &str) -> NodeId {
    node(app, label)
}

fn tabs(app: &DrivenApp<NavApp>) -> usize {
    fn count(store: &NodeStore, id: NodeId) -> usize {
        let own = usize::from(
            store
                .semantics(id)
                .is_some_and(|s| s.role == viso::ui::Role::Tab),
        );
        let kids: Vec<NodeId> = store.arena().children(id).collect();
        own + kids.into_iter().map(|k| count(store, k)).sum::<usize>()
    }
    count(app.store(), app.root().expect("mounted"))
}

#[test]
fn compact_the_destinations_are_a_bar_below_the_page() {
    let app = run(400, &[]);
    let store = app.store();
    let (home, search) = (tab(&app, "Home"), tab(&app, "Search"));
    let page = node(&app, "Home page");
    assert!(
        store.shows(page) && !shows(&app, "Search page"),
        "the first page"
    );
    assert!(
        store.world(home).y >= store.world(page).y + store.world(page).h - 1.0,
        "below"
    );
    assert!(
        (store.world(home).y - store.world(search).y).abs() < 0.5,
        "in a row"
    );
    assert!(store.world(search).x > store.world(home).x, "along it");
    assert_eq!(store.world(page).w, 400.0, "the page fills the width");
}

#[test]
fn medium_a_rail_and_expanded_a_sidebar_stand_before_the_page() {
    let app = run(700, &[]);
    let store = app.store();
    let (home, search) = (tab(&app, "Home"), tab(&app, "Search"));
    let page = node(&app, "Home page");
    assert!(store.world(search).y > store.world(home).y, "down the rail");
    assert!(
        (store.world(page).x - 80.0).abs() < 0.5,
        "after the rail: {}",
        store.world(page).x
    );
    let app = run(1000, &[]);
    let page = node(&app, "Home page");
    assert!(
        (app.store().world(page).x - 240.0).abs() < 0.5,
        "after the sidebar: {}",
        app.store().world(page).x
    );
}

#[test]
fn pressing_a_destination_turns_the_page_reports_it_and_writes_it_back() {
    let at = middle(&run(400, &[]), "Search");
    let app = run(400, &[click(at)]);
    assert!(shows(&app, "Search page") && !shows(&app, "Home page"));
    assert!(shows(&app, "Picks 1"), "reported");
    let dates = middle(&app, "Dates");
    let app = run(400, &[click(at), click(dates)]);
    assert!(shows(&app, "Tab 2"), "written back");
    // The arrows along the bar move the selection.
    let app = run(400, &[click(at), key(Key::Right)]);
    assert!(shows(&app, "Dates page"), "the next one");
}

#[test]
fn code_selecting_turns_the_page_and_a_turn_keeps_what_the_page_held() {
    let count = middle(&run(400, &[]), "Count");
    let to_dates = middle(&run(400, &[]), "To dates");
    let app = run(400, &[click(count), click(to_dates)]);
    assert!(shows(&app, "Dates page") && shows(&app, "Tab 2"));
    let home = middle(&app, "Home");
    let app = run(400, &[click(count), click(to_dates), click(home)]);
    assert!(shows(&app, "Counted 1"), "what the page held");
}

#[test]
fn new_destinations_build_the_strip_again() {
    assert_eq!(tabs(&run(1000, &[])), 3);
    let more = middle(&run(1000, &[]), "More");
    let app = run(1000, &[click(more)]);
    assert_eq!(tabs(&app), 4);
    let extra = middle(&app, "Extra");
    let app = run(1000, &[click(more), click(extra)]);
    assert!(shows(&app, "Extra page"));
    // Resized, it lays out the new strip.
    let app = run(1000, &[click(more), sized(400)]);
    let store = app.store();
    let (home, extra) = (tab(&app, "Home"), tab(&app, "Extra"));
    assert!(
        (store.world(home).y - store.world(extra).y).abs() < 0.5,
        "a bar again"
    );
}
