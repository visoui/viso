//! A view's `Skeleton`, `Placeholder`, `Banner` and `EmptyState`: a
//! skeleton takes its shape's own size on an axis it fits; a placeholder
//! shows its skeleton, announced as progress, until it is loaded, then its
//! content; a banner's and an empty state's action and a banner's close
//! button run the node's events.
#![cfg(feature = "headless")]

use std::time::Duration;

use viso::__test_support::{DrivenApp, drive_scripted_frames};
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
        state loading = true
        state shown = true
        state acted = 0
        state closed = 0
        state tried = 0
        view {
            Column {
                width: 900dp
                height: 900dp
                padding: 20dp
                gap: 16dp
                Row {
                    gap: 10dp
                    Text { width: 20dp; height: 20dp; visible: acted > 0 }
                    Text { width: 20dp; height: 20dp; visible: closed > 0 }
                    Text { width: 20dp; height: 20dp; visible: tried > 0 }
                    Text {
                        width: 20dp; height: 20dp
                        on click { loading = false }
                    }
                }
                Row {
                    gap: 12dp
                    Skeleton { shape: circle; width: 48dp; height: 48dp }
                    Skeleton { shape: text; lines: 2; width: fit; height: fit }
                    Skeleton { width: fit; height: fit }
                }
                Placeholder {
                    loading: loading
                    label: "Loading profile"
                    width: fit
                    height: fit
                    Skeleton { shape: text; width: 200dp; height: fit }
                    Text("Ada Lovelace")
                }
                if shown {
                    Banner("Saved") {
                        message: "All changes are saved"
                        tone: success
                        action: "Undo"
                        dismissible: true
                        width: 600dp
                        height: fit
                        on triggered { acted += 1 }
                        on removed { closed += 1; shown = false }
                    }
                }
                EmptyState("No mail") {
                    message: "Nothing has come yet"
                    glyph: "@"
                    action: "Refresh"
                    width: 600dp
                    height: 300dp
                    on triggered { tried += 1 }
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
    // The skeletons shimmer for good, so the run stops after its frames.
    let frames = script.len() as u32 + 30;
    drive_scripted_frames::<KitApp>(script, STEP, frames)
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

/// The first shown node under `id` with `role`.
fn first(store: &NodeStore, id: NodeId, role: Role) -> Option<NodeId> {
    if store.hidden(id) {
        return None;
    }
    if store.semantics(id).is_some_and(|s| s.role == role) {
        return Some(id);
    }
    let kids: Vec<NodeId> = store.arena().children(id).collect();
    kids.into_iter().find_map(|kid| first(store, kid, role))
}

/// The skeletons' row, and the shown size of what each holds.
fn skeleton_sizes(app: &DrivenApp<KitApp>) -> Vec<(f32, f32)> {
    let store = app.store();
    let column = app.root().unwrap();
    let row = store.arena().children(column).nth(1).unwrap();
    store
        .arena()
        .children(row)
        .map(|node| {
            let r = store.world(node);
            (r.w, r.h)
        })
        .collect()
}

#[test]
fn a_skeleton_takes_its_shape_s_size_on_an_axis_it_fits() {
    let app = run(&[]);
    let sizes = skeleton_sizes(&app);
    assert_eq!(sizes[0], (48.0, 48.0), "the circle as it is sized");
    assert_eq!(sizes[1], (200.0, 32.0), "two lines of text, a gap between");
    assert_eq!(sizes[2], (120.0, 16.0), "a block");
}

#[test]
fn a_placeholder_shows_its_skeleton_as_progress_until_loaded() {
    let app = run(&[]);
    let store = app.store();
    let root = app.root().unwrap();
    let progress = first(store, root, Role::ProgressIndicator).expect("the skeleton shows");
    assert_eq!(
        store.semantics(progress).unwrap().label.as_deref(),
        Some("Loading profile")
    );
    assert!(named(store, root, Role::Label, "Ada Lovelace").is_none());
    let load = mark_at(&app, 3);
    let app = run(&[click(load)]);
    let store = app.store();
    let root = app.root().unwrap();
    assert!(first(store, root, Role::ProgressIndicator).is_none());
    assert!(named(store, root, Role::Label, "Ada Lovelace").is_some());
}

#[test]
fn a_banner_s_action_and_close_button_run_its_events() {
    let app = run(&[]);
    let status = find(&app, Role::Status, "Saved");
    assert_eq!(
        app.store().semantics(status).unwrap().value.as_deref(),
        Some("All changes are saved")
    );
    let undo = middle_of(&app, find(&app, Role::Button, "Undo"));
    let app = run(&[click(undo)]);
    assert!(marked(&app, 0), "the action reported");
    assert!(!marked(&app, 1));
    let close = middle_of(&app, find(&app, Role::Button, "Dismiss"));
    let app = run(&[click(close)]);
    assert!(marked(&app, 1), "the close reported");
    assert!(named(app.store(), app.root().unwrap(), Role::Status, "Saved").is_none());
}

#[test]
fn an_empty_state_s_action_runs_its_event() {
    let app = run(&[]);
    let group = find(&app, Role::Group, "No mail");
    assert_eq!(
        app.store().semantics(group).unwrap().value.as_deref(),
        Some("Nothing has come yet")
    );
    let refresh = middle_of(&app, find(&app, Role::Button, "Refresh"));
    let app = run(&[click(refresh)]);
    assert!(marked(&app, 2), "the action reported");
}
