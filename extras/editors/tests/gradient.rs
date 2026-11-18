//! A gradient editor driven through the facade: a press on a handle picks
//! its stop up and a drag carries it 1:1, past a neighbour; a press on the
//! bar adds a stop coloured as the ramp is there; a stop dragged off the
//! editor is removed when let go there; the arrows move the focused stop,
//! Delete removes it; its semantics are a group of sliders; it draws its
//! ramp, checkerboard and handles matching a blessed golden.

mod common;

use std::cell::{Cell, RefCell};

use common::*;
use viso::__test_support::{DrivenApp, drive_scripted};
use viso::platform::KeyCode as Key;
use viso::prelude::*;
use viso::render::Rgba;
use viso::ui::{FlexStyle, Inset, NodeId, Sizing};
use viso::widgets::{ViewStyle, view};
use viso_editors::{GradientEditorHandle, GradientStop, gradient_editor};

const RED: Rgba = Rgba::new(1.0, 0.0, 0.0, 1.0);
const BLUE: Rgba = Rgba::new(0.0, 0.0, 1.0, 1.0);

thread_local! {
    static HEARD: RefCell<Vec<Vec<GradientStop>>> = const { RefCell::new(Vec::new()) };
    static SELECTED: Cell<Option<Option<usize>>> = const { Cell::new(None) };
    static HANDLE: Cell<Option<GradientEditorHandle>> = const { Cell::new(None) };
}

fn heard() -> Vec<Vec<GradientStop>> {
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
                let h = gradient_editor("Fill")
                    .stops([GradientStop::new(0.0, RED), GradientStop::new(1.0, BLUE)])
                    .size(Sizing::fixed(300.0, 56.0))
                    .on_change(|_, stops| HEARD.with(|h| h.borrow_mut().push(stops.to_vec())))
                    .on_select(|_, i| SELECTED.with(|s| s.set(Some(i))))
                    .build(cx);
                HANDLE.with(|c| c.set(Some(h)));
            },
        );
    }
}

fn run(steps: &[Vec<viso::platform::RawEvent>]) -> DrivenApp<App> {
    heard();
    SELECTED.with(|s| s.set(None));
    drive_scripted::<App>(script(steps), STEP)
}

fn editor(app: &DrivenApp<App>) -> NodeId {
    app.store()
        .arena()
        .first_child(app.root().unwrap())
        .unwrap()
}

fn handle() -> GradientEditorHandle {
    HANDLE.with(|c| c.get()).unwrap()
}

/// The window point of a stop at `t` along the ramp's handles: the ramp
/// runs from 10 to 290 across the editor, the handles 12 under the bar.
fn handle_at(app: &DrivenApp<App>, t: f32) -> (f32, f32) {
    within(app.store(), editor(app), 10.0 + 280.0 * t, 56.0 - 12.0)
}

fn bar_at(app: &DrivenApp<App>, t: f32) -> (f32, f32) {
    within(app.store(), editor(app), 10.0 + 280.0 * t, 16.0)
}

fn ats(stops: &[GradientStop]) -> Vec<f32> {
    stops
        .iter()
        .map(|s| (s.at * 1000.0).round() / 1000.0)
        .collect()
}

#[test]
fn a_drag_carries_a_stop_with_the_pointer_past_its_neighbour() {
    let app = run(&[]);
    let (a, b, c) = (
        handle_at(&app, 0.0),
        handle_at(&app, 0.5),
        handle_at(&app, 1.0),
    );
    let d = handle_at(&app, 0.25);
    let app = run(&[
        press(a),
        drag(b),
        release(b),
        press(c),
        drag(d),
        drag((d.0, d.1 + 10.0)),
        release(d),
    ]);
    let stops = handle().stops(app.states());
    assert_eq!(ats(&stops), [0.25, 0.5]);
    assert_eq!(stops[0].color, BLUE, "the blue stop passed the red one");
    let seen = heard();
    assert_eq!(
        seen.len(),
        2,
        "one change per move, none for a move that stays"
    );
    assert_eq!(ats(&seen[0]), [0.5, 1.0], "it follows the pointer at once");
    assert_eq!(handle().selected(app.states()), Some(0));
    let marks: Vec<NodeId> = app.store().arena().children(editor(&app)).skip(2).collect();
    assert_eq!(
        app.store().focused(),
        Some(marks[0]),
        "the focus follows the stop"
    );
}

#[test]
fn a_press_on_the_bar_adds_a_stop_coloured_as_the_ramp_is_there() {
    let app = run(&[]);
    let p = bar_at(&app, 0.25);
    let app = run(&[click(p)]);
    let stops = handle().stops(app.states());
    assert_eq!(ats(&stops), [0.0, 0.25, 1.0]);
    let mid = stops[1].color;
    assert!(
        (mid.r - 0.75).abs() < 1e-3 && (mid.b - 0.25).abs() < 1e-3,
        "{mid:?}"
    );
    assert_eq!(heard().len(), 1);
    assert_eq!(SELECTED.with(|s| s.get()), Some(Some(1)));
}

#[test]
fn a_stop_dragged_off_is_removed_when_let_go_there() {
    let app = run(&[]);
    let p = bar_at(&app, 0.5);
    let off = (p.0, p.1 + 200.0);
    let app = run(&[press(p), drag(off), release(off)]);
    let stops = handle().stops(app.states());
    assert_eq!(ats(&stops), [0.0, 1.0], "added, then taken off");
    let back = run(&[press(p), drag(off), drag(p), release(p)]);
    assert_eq!(
        ats(&handle().stops(back.states())),
        [0.0, 0.5, 1.0],
        "brought back"
    );
    let ends = run(&[press(handle_at(&back, 0.0)), drag(off), release(off)]);
    assert_eq!(handle().stops(ends.states()).len(), 2, "two stops stay");
}

#[test]
fn the_arrows_move_the_focused_stop_and_delete_removes_it() {
    let app = run(&[]);
    let a = handle_at(&app, 0.0);
    let app = run(&[
        click(a),
        key(Key::Right),
        key_with(Key::Right, shift()),
        key(Key::Insert),
    ]);
    let stops = handle().stops(app.states());
    assert_eq!(ats(&stops), [0.11, 0.555, 1.0]);
    let app = run(&[
        click(a),
        key(Key::Right),
        key_with(Key::Right, shift()),
        key(Key::Insert),
        key(Key::Delete),
        key(Key::End),
    ]);
    let stops = handle().stops(app.states());
    assert_eq!(ats(&stops), [0.11, 1.0]);
    assert_eq!(stops[1].color, BLUE);
}

#[test]
fn a_gradient_editor_is_a_group_of_stop_sliders() {
    let app = run(&[]);
    let text = semantics(app.store(), editor(&app));
    assert_eq!(
        text,
        "group \"Fill\"\n  slider \"Stop 1, #FF0000FF\" at=0 1/2\n  slider \"Stop 2, #0000FFFF\" at=100 2/2\n"
    );
}

#[test]
fn a_gradient_editor_draws_its_ramp_and_handles_matching_golden() {
    let scene = view(ViewStyle {
        padding: Inset::all(12.0),
        size: Sizing::fill(),
        background: viso::ui::BoxStyle::solid(Rgba::new(0.97, 0.97, 0.98, 1.0)),
        ..Default::default()
    })
    .children(|cx| {
        gradient_editor("Fill")
            .stops([
                GradientStop::new(0.0, RED),
                GradientStop::new(0.4, Rgba::new(1.0, 0.8, 0.0, 0.5)),
                GradientStop::new(1.0, BLUE),
            ])
            .size(Sizing::fixed(296.0, 56.0))
            .build(cx);
    });
    check_golden("gradient", 320, 80, scene);
}
