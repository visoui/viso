//! A view's `CommandPalette`: `open` shows it over the window, its field
//! taking the focus; typing narrows the commands; Enter or a click runs one,
//! reporting `triggered` with its id, and the palette closes itself —
//! `open_changed` writes `open` back. Escape and a press outside close it
//! too, running nothing. A command's shortcut runs it anywhere in the
//! window, and a disabled one is neither listed nor run.
#![cfg(feature = "headless")]

use std::time::Duration;

use viso::__test_support::{DrivenApp, drive_scripted};
use viso::platform::{
    KeyCode as Key, Modifiers as RawModifiers, PointerButtons as RawButtons,
    PointerPhase as RawPhase, RawEvent, RawKey, RawPointer, RawText, WindowId,
};
use viso::prelude::*;
use viso::ui::{NodeId, NodeStore, Role, WindowConfig};

const STEP: Duration = Duration::from_millis(16);
const WIN: WindowId = WindowId(1);

viso::component! {
    Editor {
        state open = false
        state ran = "none"
        state runs = 0
        view {
            Stack {
                width: fill
                height: fill
                Column {
                    width: fill
                    height: fill
                    Button("Commands") { on click { open = true } }
                    Text("Ran {ran} {runs}") { width: 300dp; height: 20dp }
                    Text("Open {open}") { width: 300dp; height: 20dp }
                }
                CommandPalette {
                    bind open <=> open
                    placeholder: "Search commands"
                    label: "Editor commands"
                    commands: [
                        PaletteCommand { id: "file.save", title: "Save", category: "File", shortcut: Some(KeyChord { key: Key::function(2) }) },
                        PaletteCommand { id: "file.save_all", title: "Save All", category: "File" },
                        PaletteCommand { id: "view.zoom", title: "Zoom In", category: "View" },
                        PaletteCommand { id: "file.close", title: "Close", category: "File", enabled: false, shortcut: Some(KeyChord { key: Key::function(3) }) },
                    ]
                    on triggered(id) { ran = id; runs += 1 }
                }
            }
        }
    }
}

struct PaletteApp;

impl Application for PaletteApp {
    fn new(cx: &mut AppCx) -> Self {
        cx.load_font(&include_bytes!("../../text/tests/fixtures/DejaVuSans-subset.ttf")[..]);
        PaletteApp
    }

    fn window_config(&self) -> WindowConfig {
        WindowConfig {
            caption: false,
            size: (640.0, 480.0),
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

fn click(at: (f32, f32)) -> Vec<RawEvent> {
    let at = |buttons, phase| {
        RawEvent::Pointer(RawPointer::mouse(
            WIN,
            f64::from(at.0),
            f64::from(at.1),
            buttons,
            RawModifiers::default(),
            phase,
        ))
    };
    vec![
        at(RawButtons::NONE, RawPhase::Moved),
        at(RawButtons::PRIMARY, RawPhase::Down),
        at(RawButtons::NONE, RawPhase::Up),
        redraw(),
        redraw(),
    ]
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

fn typed(text: &str) -> Vec<RawEvent> {
    vec![
        RawEvent::Text(RawText {
            window: WIN,
            text: text.to_owned(),
        }),
        redraw(),
        redraw(),
    ]
}

fn run(steps: &[Vec<RawEvent>]) -> DrivenApp<PaletteApp> {
    let mut script = vec![redraw(), redraw()];
    script.extend(steps.iter().flatten().cloned());
    script.extend([redraw(), redraw()]);
    drive_scripted::<PaletteApp>(script, STEP)
}

/// The node under `id` that `label` names.
fn find(store: &NodeStore, id: NodeId, label: &str) -> Option<NodeId> {
    if store.semantics(id).and_then(|s| s.label.as_deref()) == Some(label) {
        return Some(id);
    }
    let kids: Vec<NodeId> = store.arena().children(id).collect();
    kids.into_iter().find_map(|kid| find(store, kid, label))
}

fn node(app: &DrivenApp<PaletteApp>, label: &str) -> NodeId {
    find(app.store(), app.root().expect("mounted"), label)
        .unwrap_or_else(|| panic!("nothing is labelled `{label}`"))
}

fn shows(app: &DrivenApp<PaletteApp>, label: &str) -> bool {
    find(app.store(), app.root().expect("mounted"), label).is_some_and(|n| app.store().shows(n))
}

fn middle(app: &DrivenApp<PaletteApp>, label: &str) -> (f32, f32) {
    let r = app.store().world(node(app, label));
    (r.x + r.w * 0.5, r.y + r.h * 0.5)
}

/// What the palette's shown rows read, top to bottom.
fn listed(app: &DrivenApp<PaletteApp>) -> Vec<String> {
    fn walk(store: &NodeStore, id: NodeId, out: &mut Vec<(f32, String)>) {
        if let Some(s) = store.semantics(id)
            && s.role == Role::ListOption
            && store.shows(id)
        {
            out.push((store.world(id).y, s.label.clone().unwrap_or_default()));
            return;
        }
        let kids: Vec<NodeId> = store.arena().children(id).collect();
        for kid in kids {
            walk(store, kid, out);
        }
    }
    let mut rows = Vec::new();
    walk(app.store(), app.root().expect("mounted"), &mut rows);
    rows.sort_by(|a, b| a.0.total_cmp(&b.0));
    rows.into_iter().map(|(_, l)| l).collect()
}

fn open() -> Vec<RawEvent> {
    let app = run(&[]);
    click(middle(&app, "Commands"))
}

#[test]
fn open_shows_the_enabled_commands_and_typing_narrows_them() {
    let app = run(&[]);
    assert!(listed(&app).is_empty(), "closed");
    let app = run(&[open()]);
    assert!(shows(&app, "Open true"));
    assert_eq!(
        listed(&app),
        ["File: Save", "File: Save All", "View: Zoom In"]
    );
    let panel = node(&app, "Editor commands");
    let mut at = app.store().focused();
    while let Some(n) = at.filter(|&n| n != panel) {
        at = app.store().arena().parent(n);
    }
    assert_eq!(at, Some(panel), "the focus is in the palette");
    let app = run(&[open(), typed("zo")]);
    assert_eq!(listed(&app), ["View: Zoom In"]);
}

#[test]
fn enter_runs_the_highlight_and_the_palette_closes_itself() {
    let app = run(&[open(), typed("all"), key(Key::Enter)]);
    assert!(shows(&app, "Ran file.save_all 1"));
    assert!(shows(&app, "Open false"), "written back");
    assert!(listed(&app).is_empty());
    // It opens again from the view, run lately first.
    let app = run(&[open(), typed("all"), key(Key::Enter), open()]);
    assert!(shows(&app, "Open true"));
    assert_eq!(listed(&app)[0], "File: Save All");
}

#[test]
fn a_click_runs_a_row_and_escape_or_a_press_outside_runs_nothing() {
    let shown = run(&[open()]);
    let zoom = middle(&shown, "View: Zoom In");
    let app = run(&[open(), click(zoom)]);
    assert!(shows(&app, "Ran view.zoom 1"));
    assert!(shows(&app, "Open false"));
    let app = run(&[open(), key(Key::Escape)]);
    assert!(shows(&app, "Ran none 0") && shows(&app, "Open false"));
    let app = run(&[open(), click((600.0, 460.0))]);
    assert!(shows(&app, "Ran none 0") && shows(&app, "Open false"));
    assert!(listed(&app).is_empty());
}

#[test]
fn a_shortcut_runs_its_command_anywhere_unless_disabled() {
    let app = run(&[key(Key::F2)]);
    assert!(shows(&app, "Ran file.save 1"));
    let app = run(&[key(Key::F3)]);
    assert!(shows(&app, "Ran none 0"), "Close is disabled");
}
