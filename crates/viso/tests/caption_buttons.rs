//! The buttons of the caption the facade draws work the window: Minimize
//! takes it down, Maximize fills the screen and a second press brings it
//! back, Close closes it. Headless reports no system buttons, so the
//! caption draws its own, as on Windows and Linux.

use std::time::Duration;

use viso::__test_support::{DrivenApp, drive_scripted};
use viso::platform::{
    Modifiers, PointerButtons, PointerPhase, RawEvent, RawPointer, WindowId, WindowMode,
};
use viso::prelude::*;
use viso::ui::{NodeId, NodeStore, Role, Sizing};

const STEP: Duration = Duration::from_millis(16);
const WIN: WindowId = WindowId(1);

struct Plain;

impl Application for Plain {
    fn new(_cx: &mut AppCx) -> Self {
        Plain
    }

    fn build(&mut self, cx: &mut BuildCx<'_>) {
        cx.flex(
            viso::ui::FlexStyle {
                size: Sizing::fill(),
                ..viso::ui::FlexStyle::default()
            },
            |_cx| {},
        );
    }
}

/// The button under `id` that `label` names.
fn button(store: &NodeStore, id: NodeId, label: &str) -> Option<NodeId> {
    if store
        .semantics(id)
        .is_some_and(|s| s.role == Role::Button && s.label.as_deref() == Some(label))
    {
        return Some(id);
    }
    let kids: Vec<NodeId> = store.arena().children(id).collect();
    kids.into_iter().find_map(|kid| button(store, kid, label))
}

/// Clicks the caption's button `label`, and runs on a few frames.
fn press(app: &mut DrivenApp<Plain>, label: &str) {
    let store = app.store();
    let node = button(store, app.root().expect("a root"), label)
        .unwrap_or_else(|| panic!("the caption draws `{label}`"));
    let r = store.world(node);
    let (x, y) = (f64::from(r.x + r.w * 0.5), f64::from(r.y + r.h * 0.5));
    let pointer = |buttons, phase| {
        RawEvent::Pointer(RawPointer::mouse(
            WIN,
            x,
            y,
            buttons,
            Modifiers::default(),
            phase,
        ))
    };
    app.step(
        [
            pointer(PointerButtons::NONE, PointerPhase::Moved),
            RawEvent::RedrawRequested { window: WIN },
            pointer(PointerButtons::PRIMARY, PointerPhase::Down),
            RawEvent::RedrawRequested { window: WIN },
            pointer(PointerButtons::PRIMARY, PointerPhase::Up),
        ],
        2,
    );
    // A closed window has no frames to settle.
    if app.window_count() > 0 {
        app.settle(2);
    }
}

#[test]
fn the_caption_buttons_minimize_maximize_and_close_the_window() {
    let mut app = drive_scripted::<Plain>(vec![RawEvent::RedrawRequested { window: WIN }], STEP);
    assert_eq!(app.window_mode_at(0), Some(WindowMode::Normal));

    press(&mut app, "Maximize");
    assert_eq!(app.window_mode_at(0), Some(WindowMode::Maximized));
    press(&mut app, "Maximize");
    assert_eq!(
        app.window_mode_at(0),
        Some(WindowMode::Normal),
        "a second press restores it"
    );

    press(&mut app, "Minimize");
    assert_eq!(app.window_mode_at(0), Some(WindowMode::Minimized));

    press(&mut app, "Close");
    assert_eq!(app.window_count(), 0, "the window is gone");
}
