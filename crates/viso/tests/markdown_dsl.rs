//! A view's `Markdown` and `Html`: the document a source says, drawn as
//! native headings, paragraphs, lists and tables. A new source shows at
//! once; a task box toggles only when the view takes the change, writing
//! the new text back through `source`.
#![cfg(feature = "headless")]

use std::time::Duration;

use viso::__test_support::{DrivenApp, drive_scripted};
use viso::platform::{
    Modifiers as RawModifiers, PointerButtons as RawButtons, PointerPhase as RawPhase, RawEvent,
    RawPointer, WindowId,
};
use viso::prelude::*;
use viso::ui::{NodeId, NodeStore, Role, WindowConfig};

const STEP: Duration = Duration::from_millis(16);
const WIN: WindowId = WindowId(1);

viso::component! {
    Notes {
        state notes = "# Plan\n\nShip **the docs** first.\n\n- [ ] Write\n- [x] Review\n"
        state toggled = 0
        state big = false
        view {
            Column {
                width: 700dp
                height: 900dp
                gap: 12dp
                Markdown {
                    bind source <=> notes
                    on changed(e) { toggled += 1 }
                }
                Markdown("# Fixed\n\n- [ ] Untouchable\n") {
                    font_size: if big { 28dp } else { 14dp }
                    color: if big { #ff0000 } else { #00ff00 }
                }
                Html("<h2>Digest</h2><p>One <b>two</b> three</p><ul><li>Item</li></ul>") {}
                Button("Replace") { on click { notes = "# Other\n\nNew text.\n" } }
                Text(notes) { width: 600dp; height: 60dp }
                Text { width: 20dp; height: 20dp; visible: toggled > 0 }
                Button("Grow") { on click { big = true } }
            }
        }
    }
}

struct NotesApp;

impl Application for NotesApp {
    fn new(cx: &mut AppCx) -> Self {
        cx.load_font(&include_bytes!("../../text/tests/fixtures/DejaVuSans-subset.ttf")[..]);
        NotesApp
    }

    fn window_config(&self) -> WindowConfig {
        WindowConfig {
            caption: false,
            ..Default::default()
        }
    }

    fn build(&mut self, cx: &mut BuildCx<'_>) {
        Notes::build(cx);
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

fn run(steps: &[Vec<RawEvent>]) -> DrivenApp<NotesApp> {
    let mut script = vec![redraw(), redraw()];
    for step in steps {
        script.extend(step.iter().cloned());
    }
    script.push(redraw());
    drive_scripted::<NotesApp>(script, STEP)
}

/// The shown nodes under `id` with `role`, in order.
fn all(store: &NodeStore, id: NodeId, role: Role, out: &mut Vec<NodeId>) {
    if store.hidden(id) {
        return;
    }
    if store.semantics(id).is_some_and(|s| s.role == role) {
        out.push(id);
    }
    let kids: Vec<NodeId> = store.arena().children(id).collect();
    for kid in kids {
        all(store, kid, role, out);
    }
}

fn labels(app: &DrivenApp<NotesApp>, role: Role) -> Vec<String> {
    let mut found = Vec::new();
    all(app.store(), app.root().unwrap(), role, &mut found);
    found
        .into_iter()
        .filter_map(|n| app.store().semantics(n).and_then(|s| s.label.clone()))
        .collect()
}

fn boxes(app: &DrivenApp<NotesApp>) -> Vec<NodeId> {
    let mut found = Vec::new();
    all(app.store(), app.root().unwrap(), Role::CheckBox, &mut found);
    found
}

fn middle_of(app: &DrivenApp<NotesApp>, node: NodeId) -> (f32, f32) {
    let r = app.store().world(node);
    (r.x + r.w * 0.5, r.y + r.h * 0.5)
}

/// What the readout of `notes` says.
fn notes(app: &DrivenApp<NotesApp>) -> String {
    let column = app.root().unwrap();
    let store = app.store();
    let readout = store.arena().children(column).nth(4).unwrap();
    store
        .semantics(readout)
        .and_then(|s| s.label.clone())
        .unwrap_or_default()
}

#[test]
fn the_documents_show_their_headings_text_and_lists() {
    let app = run(&[]);
    let headings = labels(&app, Role::Heading);
    assert_eq!(headings, ["Plan", "Fixed", "Digest"], "{headings:?}");
    let text = labels(&app, Role::Label);
    assert!(text.iter().any(|t| t == "Ship the docs first."), "{text:?}");
    assert!(text.iter().any(|t| t == "One two three"), "{text:?}");
    assert_eq!(boxes(&app).len(), 3, "the task boxes");
}

#[test]
fn a_new_source_shows_at_once() {
    let app = run(&[]);
    let at = {
        let mut buttons = Vec::new();
        all(app.store(), app.root().unwrap(), Role::Button, &mut buttons);
        let replace = buttons
            .into_iter()
            .find(|&b| app.store().semantics(b).and_then(|s| s.label.as_deref()) == Some("Replace"))
            .unwrap();
        middle_of(&app, replace)
    };
    let app = run(&[click(at)]);
    let headings = labels(&app, Role::Heading);
    assert_eq!(headings, ["Other", "Fixed", "Digest"], "{headings:?}");
    assert!(labels(&app, Role::Label).iter().any(|t| t == "New text."));
}

#[test]
fn a_task_box_toggles_only_where_the_view_takes_the_change() {
    let app = run(&[]);
    let first = boxes(&app)[0];
    let fixed = boxes(&app)[2];
    assert!(app.store().enabled(first), "bound: it toggles");
    assert!(
        !app.store().enabled(fixed),
        "a fixed source: it shows its state"
    );
    let app = run(&[click(middle_of(&app, first))]);
    assert!(
        notes(&app).contains("- [x] Write"),
        "written back: {:?}",
        notes(&app)
    );
    let store = app.store();
    let column = app.root().unwrap();
    let mark = store.arena().children(column).nth(5).unwrap();
    assert!(!store.hidden(mark), "changed reported");
    let first = boxes(&app)[0];
    assert_eq!(
        app.store().semantic_state(first).and_then(|s| s.checked),
        Some(true),
        "it shows checked"
    );
}

/// The middle of the button labelled `label`.
fn button(app: &DrivenApp<NotesApp>, label: &str) -> (f32, f32) {
    let mut buttons = Vec::new();
    all(app.store(), app.root().unwrap(), Role::Button, &mut buttons);
    let found = buttons
        .into_iter()
        .find(|&b| app.store().semantics(b).and_then(|s| s.label.as_deref()) == Some(label))
        .unwrap();
    middle_of(app, found)
}

/// The heights of the shown headings labelled `label`.
fn heading_heights(app: &DrivenApp<NotesApp>, label: &str) -> Vec<f32> {
    let mut found = Vec::new();
    all(app.store(), app.root().unwrap(), Role::Heading, &mut found);
    found
        .into_iter()
        .filter(|&n| app.store().semantics(n).and_then(|s| s.label.as_deref()) == Some(label))
        .map(|n| app.store().world(n).h)
        .collect()
}

#[test]
fn a_new_size_and_color_show_the_document_once_at_the_new_size() {
    let app = run(&[]);
    let small = heading_heights(&app, "Fixed");
    assert_eq!(small.len(), 1);
    let app = run(&[click(button(&app, "Grow"))]);
    let big = heading_heights(&app, "Fixed");
    assert_eq!(big.len(), 1, "one copy of the document: {big:?}");
    assert!(big[0] > small[0] * 1.5, "{small:?} -> {big:?}");
    assert_eq!(boxes(&app).len(), 3, "the task boxes");
}
