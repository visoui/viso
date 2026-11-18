//! A step sequencer driven through the facade: a press switches a cell and
//! a drag paints every cell it passes to what the first became, those
//! between quick samples included; Shift with a press on a lit cell sets its
//! velocity; the keyboard moves the cursor and switches cells; the playhead
//! moves its layer; its semantics are a grid with a cursor cell; it draws its
//! cells matching a blessed golden.

mod common;

use std::cell::{Cell, RefCell};

use common::*;
use viso::__test_support::{DrivenApp, drive_scripted};
use viso::platform::{
    KeyCode as Key, Modifiers as RawModifiers, PointerButtons as RawButtons,
    PointerPhase as RawPhase, RawEvent,
};
use viso::prelude::*;
use viso::render::Rgba;
use viso::ui::{FlexStyle, Inset, NodeId, NodeStore, Sizing};
use viso::widgets::{ViewStyle, view};
use viso_editors::{SequencerHandle, step_sequencer};

thread_local! {
    static HEARD: RefCell<Vec<(usize, usize, f32)>> = const { RefCell::new(Vec::new()) };
    static HANDLE: Cell<Option<SequencerHandle>> = const { Cell::new(None) };
}

fn heard() -> Vec<(usize, usize, f32)> {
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
                let h = cx.handle::<SequencerHandle>();
                step_sequencer("Drums", ["Kick", "Snare", "Hat"], 8)
                    .pattern([(2, 7)])
                    .velocity(true)
                    .lit_velocity(0.8)
                    .on_change(move |ev, t, s, v| {
                        HEARD.with(|h| h.borrow_mut().push((t, s, v)));
                        // Each change shows the playhead on its step.
                        h.set_playhead(ev, Some(s));
                    })
                    .handle(h)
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

fn handle() -> SequencerHandle {
    HANDLE.with(|c| c.get()).unwrap()
}

/// The sequencer's track names, its grid and the grid's layers and cursor
/// cell.
fn parts(store: &NodeStore, root: NodeId) -> (NodeId, NodeId, Vec<NodeId>) {
    let row = store.arena().first_child(root).unwrap();
    let grid = store.arena().children(row).nth(1).unwrap();
    let kids = store.arena().children(grid).collect();
    (row, grid, kids)
}

/// The window point in the middle of cell `(track, step)`: cells of 22
/// with gaps of 4.
fn cell(app: &DrivenApp<App>, track: usize, step: usize) -> (f32, f32) {
    let (_, grid, _) = parts(app.store(), app.root().unwrap());
    within(
        app.store(),
        grid,
        step as f32 * 26.0 + 11.0,
        track as f32 * 26.0 + 11.0,
    )
}

fn lit(app: &DrivenApp<App>, track: usize) -> Vec<usize> {
    (0..8)
        .filter(|&s| handle().is_on(app.states(), track, s))
        .collect()
}

#[test]
fn a_press_switches_a_cell_and_a_drag_paints_what_it_became() {
    let app = run(&[]);
    let (a, b) = (cell(&app, 0, 1), cell(&app, 0, 6));
    let app = run(&[press(a), drag(b), release(b)]);
    assert_eq!(
        lit(&app, 0),
        [1, 2, 3, 4, 5, 6],
        "the cells between quick samples too"
    );
    let changes = heard();
    assert_eq!(changes.len(), 6);
    assert!(changes.iter().all(|&(t, _, v)| t == 0 && v == 0.8));
    let (c, d) = (cell(&app, 0, 3), cell(&app, 0, 4));
    let app = run(&[press(a), drag(b), release(b), press(c), drag(d), release(d)]);
    assert_eq!(lit(&app, 0), [1, 2, 5, 6], "a drag from a lit cell clears");
    let (_, _, kids) = parts(app.store(), app.root().unwrap());
    assert_eq!(
        app.store().focused(),
        Some(parts(app.store(), app.root().unwrap()).1)
    );
    assert_eq!(
        app.store().translate(kids[1]).x,
        4.0 * 26.0,
        "the playhead stands on the last step changed"
    );
    assert_eq!(handle().playhead(app.states()), Some(4));
}

#[test]
fn shift_and_a_press_on_a_lit_cell_sets_its_velocity() {
    let app = run(&[]);
    let (_, grid, _) = parts(app.store(), app.root().unwrap());
    let top = within(app.store(), grid, 7.0 * 26.0 + 11.0, 2.0 * 26.0 + 4.4);
    let shift = RawModifiers {
        shift: true,
        ..RawModifiers::default()
    };
    let down = RawEvent::Pointer(viso::platform::RawPointer::mouse(
        WIN,
        f64::from(top.0),
        f64::from(top.1),
        RawButtons::PRIMARY,
        shift,
        RawPhase::Down,
    ));
    let app = run(&[
        vec![
            mouse(top, RawButtons::NONE, RawPhase::Moved),
            down,
            redraw(),
        ],
        release(top),
    ]);
    let v = handle().velocity(app.states(), 2, 7);
    assert!((v - 0.8).abs() < 1e-3, "{v}");
    assert_eq!(
        handle()
            .pattern(app.states())
            .iter()
            .filter(|&&v| v > 0.0)
            .count(),
        1
    );
}

#[test]
fn the_keyboard_moves_the_cursor_and_switches_cells() {
    let app = run(&[]);
    let a = cell(&app, 0, 0);
    let app = run(&[
        click(a),
        key(Key::Right),
        key(Key::Right),
        key(Key::Down),
        key(Key::Space),
        key(Key::PageDown),
        key(Key::End),
        key(Key::Enter),
    ]);
    assert_eq!(handle().cursor(app.states()), Some((1, 7)));
    assert!((handle().velocity(app.states(), 1, 2) - 0.7).abs() < 1e-3);
    assert!(handle().is_on(app.states(), 1, 7));
    assert_eq!(lit(&app, 0), [0], "the click lit the cell it landed on");
}

#[test]
fn a_sequencer_is_a_grid_whose_cursor_cell_is_its_active_descendant() {
    let app = run(&[]);
    let (row, ..) = parts(app.store(), app.root().unwrap());
    assert_eq!(
        semantics(app.store(), row),
        "group\n  grid \"Drums\" extent=3x8 active\n    gridcell \"Kick, step 1\" checked=false place=0,0\n"
    );
}

#[test]
fn a_sequencer_draws_its_cells_as_one_batch_matching_golden() {
    let scene = view(ViewStyle {
        padding: Inset::all(10.0),
        size: Sizing::fill(),
        background: viso::ui::BoxStyle::solid(Rgba::new(0.97, 0.97, 0.98, 1.0)),
        ..Default::default()
    })
    .children(|cx| {
        step_sequencer("Drums", ["Kick", "Snare"], 8)
            .track_names(false)
            .velocity(true)
            .pattern([(0, 0), (0, 4), (1, 2), (1, 6)])
            .cell(0, 6, 0.4)
            .build(cx);
    });
    check_golden("sequencer", 228, 72, scene);
}
