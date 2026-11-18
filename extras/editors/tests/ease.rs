//! An ease editor driven through the facade: a drag carries a control point
//! 1:1, its time held to the square and its progress to the margin; the
//! arrows nudge the focused point; a preset button sets its curve; its
//! semantics are a group of two point sliders and the presets; it draws its
//! curve, arms and preview matching a blessed golden.

mod common;

use std::cell::{Cell, RefCell};

use common::*;
use viso::__test_support::{DrivenApp, drive_scripted};
use viso::math::CubicBezier;
use viso::platform::{KeyCode as Key, RawEvent};
use viso::prelude::*;
use viso::render::Rgba;
use viso::ui::{FlexStyle, Inset, NodeId, NodeStore, Sizing};
use viso::widgets::{ViewStyle, view};
use viso_editors::{EaseEditorHandle, EasePreset, ease_editor};

thread_local! {
    static HEARD: RefCell<Vec<CubicBezier>> = const { RefCell::new(Vec::new()) };
    static HANDLE: Cell<Option<EaseEditorHandle>> = const { Cell::new(None) };
}

fn heard() -> Vec<CubicBezier> {
    HEARD.with(|h| std::mem::take(&mut *h.borrow_mut()))
}

struct App;

impl Application for App {
    fn new(cx: &mut AppCx) -> Self {
        cx.load_font(
            &include_bytes!("../../../crates/text/tests/fixtures/DejaVuSans-subset.ttf")[..],
        );
        App
    }

    fn window_config(&self) -> viso::ui::WindowConfig {
        viso::ui::WindowConfig {
            caption: false,
            ..Default::default()
        }
    }

    fn build(&mut self, cx: &mut BuildCx<'_>) {
        cx.flex(
            FlexStyle {
                size: Sizing::fill(),
                padding: Inset::all(20.0),
                ..FlexStyle::default()
            },
            |cx| {
                let h = ease_editor("Entrance")
                    .value(CubicBezier::new(0.25, 0.1, 0.25, 1.0))
                    .presets([EasePreset::EaseIn, EasePreset::Linear])
                    .size(Sizing::fixed(220.0, 280.0))
                    .on_change(|_, c| HEARD.with(|h| h.borrow_mut().push(c)))
                    .build(cx);
                HANDLE.with(|c| c.set(Some(h)));
            },
        );
    }
}

fn run(steps: &[Vec<RawEvent>]) -> DrivenApp<App> {
    heard();
    drive_scripted::<App>(script(steps), STEP)
}

fn handle() -> EaseEditorHandle {
    HANDLE.with(|c| c.get()).unwrap()
}

/// The editor's column, its curve's canvas and the canvas's two marks.
fn parts(store: &NodeStore, root: NodeId) -> (NodeId, NodeId, Vec<NodeId>, Vec<NodeId>) {
    let column = store.arena().first_child(root).unwrap();
    let canvas = store.arena().first_child(column).unwrap();
    let marks = store.arena().children(canvas).skip(2).collect();
    let presets = store.arena().children(column).nth(1).unwrap();
    let buttons = store.arena().children(presets).collect();
    (column, canvas, marks, buttons)
}

/// The centre of node `id` where it is drawn.
fn centre(store: &NodeStore, id: NodeId) -> (f32, f32) {
    let r = store.world(id);
    (r.x + r.w * 0.5, r.y + r.h * 0.5)
}

fn near(a: f32, b: f32) -> bool {
    (a - b).abs() < 2e-3
}

#[test]
fn a_drag_carries_a_control_point_held_to_its_room() {
    let app = run(&[]);
    let (_, _, marks, _) = parts(app.store(), app.root().unwrap());
    let p1 = centre(app.store(), marks[0]);
    // The square is 196 across and 156 up: (280 - 24 - 22) / 1.5.
    let to = (p1.0 + 49.0, p1.1 - 39.0);
    let app = run(&[press(p1), drag(to)]);
    let c = handle().value(app.states()).unwrap();
    assert!(near(c.x1, 0.5) && near(c.y1, 0.35), "{c:?}");
    assert_eq!(heard().len(), 1, "it follows the pointer at once");
    let far = (p1.0 - 500.0, p1.1 - 900.0);
    let app = run(&[press(p1), drag(far), release(far)]);
    let c = handle().value(app.states()).unwrap();
    assert_eq!(
        (c.x1, c.y1),
        (0.0, 1.25),
        "time to the square, progress to the margin"
    );
    assert_eq!((c.x2, c.y2), (0.25, 1.0), "the other stays");
}

#[test]
fn the_arrows_nudge_the_focused_point_and_presets_set_the_curve() {
    let app = run(&[]);
    let (_, _, marks, buttons) = parts(app.store(), app.root().unwrap());
    let p2 = centre(app.store(), marks[1]);
    let app = run(&[click(p2), key(Key::Left), key_with(Key::Down, shift())]);
    let c = handle().value(app.states()).unwrap();
    assert!(near(c.x2, 0.24) && near(c.y2, 0.9), "{c:?}");
    assert_eq!(app.store().focused(), Some(marks[1]));
    let linear = centre(app.store(), buttons[1]);
    let app = run(&[click(linear)]);
    assert_eq!(
        handle().value(app.states()),
        Some(EasePreset::Linear.bezier())
    );
    assert_eq!(heard(), [EasePreset::Linear.bezier()]);
    let easing = handle().easing(app.states()).unwrap();
    assert!(near(easing.apply(0.3), 0.3));
}

#[test]
fn an_ease_editor_is_a_group_of_two_point_sliders_and_presets() {
    let app = run(&[]);
    let (column, ..) = parts(app.store(), app.root().unwrap());
    assert_eq!(
        semantics(app.store(), column),
        "group \"Entrance\"\n  group\n    slider \"Control point 1\" value=\"0.25, 0.10\" at=0\n    slider \"Control point 2\" value=\"0.25, 1.00\" at=1\n  group \"Presets\"\n    button \"Ease in\"\n      label \"Ease in\"\n    button \"Linear\"\n      label \"Linear\"\n"
    );
}

#[test]
fn an_ease_editor_draws_its_curve_arms_and_preview_matching_golden() {
    let scene = view(ViewStyle {
        padding: Inset::all(10.0),
        size: Sizing::fill(),
        background: viso::ui::BoxStyle::solid(Rgba::new(0.97, 0.97, 0.98, 1.0)),
        ..Default::default()
    })
    .children(|cx| {
        ease_editor("Bounce")
            .value(CubicBezier::new(0.3, -0.2, 0.6, 1.25))
            .size(Sizing::fixed(200.0, 260.0))
            .build(cx);
    });
    check_golden("ease", 220, 280, scene);
}
