//! A view's `DataGrid`: its rows' text under its columns, a press on a
//! sortable header sorting the rows without the view, and every row it
//! reports — selected or activated — the data row's place in `rows`. The
//! rows selected are written back and set as the view tells them; new rows
//! keep the sort and the selection.
#![cfg(feature = "headless")]

use std::time::Duration;

use viso::__test_support::{DrivenApp, drive_scripted};
use viso::platform::{
    KeyCode as Key, Modifiers as RawModifiers, PointerButtons as RawButtons,
    PointerPhase as RawPhase, RawEvent, RawKey, RawPointer, WindowId,
};
use viso::prelude::*;
use viso::ui::{NodeId, NodeStore, Role, WindowConfig};

const STEP: Duration = Duration::from_millis(16);
const WIN: WindowId = WindowId(1);

viso::component! {
    Orders {
        state rows: List<List<String>> = [
            ["Ada", "Lisbon", "30"],
            ["Chen", "Osaka", "4"],
            ["Brook", "Lagos", "200"],
        ]
        state picked: List<I64> = []
        state sorts = 0
        state descending = false
        state opened: I64 = -1
        view {
            Column {
                width: 600dp
                height: 600dp
                DataGrid(rows) {
                    height: 200dp
                    label: "Orders"
                    columns: [
                        GridColumn { title: "Name", width: 120dp, sortable: true },
                        GridColumn { title: "City", width: 120dp },
                        GridColumn { title: "Total", width: 100dp, sortable: true, align: TextAlign::end },
                    ]
                    bind selected <=> picked
                    on sorted(s) { sorts += 1; descending = s.descending }
                    on activated(cell) { opened = cell.row }
                }
                Text("Picked {picked.len()} {if picked.len() > 0 { picked[0] } else { -1 }}") { width: 300dp; height: 20dp }
                Text("Sorts {sorts} {descending}") { width: 300dp; height: 20dp }
                Text("Opened {opened}") { width: 300dp; height: 20dp }
                Button("Pick last") { on click { picked = [2] } }
                Button("More") { on click { rows.push(["Abe", "Oslo", "1"]) } }
            }
        }
    }
}

struct GridApp;

impl Application for GridApp {
    fn new(cx: &mut AppCx) -> Self {
        cx.load_font(&include_bytes!("../../text/tests/fixtures/DejaVuSans-subset.ttf")[..]);
        GridApp
    }

    fn window_config(&self) -> WindowConfig {
        WindowConfig {
            caption: false,
            ..Default::default()
        }
    }

    fn build(&mut self, cx: &mut BuildCx<'_>) {
        Orders::build(cx);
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
    out.extend([redraw(), redraw()]);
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

fn sized(width: u32) -> Vec<RawEvent> {
    vec![
        RawEvent::Resized {
            window: WIN,
            width,
            height: 600,
        },
        redraw(),
        redraw(),
    ]
}

/// The window `width` wide, then `steps`.
fn run(width: u32, steps: &[Vec<RawEvent>]) -> DrivenApp<GridApp> {
    let mut script = vec![redraw()];
    script.extend(sized(width));
    for step in steps {
        script.extend(step.iter().cloned());
    }
    script.push(redraw());
    drive_scripted::<GridApp>(script, STEP)
}

/// The node under `id` that `label` names.
fn find(store: &NodeStore, id: NodeId, label: &str) -> Option<NodeId> {
    if store.semantics(id).and_then(|s| s.label.as_deref()) == Some(label) {
        return Some(id);
    }
    let kids: Vec<NodeId> = store.arena().children(id).collect();
    kids.into_iter().find_map(|kid| find(store, kid, label))
}

fn node(app: &DrivenApp<GridApp>, label: &str) -> NodeId {
    find(app.store(), app.root().expect("mounted"), label)
        .unwrap_or_else(|| panic!("nothing is labelled `{label}`"))
}

fn shows(app: &DrivenApp<GridApp>, label: &str) -> bool {
    app.store().shows(node(app, label))
}

fn middle(app: &DrivenApp<GridApp>, label: &str) -> (f32, f32) {
    let r = app.store().world(node(app, label));
    (r.x + r.w * 0.5, r.y + r.h * 0.5)
}

/// The shown node whose semantics name it `text`, its centre.
fn at(app: &DrivenApp<GridApp>, text: &str) -> (f32, f32) {
    middle(app, text)
}

/// The cells' text, row by row from the top, as shown.
fn shown_rows(app: &DrivenApp<GridApp>) -> Vec<String> {
    fn walk(store: &NodeStore, id: NodeId, out: &mut Vec<(f32, NodeId)>) {
        if store.semantics(id).is_some_and(|s| s.role == Role::Row) && store.shows(id) {
            out.push((store.world(id).y, id));
            return;
        }
        let kids: Vec<NodeId> = store.arena().children(id).collect();
        for kid in kids {
            walk(store, kid, out);
        }
    }
    fn text(store: &NodeStore, id: NodeId, out: &mut Vec<String>) {
        if let Some(label) = store.semantics(id).and_then(|s| s.label.clone())
            && store.semantics(id).is_some_and(|s| s.role == Role::Label)
        {
            out.push(label);
        }
        let kids: Vec<NodeId> = store.arena().children(id).collect();
        for kid in kids {
            text(store, kid, out);
        }
    }
    let store = app.store();
    let mut rows = Vec::new();
    walk(store, app.root().expect("mounted"), &mut rows);
    rows.sort_by(|a, b| a.0.total_cmp(&b.0));
    rows.iter()
        .map(|&(_, row)| {
            let mut cells = Vec::new();
            text(store, row, &mut cells);
            cells.join(" ")
        })
        .filter(|r| !r.is_empty())
        .collect()
}

#[test]
fn the_rows_show_under_their_columns() {
    let app = run(800, &[]);
    let rows = shown_rows(&app);
    assert_eq!(
        rows[1..],
        ["Ada Lisbon 30", "Chen Osaka 4", "Brook Lagos 200"],
        "{rows:?}"
    );
}

#[test]
fn a_header_sorts_the_rows_and_a_selection_stays_its_data_row() {
    let ada = at(&run(800, &[]), "Ada");
    let total = at(&run(800, &[]), "Total");
    let app = run(800, &[click(ada), click(total)]);
    let rows = shown_rows(&app);
    assert_eq!(
        rows[1..],
        ["Chen Osaka 4", "Ada Lisbon 30", "Brook Lagos 200"],
        "by number: {rows:?}"
    );
    assert!(shows(&app, "Sorts 1 false"));
    assert!(shows(&app, "Picked 1 0"), "Ada, data row 0");
    let app = run(800, &[click(ada), click(total), click(total)]);
    assert!(shows(&app, "Sorts 2 true"), "the other way");
    assert_eq!(shown_rows(&app)[1], "Brook Lagos 200");
    // Ada, second now, is the row Enter activates: data row 0.
    let sorted = run(800, &[click(ada), click(total)]);
    let ada = at(&sorted, "Ada");
    let app = run(
        800,
        &[click(ada), click(total), click(ada), key(Key::Enter)],
    );
    assert!(shows(&app, "Opened 0"));
}

#[test]
fn the_view_selects_and_new_rows_keep_the_sort() {
    let pick = at(&run(800, &[]), "Pick last");
    let app = run(800, &[click(pick)]);
    let selected = |app: &DrivenApp<GridApp>| {
        let store = app.store();
        let mut found = Vec::new();
        fn walk(store: &NodeStore, id: NodeId, out: &mut Vec<NodeId>) {
            if store.semantics(id).is_some_and(|s| s.role == Role::Row)
                && store
                    .semantic_state(id)
                    .is_some_and(|s| s.selected == Some(true))
            {
                out.push(id);
            }
            let kids: Vec<NodeId> = store.arena().children(id).collect();
            for kid in kids {
                walk(store, kid, out);
            }
        }
        walk(store, app.root().unwrap(), &mut found);
        found.len()
    };
    assert_eq!(selected(&app), 1, "Brook");
    let total = at(&app, "Total");
    let more = at(&app, "More");
    let app = run(800, &[click(pick), click(total), click(more)]);
    let rows = shown_rows(&app);
    assert_eq!(
        rows[1..],
        [
            "Abe Oslo 1",
            "Chen Osaka 4",
            "Ada Lisbon 30",
            "Brook Lagos 200"
        ],
        "sorted still: {rows:?}"
    );
    assert_eq!(selected(&app), 1, "Brook still");
}
