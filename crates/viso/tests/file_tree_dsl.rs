//! A view's `FileTree`: its flat entries nested under their folders, the
//! keys selected and the folders open written back as the user changes
//! them and set as the view tells them, a file opened reported, a folder
//! with no entries yet asking for them as it first opens, and new entries
//! replacing the rows in place.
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
    Files {
        state files: List<TreeEntry> = [
            TreeEntry { key: 1, label: "src", folder: true },
            TreeEntry { key: 2, label: "main.rs", parent: Some(1) },
            TreeEntry { key: 3, label: "lib.rs", parent: Some(1) },
            TreeEntry { key: 4, label: "assets", folder: true, loaded: false },
            TreeEntry { key: 5, label: "README.md" },
        ]
        state picked: List<I64> = []
        state opened: List<I64> = [1]
        state shown: I64 = 0
        state loads = 0
        view {
            Column {
                width: 400dp
                height: 600dp
                FileTree(files) {
                    height: 300dp
                    label: "Files"
                    bind selected <=> picked
                    bind open <=> opened
                    on activated(key) { shown = key }
                    on load(key) {
                        loads += 1
                        files.push(TreeEntry { key: 6, label: "logo.svg", parent: Some(key) })
                    }
                }
                Text("Picked {picked.len()}") { width: 200dp; height: 20dp }
                Text("Open {opened.len()}") { width: 200dp; height: 20dp }
                Text("Shown {shown}") { width: 200dp; height: 20dp }
                Text("Loads {loads}") { width: 200dp; height: 20dp }
                Button("Open src") { on click { opened = [1] } }
                Button("Pick lib") { on click { picked = [3] } }
                Button("Rename") {
                    on click {
                        files = [
                            TreeEntry { key: 1, label: "src", folder: true },
                            TreeEntry { key: 2, label: "app.rs", parent: Some(1) },
                            TreeEntry { key: 3, label: "lib.rs", parent: Some(1) },
                            TreeEntry { key: 5, label: "README.md" },
                        ]
                    }
                }
            }
        }
    }
}

struct TreeApp;

impl Application for TreeApp {
    fn new(cx: &mut AppCx) -> Self {
        cx.load_font(&include_bytes!("../../text/tests/fixtures/DejaVuSans-subset.ttf")[..]);
        TreeApp
    }

    fn window_config(&self) -> WindowConfig {
        WindowConfig {
            caption: false,
            ..Default::default()
        }
    }

    fn build(&mut self, cx: &mut BuildCx<'_>) {
        Files::build(cx);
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
fn run(width: u32, steps: &[Vec<RawEvent>]) -> DrivenApp<TreeApp> {
    let mut script = vec![redraw()];
    script.extend(sized(width));
    for step in steps {
        script.extend(step.iter().cloned());
    }
    script.push(redraw());
    drive_scripted::<TreeApp>(script, STEP)
}

/// The node under `id` that `label` names.
fn find(store: &NodeStore, id: NodeId, label: &str) -> Option<NodeId> {
    if store.semantics(id).and_then(|s| s.label.as_deref()) == Some(label) {
        return Some(id);
    }
    let kids: Vec<NodeId> = store.arena().children(id).collect();
    kids.into_iter().find_map(|kid| find(store, kid, label))
}

fn node(app: &DrivenApp<TreeApp>, label: &str) -> NodeId {
    find(app.store(), app.root().expect("mounted"), label)
        .unwrap_or_else(|| panic!("nothing is labelled `{label}`"))
}

fn shows(app: &DrivenApp<TreeApp>, label: &str) -> bool {
    app.store().shows(node(app, label))
}

fn middle(app: &DrivenApp<TreeApp>, label: &str) -> (f32, f32) {
    let r = app.store().world(node(app, label));
    (r.x + r.w * 0.5, r.y + r.h * 0.5)
}

fn row(app: &DrivenApp<TreeApp>, label: &str) -> Option<NodeId> {
    fn walk(store: &NodeStore, id: NodeId, label: &str) -> Option<NodeId> {
        if store
            .semantics(id)
            .is_some_and(|s| s.role == Role::TreeItem && s.label.as_deref() == Some(label))
            && store.shows(id)
        {
            return Some(id);
        }
        let kids: Vec<NodeId> = store.arena().children(id).collect();
        kids.into_iter().find_map(|k| walk(store, k, label))
    }
    walk(app.store(), app.root()?, label)
}

fn selected(app: &DrivenApp<TreeApp>, label: &str) -> bool {
    let row = row(app, label).unwrap_or_else(|| panic!("no row `{label}`"));
    app.store()
        .semantic_state(row)
        .is_some_and(|s| s.selected == Some(true))
}

fn at_row(app: &DrivenApp<TreeApp>, label: &str) -> (f32, f32) {
    let r = app
        .store()
        .world(row(app, label).unwrap_or_else(|| panic!("no row `{label}`")));
    (r.x + r.w * 0.5, r.y + r.h * 0.5)
}

#[test]
fn entries_nest_under_their_folders_with_the_open_ones_shown() {
    let app = run(400, &[]);
    for label in ["src", "main.rs", "lib.rs", "assets", "README.md"] {
        assert!(row(&app, label).is_some(), "{label}");
    }
    let store = app.store();
    let (src, main) = (row(&app, "src").unwrap(), row(&app, "main.rs").unwrap());
    assert!(store.world(main).y > store.world(src).y, "under its folder");
    assert!(store.world(main).x >= store.world(src).x, "indented");
}

#[test]
fn the_user_selects_opens_and_activates_and_it_is_written_back() {
    let readme = at_row(&run(400, &[]), "README.md");
    let app = run(400, &[click(readme)]);
    assert!(selected(&app, "README.md"));
    assert!(shows(&app, "Picked 1"), "written back");
    let app = run(400, &[click(readme), key(Key::Enter)]);
    assert!(shows(&app, "Shown 5"), "the file opened");
    let src = at_row(&app, "src");
    let app = run(400, &[click(src), key(Key::Left)]);
    assert!(row(&app, "main.rs").is_none(), "closed");
    assert!(shows(&app, "Open 0"), "written back");
}

#[test]
fn the_view_sets_what_is_open_and_selected_without_a_report() {
    let src = at_row(&run(400, &[]), "src");
    let app = run(400, &[click(src), key(Key::Left)]);
    let open = middle(&app, "Open src");
    let app = run(400, &[click(src), key(Key::Left), click(open)]);
    assert!(row(&app, "main.rs").is_some(), "opened again");
    let pick = middle(&app, "Pick lib");
    let app = run(400, &[click(pick)]);
    assert!(selected(&app, "lib.rs"));
}

#[test]
fn a_folder_asks_for_its_entries_as_it_first_opens() {
    let assets = at_row(&run(400, &[]), "assets");
    let app = run(400, &[click(assets), key(Key::Right)]);
    assert!(shows(&app, "Loads 1"));
    let logo = row(&app, "logo.svg").expect("the entry that came");
    let store = app.store();
    assert!(store.world(logo).y > store.world(row(&app, "assets").unwrap()).y);
    // Closed and opened again, it does not ask again.
    let app = run(
        400,
        &[
            click(assets),
            key(Key::Right),
            key(Key::Left),
            key(Key::Right),
        ],
    );
    assert!(shows(&app, "Loads 1") && row(&app, "logo.svg").is_some());
}

#[test]
fn new_entries_replace_the_rows_keeping_what_is_open_and_selected() {
    let readme = at_row(&run(400, &[]), "README.md");
    let rename = middle(&run(400, &[]), "Rename");
    let app = run(400, &[click(readme), click(rename)]);
    assert!(row(&app, "app.rs").is_some() && row(&app, "main.rs").is_none());
    assert!(row(&app, "assets").is_none(), "gone");
    assert!(selected(&app, "README.md"), "still selected");
}
