//! A view's `SplitButton`, `SpeedDial` and `Toolbar`: the framework builds
//! their parts inside them. A split button's main half reports `triggered`,
//! and its chevron opens the menu its items gather into, an item picked
//! running its own handler; a speed dial's main button opens its actions,
//! and the one pressed is reported by its index; a narrow toolbar folds its
//! least important tools into its more list, and a tool pressed in either
//! is reported by its index.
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
    Kit {
        state saved = 0
        state picked = 0
        state made = 9
        state used = -1
        view {
            Column {
                width: 900dp
                height: 600dp
                padding: 20dp
                gap: 16dp
                Row {
                    gap: 10dp
                    Text { width: 20dp; height: 20dp; visible: saved == 1 }
                    Text { width: 20dp; height: 20dp; visible: picked == 2 }
                    Text { width: 20dp; height: 20dp; visible: made == 1 }
                    Text { width: 20dp; height: 20dp; visible: used == 0 }
                    Text { width: 20dp; height: 20dp; visible: used == 5 }
                }
                SplitButton("Save") {
                    on triggered { saved += 1 }
                    MenuItem("Save as") { on triggered { picked = 1 } }
                    Separator {}
                    MenuItem("Save all") { on triggered { picked = 2 } }
                }
                SpeedDial("Create") {
                    actions: ["Photo", "Note"]
                    on selected_changed(e) { made = e.value as I64 }
                }
                Toolbar {
                    width: 220dp
                    label: "Edit"
                    tools: [
                        ToolbarTool { label: "Undo", priority: 5 },
                        ToolbarTool { label: "Redo", priority: 4 },
                        ToolbarTool { label: "Cut", priority: 1 },
                        ToolbarTool { label: "Copy", priority: 2 },
                        ToolbarTool { label: "Paste", priority: 3, enabled: false },
                        ToolbarTool { label: "Share" },
                    ]
                    on selected_changed(e) { used = e.value as I64 }
                }
            }
        }
    }
}

struct KitApp;

impl Application for KitApp {
    fn new(cx: &mut AppCx) -> Self {
        cx.load_font(&include_bytes!("../../text/tests/fixtures/DejaVuSans-subset.ttf")[..]);
        KitApp
    }

    fn window_config(&self) -> WindowConfig {
        WindowConfig {
            caption: false,
            ..Default::default()
        }
    }

    fn build(&mut self, cx: &mut BuildCx<'_>) {
        Kit::build(cx);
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

fn run(steps: &[Vec<RawEvent>]) -> DrivenApp<KitApp> {
    let mut script = vec![redraw(), redraw()];
    for step in steps {
        script.extend(step.iter().cloned());
    }
    script.push(redraw());
    drive_scripted::<KitApp>(script, STEP)
}

/// The shown node under `id` whose label is `label`, with `role`.
fn named(store: &NodeStore, id: NodeId, role: Role, label: &str) -> Option<NodeId> {
    if store.hidden(id) {
        return None;
    }
    if store
        .semantics(id)
        .is_some_and(|s| s.label.as_deref() == Some(label) && s.role == role)
    {
        return Some(id);
    }
    let kids: Vec<NodeId> = store.arena().children(id).collect();
    kids.into_iter()
        .find_map(|kid| named(store, kid, role, label))
}

fn shows(app: &DrivenApp<KitApp>, role: Role, label: &str) -> bool {
    named(app.store(), app.root().unwrap(), role, label).is_some()
}

fn find(app: &DrivenApp<KitApp>, role: Role, label: &str) -> NodeId {
    named(app.store(), app.root().unwrap(), role, label)
        .unwrap_or_else(|| panic!("nothing shows `{label}`"))
}

fn middle(app: &DrivenApp<KitApp>, role: Role, label: &str) -> (f32, f32) {
    let r = app.store().world(find(app, role, label));
    (r.x + r.w * 0.5, r.y + r.h * 0.5)
}

/// Whether mark `which` of the row of marks shows.
fn marked(app: &DrivenApp<KitApp>, which: usize) -> bool {
    let store = app.store();
    let column = app.root().unwrap();
    let row = store.arena().children(column).next().unwrap();
    !store.hidden(store.arena().children(row).nth(which).unwrap())
}

fn expanded(app: &DrivenApp<KitApp>, role: Role, label: &str) -> Option<bool> {
    let id = find(app, role, label);
    app.store().semantic_state(id).and_then(|s| s.expanded)
}

#[test]
fn the_main_half_reports_triggered_and_leaves_the_menu_shut() {
    let app = run(&[]);
    assert!(!shows(&app, Role::MenuItem, "Save as"), "shut at first");
    let save = middle(&app, Role::Button, "Save");
    let app = run(&[click(save)]);
    assert!(marked(&app, 0), "triggered");
    assert!(!shows(&app, Role::MenuItem, "Save as"));
}

#[test]
fn the_chevron_opens_the_menu_and_an_item_runs_its_own_handler() {
    let app = run(&[]);
    assert_eq!(expanded(&app, Role::Button, "More actions"), Some(false));
    let more = middle(&app, Role::Button, "More actions");
    let app = run(&[click(more)]);
    assert!(shows(&app, Role::MenuItem, "Save as"), "the menu shows");
    assert_eq!(expanded(&app, Role::Button, "More actions"), Some(true));
    let all = middle(&app, Role::MenuItem, "Save all");
    let app = run(&[click(more), click(all)]);
    assert!(marked(&app, 1), "the item's handler ran");
    assert!(!marked(&app, 0), "not the main action");
    assert!(
        !shows(&app, Role::MenuItem, "Save as"),
        "the pick closes it"
    );
}

#[test]
fn down_on_the_main_half_opens_the_menu_on_its_first_item() {
    let app = run(&[key(Key::Tab), key(Key::Down)]);
    assert!(shows(&app, Role::MenuItem, "Save as"), "Down opened it");
    assert!(!marked(&app, 0), "without the main action");
    let app = run(&[
        key(Key::Tab),
        key(Key::Down),
        key(Key::Down),
        key(Key::Enter),
    ]);
    assert!(marked(&app, 1), "Enter picked the second item");
    assert!(!shows(&app, Role::MenuItem, "Save as"));
}

#[test]
fn the_dial_opens_its_actions_and_reports_the_one_pressed() {
    let app = run(&[]);
    assert!(!shows(&app, Role::Button, "Note"), "shut at first");
    assert_eq!(expanded(&app, Role::Button, "Create"), Some(false));
    let create = middle(&app, Role::Button, "Create");
    let app = run(&[click(create)]);
    assert!(shows(&app, Role::Button, "Note"));
    assert_eq!(expanded(&app, Role::Button, "Create"), Some(true));
    let note = middle(&app, Role::Button, "Note");
    let app = run(&[click(create), click(note)]);
    assert!(marked(&app, 2), "the action's index");
    assert!(!shows(&app, Role::Button, "Note"), "the pick shuts it");
}

#[test]
fn a_narrow_toolbar_folds_its_least_important_tools_and_reports_the_one_pressed() {
    let app = run(&[]);
    assert!(shows(&app, Role::Group, "Edit"));
    assert!(
        shows(&app, Role::Button, "Undo"),
        "the most important stays"
    );
    assert!(!shows(&app, Role::Button, "Share"), "the least folds");
    assert!(shows(&app, Role::Button, "More"), "the more button shows");
    let undo = middle(&app, Role::Button, "Undo");
    let more = middle(&app, Role::Button, "More");
    assert_eq!(expanded(&app, Role::Button, "More"), Some(false));
    let app = run(&[click(undo)]);
    assert!(marked(&app, 3), "Undo, at 0");
    let app = run(&[click(more)]);
    assert_eq!(expanded(&app, Role::Button, "More"), Some(true));
    assert!(
        shows(&app, Role::MenuItem, "Share"),
        "the list shows what folded"
    );
    assert!(!shows(&app, Role::MenuItem, "Undo"), "and not what stayed");
    let share = middle(&app, Role::MenuItem, "Share");
    let app = run(&[click(more), click(share)]);
    assert!(marked(&app, 4), "Share, at 5");
    assert!(
        !shows(&app, Role::MenuItem, "Share"),
        "the pick closes the list"
    );
}
