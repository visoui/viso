//! A curve editor driven through the facade: a drag carries a point 1:1,
//! held between its neighbours and the square, an end only up and down; a
//! press in the square adds a point; the arrows move the focused point,
//! Delete removes it; its semantics are a group of point sliders; it draws
//! its grid, curve and handles matching a blessed golden.

mod common;

use std::cell::{Cell, RefCell};

use common::*;
use viso::__test_support::{DrivenApp, drive_scripted};
use viso::platform::{KeyCode as Key, RawEvent};
use viso::prelude::*;
use viso::render::Rgba;
use viso::ui::{FlexStyle, Inset, NodeId, Sizing};
use viso::widgets::{ViewStyle, view};
use viso_editors::{CurveEditorHandle, CurvePoint, curve_editor};

thread_local! {
    static HEARD: RefCell<Vec<Vec<CurvePoint>>> = const { RefCell::new(Vec::new()) };
    static HANDLE: Cell<Option<CurveEditorHandle>> = const { Cell::new(None) };
}

fn heard() -> Vec<Vec<CurvePoint>> {
    HEARD.with(|h| std::mem::take(&mut *h.borrow_mut()))
}

struct App;

impl Application for App {
    fn new(_cx: &mut AppCx) -> Self {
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
                let h = curve_editor("Tone")
                    .points([
                        CurvePoint::new(0.0, 0.0),
                        CurvePoint::new(0.5, 0.5),
                        CurvePoint::new(1.0, 1.0),
                    ])
                    .size(Sizing::fixed(220.0, 220.0))
                    .on_change(|_, c| HEARD.with(|h| h.borrow_mut().push(c.points().to_vec())))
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

fn editor(app: &DrivenApp<App>) -> NodeId {
    app.store()
        .arena()
        .first_child(app.root().unwrap())
        .unwrap()
}

fn handle() -> CurveEditorHandle {
    HANDLE.with(|c| c.get()).unwrap()
}

/// The window point of curve point `(x, y)`: the square lies 10 in from
/// each side of the 220 square editor.
fn point(app: &DrivenApp<App>, x: f32, y: f32) -> (f32, f32) {
    within(
        app.store(),
        editor(app),
        10.0 + 200.0 * x,
        210.0 - 200.0 * y,
    )
}

fn rounded(points: &[CurvePoint]) -> Vec<(f32, f32)> {
    let r = |v: f32| (v * 1000.0).round() / 1000.0;
    points.iter().map(|p| (r(p.x), r(p.y))).collect()
}

#[test]
fn a_drag_carries_a_point_held_between_its_neighbours() {
    let app = run(&[]);
    let (a, b) = (point(&app, 0.5, 0.5), point(&app, 0.7, 0.8));
    let far = point(&app, 3.0, 2.0);
    let app = run(&[press(a), drag(b)]);
    assert_eq!(rounded(&handle().points(app.states()))[1], (0.7, 0.8));
    let seen = heard();
    assert_eq!(seen.len(), 1, "the drag's one move, at once");
    let app = run(&[press(a), drag(b), drag(far), release(far)]);
    assert_eq!(
        rounded(&handle().points(app.states())),
        [(0.0, 0.0), (0.99, 1.0), (1.0, 1.0)]
    );
    let end = point(&app, 0.0, 0.0);
    let up = point(&app, 0.4, 0.3);
    let app = run(&[press(end), drag(up), release(up)]);
    assert_eq!(
        rounded(&handle().points(app.states()))[0],
        (0.0, 0.3),
        "an end moves only up and down"
    );
    let sample = handle().sample(app.states(), 0.0).unwrap();
    assert!((sample - 0.3).abs() < 1e-5);
}

#[test]
fn a_press_in_the_square_adds_a_point_and_keys_move_and_remove_it() {
    let app = run(&[]);
    let p = point(&app, 0.25, 0.75);
    let app = run(&[click(p)]);
    assert_eq!(
        rounded(&handle().points(app.states())),
        [(0.0, 0.0), (0.25, 0.75), (0.5, 0.5), (1.0, 1.0)]
    );
    assert_eq!(handle().selected(app.states()), Some(1));
    let app = run(&[click(p), key(Key::Up), key_with(Key::Right, shift())]);
    assert_eq!(rounded(&handle().points(app.states()))[1], (0.35, 0.76));
    let app = run(&[click(p), key(Key::Delete)]);
    assert_eq!(handle().points(app.states()).len(), 3);
    let app = run(&[
        click(point(&app, 0.0, 0.0)),
        key(Key::Delete),
        key(Key::Insert),
    ]);
    assert_eq!(
        rounded(&handle().points(app.states())),
        [(0.0, 0.0), (0.25, 0.25), (0.5, 0.5), (1.0, 1.0)],
        "an end stays; Insert adds a point on the curve halfway to the next"
    );
}

#[test]
fn a_curve_editor_is_a_group_of_point_sliders() {
    let app = run(&[]);
    assert_eq!(
        semantics(app.store(), editor(&app)),
        "group \"Tone\"\n  slider \"Point 1\" value=\"0%, 0%\" at=0 1/3\n  slider \"Point 2\" value=\"50%, 50%\" at=50 2/3\n  slider \"Point 3\" value=\"100%, 100%\" at=100 3/3\n"
    );
}

#[test]
fn a_curve_editor_draws_its_grid_curve_and_handles_matching_golden() {
    let scene = view(ViewStyle {
        padding: Inset::all(10.0),
        size: Sizing::fill(),
        background: viso::ui::BoxStyle::solid(Rgba::new(0.97, 0.97, 0.98, 1.0)),
        ..Default::default()
    })
    .children(|cx| {
        curve_editor("Tone")
            .points([
                CurvePoint::new(0.0, 0.1),
                CurvePoint::new(0.3, 0.6),
                CurvePoint::new(0.65, 0.45),
                CurvePoint::new(1.0, 0.95),
            ])
            .size(Sizing::fixed(200.0, 200.0))
            .build(cx);
    });
    check_golden("curve", 220, 220, scene);
}
