//! A view's `Dock`: its `DockPanel` children stand in the splits and tab
//! groups its `layout` says, each titled on its tab. A press on a tab shows
//! its panel, a bar between a split's sides drags, a tab dragged onto a
//! group's edge splits the group, and each change is reported, the bound
//! layout written back; a layout the view sets rearranges the panels.
#![cfg(feature = "headless")]

use std::time::Duration;

use viso::__test_support::{DrivenApp, drive_scripted};
use viso::platform::{
    KeyCode as Key, Modifiers as RawModifiers, PointerButtons as RawButtons,
    PointerPhase as RawPhase, RawEvent, RawKey, RawPointer, WindowId,
};
use viso::prelude::*;
use viso::ui::{NodeId, NodeStore, Rect, Role, WindowConfig};

const STEP: Duration = Duration::from_millis(16);
const WIN: WindowId = WindowId(1);

viso::component! {
    Editor {
        state layout: DockLayout = DockLayout::split {
            axis: Axis::row,
            at: 0.25,
            first: DockLayout::tabs { panels: [0] },
            second: DockLayout::tabs { panels: [1, 2] },
        }
        state changes = 0
        view {
            Column {
                width: 800dp
                height: 600dp
                Dock {
                    height: 500dp
                    label: "Editor"
                    bind layout <=> layout
                    on changed(e) { changes += 1 }
                    DockPanel("Files") { Text("files") {} }
                    DockPanel("Main") { Text("main") {} }
                    DockPanel(if changes > 0 { "Notes*" } else { "Notes" }) { Text("notes") {} }
                }
                Row {
                    height: 20dp
                    gap: 10dp
                    Button("Gather") { on click { layout = DockLayout::tabs {} } }
                    Text { width: 20dp; height: 20dp; visible: changes == 1 }
                    Text {
                        width: 20dp
                        height: 20dp
                        visible: layout == DockLayout::split {
                            axis: Axis::row,
                            at: 0.25,
                            first: DockLayout::tabs { panels: [0] },
                            second: DockLayout::tabs { panels: [1, 2], selected: 1 },
                        }
                    }
                }
            }
        }
    }
}

struct EditorApp;

impl Application for EditorApp {
    fn new(cx: &mut AppCx) -> Self {
        cx.load_font(&include_bytes!("../../text/tests/fixtures/DejaVuSans-subset.ttf")[..]);
        EditorApp
    }

    fn window_config(&self) -> WindowConfig {
        WindowConfig {
            caption: false,
            ..Default::default()
        }
    }

    fn build(&mut self, cx: &mut BuildCx<'_>) {
        Editor::build(cx);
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

/// A press at `from`, a drag through the middle of the way, and a release
/// at `to`.
fn drag(from: (f32, f32), to: (f32, f32)) -> Vec<RawEvent> {
    let mut out = mouse(from, RawButtons::NONE, RawPhase::Moved);
    out.extend(mouse(from, RawButtons::PRIMARY, RawPhase::Down));
    let half = ((from.0 + to.0) * 0.5, (from.1 + to.1) * 0.5);
    out.extend(mouse(half, RawButtons::PRIMARY, RawPhase::Moved));
    out.extend(mouse(to, RawButtons::PRIMARY, RawPhase::Moved));
    out.extend(mouse(to, RawButtons::PRIMARY, RawPhase::Up));
    out.push(redraw());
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

fn run(steps: &[Vec<RawEvent>]) -> DrivenApp<EditorApp> {
    let mut script = vec![redraw(), redraw()];
    for step in steps {
        script.extend(step.iter().cloned());
    }
    script.push(redraw());
    drive_scripted::<EditorApp>(script, STEP)
}

/// The shown node under `id` with `role`, named `label` when one is given.
fn find(store: &NodeStore, id: NodeId, role: Role, label: Option<&str>) -> Vec<NodeId> {
    let mut out = Vec::new();
    let mut walk = vec![id];
    while let Some(at) = walk.pop() {
        if store.hidden(at) {
            continue;
        }
        if store
            .semantics(at)
            .is_some_and(|s| s.role == role && label.is_none_or(|l| s.label.as_deref() == Some(l)))
        {
            out.push(at);
        }
        let kids: Vec<NodeId> = store.arena().children(at).collect();
        walk.extend(kids.into_iter().rev());
    }
    out
}

fn tab(app: &DrivenApp<EditorApp>, title: &str) -> NodeId {
    let found = find(app.store(), app.root().unwrap(), Role::Tab, Some(title));
    *found.first().unwrap_or_else(|| panic!("no tab `{title}`"))
}

fn rect_of(app: &DrivenApp<EditorApp>, title: &str) -> Rect {
    app.store().world(tab(app, title))
}

/// Whether the tab `title` shows its panel.
fn selected(app: &DrivenApp<EditorApp>, title: &str) -> bool {
    app.store()
        .semantic_state(tab(app, title))
        .and_then(|s| s.selected)
        .unwrap_or(false)
}

/// The panel named `title`, shown.
fn panel(app: &DrivenApp<EditorApp>, title: &str) -> Option<NodeId> {
    find(
        app.store(),
        app.root().unwrap(),
        Role::TabPanel,
        Some(title),
    )
    .first()
    .copied()
}

fn middle(r: Rect) -> (f32, f32) {
    (r.x + r.w * 0.5, r.y + r.h * 0.5)
}

/// Mark `which` of the row under the dock: one change reported, or the
/// layout with Notes selected.
fn marked(app: &DrivenApp<EditorApp>, which: usize) -> bool {
    let store = app.store();
    let column = app.root().unwrap();
    let row = store.arena().children(column).nth(1).unwrap();
    !store.hidden(store.arena().children(row).nth(which + 1).unwrap())
}

fn gather(app: &DrivenApp<EditorApp>) -> (f32, f32) {
    let store = app.store();
    let row = store.arena().children(app.root().unwrap()).nth(1).unwrap();
    middle(store.world(store.arena().children(row).next().unwrap()))
}

#[test]
fn the_layout_places_the_panels_in_titled_tab_groups() {
    let app = run(&[]);
    let store = app.store();
    let dock = find(store, app.root().unwrap(), Role::Region, Some("Editor"));
    assert_eq!(dock.len(), 1, "the dock is a region named by its label");
    let files = rect_of(&app, "Files");
    let main = rect_of(&app, "Main");
    let notes = rect_of(&app, "Notes");
    assert!(files.x < 20.0, "Files leads the row: {files:?}");
    assert!(
        main.x > 190.0,
        "Main stands past a quarter of the row: {main:?}"
    );
    assert!(
        near(main.y, notes.y) && notes.x > main.x,
        "Main and Notes share a strip"
    );
    assert!(selected(&app, "Main") && !selected(&app, "Notes"));
    assert!(panel(&app, "Main").is_some() && panel(&app, "Notes").is_none());
    assert!(!marked(&app, 0) && !marked(&app, 1));
}

#[test]
fn a_press_on_a_tab_shows_its_panel_and_reports_once() {
    let first = run(&[]);
    let notes = middle(rect_of(&first, "Notes"));
    let app = run(&[click(notes)]);
    assert!(selected(&app, "Notes*") && !selected(&app, "Main"));
    assert!(panel(&app, "Notes*").is_some() && panel(&app, "Main").is_none());
    assert!(
        marked(&app, 0),
        "one change, the echo of the layout not another"
    );
    assert!(marked(&app, 1), "the layout written back selects Notes");
}

#[test]
fn the_arrow_keys_on_a_tab_show_the_one_beside_it() {
    let first = run(&[]);
    let main = middle(rect_of(&first, "Main"));
    // A press on the selected tab focuses it and changes nothing.
    let app = run(&[click(main), key(Key::Right)]);
    assert!(selected(&app, "Notes*"));
    assert!(marked(&app, 0) && marked(&app, 1));
}

#[test]
fn a_bar_drags_and_the_layout_follows() {
    let first = run(&[]);
    let bars = find(first.store(), first.root().unwrap(), Role::Separator, None);
    assert_eq!(bars.len(), 1, "one split, one bar");
    let bar = middle(first.store().world(bars[0]));
    let before = rect_of(&first, "Main").x;
    let app = run(&[drag(bar, (bar.0 + 100.0, bar.1))]);
    let after = rect_of(&app, "Main").x;
    assert!(
        near(after - before, 100.0),
        "Main moves with the bar: {before} -> {after}"
    );
    assert!(
        !marked(&app, 1),
        "the layout written back holds the new share"
    );
}

#[test]
fn a_tab_dragged_to_a_groups_edge_splits_it() {
    let first = run(&[]);
    let notes = middle(rect_of(&first, "Notes"));
    let files_panel = first.store().world(panel(&first, "Files").unwrap());
    // Near the bottom edge of the Files group.
    let to = (
        files_panel.x + files_panel.w * 0.5,
        files_panel.y + files_panel.h - 10.0,
    );
    let app = run(&[drag(notes, to)]);
    let files = rect_of(&app, "Files");
    let notes = rect_of(&app, "Notes*");
    assert!(
        near(files.x, notes.x),
        "Notes stands under Files: {files:?} {notes:?}"
    );
    assert!(notes.y > files.y + 100.0, "in its own group below");
    assert!(selected(&app, "Main"), "Main is left alone in its group");
    assert!(panel(&app, "Notes*").is_some() && panel(&app, "Files").is_some());
}

#[test]
fn a_layout_the_view_sets_gathers_every_panel() {
    let first = run(&[]);
    let app = run(&[click(gather(&first))]);
    let files = rect_of(&app, "Files");
    let main = rect_of(&app, "Main");
    let notes = rect_of(&app, "Notes");
    assert!(near(files.y, main.y) && near(main.y, notes.y), "one strip");
    assert!(files.x < main.x && main.x < notes.x, "in the panels' order");
    assert!(find(app.store(), app.root().unwrap(), Role::Separator, None).is_empty());
    assert!(!marked(&app, 0), "a layout the view sets is not reported");
}

fn near(a: f32, b: f32) -> bool {
    (a - b).abs() < 1.0
}
