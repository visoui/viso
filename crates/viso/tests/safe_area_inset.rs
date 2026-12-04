//! A full-screen host (mobile, a browser tab) draws no caption and keeps the
//! app's content clear of system UI: the facade pads the window root by the
//! reported safe area, and its bottom edge by the on-screen keyboard when
//! that is taller.

use std::time::Duration;

use viso::__test_support::{drive_scripted, drive_scripted_full_screen};
use viso::platform::{
    LogicalInsets, Modifiers as RawModifiers, PointerButtons as RawButtons,
    PointerPhase as RawPhase, RawEvent, RawPointer, WindowId,
};
use viso::prelude::*;
use viso::ui::{Axis, FlexStyle, NodeId, NodeStore, ScrollStyle, Sizing};
use viso::widgets::text_input;

const STEP: Duration = Duration::from_millis(16);
const WINDOW: WindowId = WindowId(1);

struct BareApp;

impl Application for BareApp {
    fn new(_cx: &mut AppCx) -> Self {
        BareApp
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

fn redraw() -> RawEvent {
    RawEvent::RedrawRequested { window: WINDOW }
}

fn resize() -> RawEvent {
    RawEvent::Resized {
        window: WINDOW,
        width: 400,
        height: 800,
    }
}

fn safe_area() -> RawEvent {
    RawEvent::SafeAreaChanged {
        window: WINDOW,
        insets: LogicalInsets {
            top: 47.0,
            left: 0.0,
            bottom: 34.0,
            right: 0.0,
        },
    }
}

fn only_child(store: &NodeStore, parent: NodeId) -> NodeId {
    let arena = store.arena();
    let child = arena
        .first_child(parent)
        .expect("the root wraps the app's content");
    assert!(arena.next_sibling(child).is_none());
    child
}

#[test]
fn content_is_inset_by_the_safe_area_without_a_caption() {
    let app = drive_scripted_full_screen::<BareApp>(vec![resize(), safe_area(), redraw()], STEP);
    let store = app.store();
    let root = app.root().expect("launch window declares a root");
    let body = store.world(only_child(store, root));
    assert!(store.semantics(root).is_none(), "no caption band");
    assert_eq!(body.y, 47.0);
    assert_eq!(body.h, 800.0 - 47.0 - 34.0);
}

#[test]
fn the_keyboard_raises_the_bottom_edge() {
    let keyboard = RawEvent::KeyboardInsetChanged {
        window: WINDOW,
        height: 300.0,
    };
    let app = drive_scripted_full_screen::<BareApp>(
        vec![resize(), safe_area(), redraw(), keyboard, redraw()],
        STEP,
    );
    let store = app.store();
    let root = app.root().expect("launch window declares a root");
    let body = store.world(only_child(store, root));
    assert_eq!(body.y, 47.0);
    assert_eq!(body.h, 800.0 - 47.0 - 300.0);
}

/// A page that scrolls, with a field below what the keyboard leaves of it.
struct FormApp;

impl Application for FormApp {
    fn new(cx: &mut AppCx) -> Self {
        cx.load_font(&include_bytes!("../../text/tests/fixtures/DejaVuSans-subset.ttf")[..]);
        FormApp
    }

    fn build(&mut self, cx: &mut BuildCx<'_>) {
        let spacer = || FlexStyle {
            size: Sizing::fixed(400.0, 600.0),
            ..FlexStyle::default()
        };
        cx.scroll(
            ScrollStyle {
                size: Sizing::fill(),
                ..ScrollStyle::default()
            },
            |cx| {
                cx.flex(
                    FlexStyle {
                        axis: Axis::Column,
                        ..FlexStyle::default()
                    },
                    |cx| {
                        cx.flex(spacer(), |_| {});
                        text_input("Name")
                            .size(Sizing::fixed(160.0, 30.0))
                            .build(cx);
                        cx.flex(spacer(), |_| {});
                    },
                );
            },
        );
    }
}

fn tap(x: f64, y: f64, phase: RawPhase) -> RawEvent {
    let buttons = if phase == RawPhase::Down {
        RawButtons::PRIMARY
    } else {
        RawButtons::NONE
    };
    RawEvent::Pointer(RawPointer::mouse(
        WINDOW,
        x,
        y,
        buttons,
        RawModifiers::default(),
        phase,
    ))
}

#[test]
fn the_field_typed_into_is_scrolled_above_the_keyboard() {
    // The field sits 600 points into the page, under the safe area's 47:
    // tapped there, then covered by a 300-point keyboard.
    let keyboard = RawEvent::KeyboardInsetChanged {
        window: WINDOW,
        height: 300.0,
    };
    let app = drive_scripted_full_screen::<FormApp>(
        vec![
            resize(),
            safe_area(),
            redraw(),
            tap(80.0, 47.0 + 615.0, RawPhase::Down),
            tap(80.0, 47.0 + 615.0, RawPhase::Up),
            redraw(),
            keyboard,
            redraw(),
            redraw(),
        ],
        STEP,
    );
    let store = app.store();
    let field = store.focused().expect("the tap focuses the field");
    let at = store.world(field);
    assert!(
        at.y >= 47.0 && at.y + at.h <= 800.0 - 300.0,
        "the field at {at:?} is out of the 47..500 band the keyboard leaves"
    );
}

#[test]
fn a_framed_window_ignores_the_safe_area() {
    let app = drive_scripted::<BareApp>(vec![safe_area(), redraw()], STEP);
    let store = app.store();
    let root = app.root().expect("launch window declares a root");
    // The desktop wrap: caption band first, body second.
    let caption = store.arena().first_child(root);
    assert!(caption.is_some_and(|c| store.semantics(c).is_some()));
}

struct EdgeToEdge;

impl Application for EdgeToEdge {
    fn new(_cx: &mut AppCx) -> Self {
        EdgeToEdge
    }
    fn window_config(&self) -> WindowConfig {
        WindowConfig {
            edge_to_edge: true,
            ..WindowConfig::default()
        }
    }
    fn build(&mut self, cx: &mut BuildCx<'_>) {
        BareApp.build(cx);
    }
}

#[test]
fn an_edge_to_edge_window_gives_its_content_the_whole_window() {
    let app = drive_scripted_full_screen::<EdgeToEdge>(vec![resize(), safe_area(), redraw()], STEP);
    let store = app.store();
    let root = app.root().expect("launch window declares a root");
    let body = store.world(only_child(store, root));
    assert_eq!((body.y, body.h), (0.0, 800.0));
    let env = app.states().env().environment();
    assert_eq!((env.safe_area.top, env.safe_area.bottom), (47.0, 34.0));
}

/// An app that draws its own title bar, or the framework's caption.
struct TitleBar<const CAPTION: bool>;

impl<const CAPTION: bool> Application for TitleBar<CAPTION> {
    fn new(_cx: &mut AppCx) -> Self {
        TitleBar
    }
    fn window_config(&self) -> WindowConfig {
        WindowConfig {
            caption: CAPTION,
            ..WindowConfig::default()
        }
    }
    fn build(&mut self, cx: &mut BuildCx<'_>) {
        BareApp.build(cx);
    }
}

/// The traffic lights: 12dp from the left and 6dp from the top, 16dp tall,
/// so the bar that centres them is 28dp.
fn buttons() -> RawEvent {
    RawEvent::WindowChromeGeom {
        window: WINDOW,
        buttons_rect: viso::platform::LogicalRect::new(12.0, 6.0, 52.0, 16.0),
    }
}

fn fullscreen(on: bool) -> RawEvent {
    RawEvent::FullscreenChanged {
        window: WINDOW,
        fullscreen: on,
    }
}

fn top(script: Vec<RawEvent>, caption: bool) -> f32 {
    if caption {
        let app = drive_scripted::<TitleBar<true>>(script, STEP);
        app.states().env().environment().safe_area.top
    } else {
        let app = drive_scripted::<TitleBar<false>>(script, STEP);
        app.states().env().environment().safe_area.top
    }
}

#[test]
fn the_bar_under_the_window_buttons_is_outside_an_app_drawn_title_bar_s_safe_area() {
    assert_eq!(top(vec![buttons(), redraw()], false), 28.0);
    // Full screen, the system shows the buttons in a bar of its own.
    assert_eq!(top(vec![buttons(), fullscreen(true), redraw()], false), 0.0);
    assert_eq!(
        top(
            vec![buttons(), fullscreen(true), fullscreen(false), redraw()],
            false
        ),
        28.0
    );
    // The framework's caption lies between the buttons and the content.
    assert_eq!(top(vec![buttons(), redraw()], true), 0.0);
    // No buttons over the content, no bar.
    assert_eq!(top(vec![redraw()], false), 0.0);
}
