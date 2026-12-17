//! A view's `Timeline` and `Icon`: a timeline lists its entries, each
//! announcing its title, time and state, and lists them again as they
//! change; an icon draws its glyph to fill its box, 16dp unless sized.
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
        state delivered = false
        view {
            Column {
                width: 900dp
                height: 600dp
                padding: 20dp
                gap: 16dp
                Row {
                    gap: 10dp
                    Text {
                        width: 20dp; height: 20dp
                        on click { delivered = true }
                    }
                }
                Timeline {
                    events: [
                        TimelineEntry { title: "Ordered", time: "Mon 9:12", state: TimelineState::done },
                        TimelineEntry { title: "Shipped", detail: "In transit", state: TimelineState::current },
                        TimelineEntry { title: "Delivered", state: if delivered { TimelineState::done } else { TimelineState::pending } },
                        TimelineEntry { title: "Reviewed" },
                    ]
                }
                Row {
                    gap: 8dp
                    Icon(check) { semantics.label: "Done" }
                    Icon(search) { width: 32dp; height: 32dp; tint: #e64980; semantics.label: "Search" }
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

fn mark_at(app: &DrivenApp<KitApp>, which: usize) -> (f32, f32) {
    let store = app.store();
    let column = app.root().unwrap();
    let row = store.arena().children(column).next().unwrap();
    middle_of(app, store.arena().children(row).nth(which).unwrap())
}

/// What the timeline's entry `title` announces.
fn entry(app: &DrivenApp<KitApp>, title: &str) -> String {
    let list = find(app, Role::List, "Timeline");
    let item = named(app.store(), list, Role::ListItem, title)
        .unwrap_or_else(|| panic!("no entry `{title}`"));
    app.store()
        .semantics(item)
        .unwrap()
        .value
        .clone()
        .unwrap_or_default()
}

#[test]
fn a_timeline_lists_its_entries_and_lists_them_again_as_they_change() {
    let app = run(&[]);
    assert_eq!(entry(&app, "Ordered"), "Mon 9:12, done");
    assert_eq!(entry(&app, "Shipped"), "current");
    assert_eq!(entry(&app, "Delivered"), "pending");
    assert_eq!(entry(&app, "Reviewed"), "pending", "an entry's defaults");
    let deliver = mark_at(&app, 0);
    let app = run(&[click(deliver)]);
    assert_eq!(entry(&app, "Delivered"), "done");
}

#[test]
fn an_icon_draws_its_glyph_to_fill_its_box() {
    let app = run(&[]);
    let store = app.store();
    let done = find(&app, Role::Image, "Done");
    let search = find(&app, Role::Image, "Search");
    let (a, b) = (store.world(done), store.world(search));
    assert_eq!((a.w, a.h), (16.0, 16.0), "a glyph's own side");
    assert_eq!((b.w, b.h), (32.0, 32.0), "as it is sized");
    for icon in [done, search] {
        let drawing = store.drawing(icon).expect("a drawing");
        assert_eq!((drawing.extent().x, drawing.extent().y), (16.0, 16.0));
    }
}
