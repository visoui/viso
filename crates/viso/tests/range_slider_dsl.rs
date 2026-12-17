//! A view's `RangeSlider`: the framework builds its two thumbs inside it; a
//! drag writes the bound `ValueRange` back and runs the node's event, the
//! thumbs keeping their gap, and a range written from outside shows
//! without a report.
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
    Prices {
        state price = ValueRange { low: 100.0, high: 300.0 };
        state moves = 0;
        view {
            Column {
                width: 700dp;
                height: 400dp;
                padding: 20dp;
                gap: 16dp;
                Row {
                    gap: 10dp;
                    Text { width: 20dp; height: 20dp; visible: price.low == 250.0; }
                    Text { width: 20dp; height: 20dp; visible: moves > 0; }
                    Text {
                        width: 20dp; height: 20dp;
                        on click { price = ValueRange { low: 200.0, high: 260.0 }; }
                    }
                }
                RangeSlider {
                    width: 500dp;
                    label: "Price";
                    min: 0.0;
                    max: 500.0;
                    step: 10.0;
                    min_gap: 50.0;
                    thumb_labels: ["Min price", "Max price"];
                    bind value <=> price;
                    on changed(e) { moves += 1; }
                }
                RangeSlider { label: "Fit"; }
            }
        }
    }
}

struct PricesApp;

impl Application for PricesApp {
    fn new(cx: &mut AppCx) -> Self {
        cx.load_font(&include_bytes!("../../text/tests/fixtures/DejaVuSans-subset.ttf")[..]);
        PricesApp
    }

    fn window_config(&self) -> WindowConfig {
        WindowConfig {
            caption: false,
            ..Default::default()
        }
    }

    fn build(&mut self, cx: &mut BuildCx<'_>) {
        Prices::build(cx);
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

fn drag(from: (f32, f32), to: (f32, f32)) -> Vec<RawEvent> {
    let mut out = mouse(from, RawButtons::NONE, RawPhase::Moved);
    out.extend(mouse(from, RawButtons::PRIMARY, RawPhase::Down));
    out.extend(mouse(to, RawButtons::PRIMARY, RawPhase::Moved));
    out.extend(mouse(to, RawButtons::PRIMARY, RawPhase::Up));
    out.push(redraw());
    out
}

fn run(steps: &[Vec<RawEvent>]) -> DrivenApp<PricesApp> {
    let mut script = vec![redraw(), redraw()];
    for step in steps {
        script.extend(step.iter().cloned());
    }
    script.push(redraw());
    drive_scripted::<PricesApp>(script, STEP)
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

fn find(app: &DrivenApp<PricesApp>, role: Role, label: &str) -> NodeId {
    named(app.store(), app.root().unwrap(), role, label)
        .unwrap_or_else(|| panic!("nothing shows `{label}`"))
}

/// The value thumb `label` announces.
fn thumb(app: &DrivenApp<PricesApp>, label: &str) -> f32 {
    let id = find(app, Role::Slider, label);
    app.store().semantic_state(id).unwrap().value.unwrap()
}

/// Whether mark `which` of the row of marks shows.
fn marked(app: &DrivenApp<PricesApp>, which: usize) -> bool {
    let store = app.store();
    let column = app.root().unwrap();
    let row = store.arena().children(column).next().unwrap();
    !store.hidden(store.arena().children(row).nth(which).unwrap())
}

fn mark_at(app: &DrivenApp<PricesApp>, which: usize) -> (f32, f32) {
    let store = app.store();
    let column = app.root().unwrap();
    let row = store.arena().children(column).next().unwrap();
    let r = store.world(store.arena().children(row).nth(which).unwrap());
    (r.x + r.w * 0.5, r.y + r.h * 0.5)
}

/// Where value `v` of `0..=500` lies along the price slider's track.
fn along(app: &DrivenApp<PricesApp>, v: f32) -> (f32, f32) {
    let r = app.store().world(find(app, Role::Group, "Price"));
    (r.x + r.w * v / 500.0, r.y + r.h * 0.5)
}

#[test]
fn its_thumbs_are_named_sliders_on_a_track_its_node_sizes() {
    let app = run(&[]);
    assert_eq!(thumb(&app, "Min price"), 100.0);
    assert_eq!(thumb(&app, "Max price"), 300.0);
    let store = app.store();
    let price = store.world(find(&app, Role::Group, "Price"));
    assert_eq!(price.w, 500.0, "the node's width is the track's");
    let fit = store.world(find(&app, Role::Group, "Fit"));
    assert_eq!(
        (fit.w, fit.h),
        (160.0, 24.0),
        "an unsized one takes its own"
    );
}

#[test]
fn a_drag_writes_the_range_back_and_the_thumbs_keep_their_gap() {
    let app = run(&[]);
    let (from, to) = (along(&app, 100.0), along(&app, 480.0));
    let app = run(&[drag(from, to)]);
    assert_eq!(thumb(&app, "Min price"), 250.0, "fifty short of the upper");
    assert_eq!(thumb(&app, "Max price"), 300.0);
    assert!(marked(&app, 0), "written back");
    assert!(marked(&app, 1), "reported");
}

#[test]
fn a_range_written_from_outside_shows_without_a_report() {
    let app = run(&[]);
    let write = mark_at(&app, 2);
    let app = run(&[click(write)]);
    assert_eq!(thumb(&app, "Min price"), 200.0);
    assert_eq!(thumb(&app, "Max price"), 260.0);
    assert!(!marked(&app, 1), "a write from outside is not a move");
}
