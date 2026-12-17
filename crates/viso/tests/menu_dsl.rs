//! A view's menus: a `Menu` opens its items below what it hangs off, a
//! pick runs its item and closes it, a check item reports its new state, an
//! item's own items open beside it, and the keys move through it; a
//! `ContextMenu` opens at a secondary press; a `MenuBar`'s titles open
//! their menus, the pointer crossing to the next, and Alt with a title's
//! access key opens its; items of a `for` follow their list.
#![cfg(feature = "headless")]

use std::time::Duration;

use viso::__test_support::{DrivenApp, drive_scripted, set_alt_access};
use viso::platform::{
    KeyCode as Key, Modifiers as RawModifiers, PointerButtons as RawButtons,
    PointerPhase as RawPhase, RawEvent, RawKey, RawPointer, RawText, WindowId,
};
use viso::prelude::*;
use viso::ui::{NodeId, NodeStore, Role, WindowConfig};

const STEP: Duration = Duration::from_millis(16);
const WIN: WindowId = WindowId(1);

viso::component! {
    Menus {
        state cuts = 0;
        state bold = false;
        state mailed = false;
        state pasted = false;
        state opened = "";
        state names = ["One"];
        view {
            Column {
                width: 700dp;
                height: 500dp;
                padding: 40dp;
                gap: 30dp;
                Row {
                    gap: 40dp;
                    Menu {
                        Button("Edit") { width: 80dp; height: 30dp; }
                        MenuItem("Cut") {
                            shortcut: KeyChord { key: Key::char('x'), primary: true };
                            on triggered { cuts += 1; }
                        }
                        MenuItem("Bold") { bind checked <=> bold; }
                        Separator {}
                        MenuItem("Share") {
                            MenuItem("Mail") { on triggered { mailed = true; } }
                            MenuItem("Copy link") {}
                        }
                        for name in names key name {
                            MenuItem(name) { on triggered { opened = name; } }
                        }
                    }
                    MenuBar {
                        width: 300dp;
                        MenuItem("&File") {
                            MenuItem("New") {}
                            MenuItem("&Open") { on triggered { opened = "file"; } }
                        }
                        MenuItem("View") {
                            MenuItem("Zoom") {}
                        }
                    }
                }
                ContextMenu {
                    width: 300dp;
                    height: 120dp;
                    Text("Right-click here") { width: fill; height: fill; }
                    MenuItem("Paste") { on triggered { pasted = true; } }
                }
                Row {
                    gap: 10dp;
                    Text { width: 20dp; height: 20dp; visible: cuts > 0; }
                    Text { width: 20dp; height: 20dp; visible: bold; }
                    Text { width: 20dp; height: 20dp; visible: mailed; }
                    Text { width: 20dp; height: 20dp; visible: pasted; }
                    Text { width: 20dp; height: 20dp; visible: opened == "Two"; }
                    Text { width: 20dp; height: 20dp; visible: opened == "file"; }
                    Text { width: 20dp; height: 20dp; on click { names = ["One", "Two"]; } }
                }
            }
        }
    }
}

struct MenuApp;

impl Application for MenuApp {
    fn new(cx: &mut AppCx) -> Self {
        cx.load_font(&include_bytes!("../../text/tests/fixtures/DejaVuSans-subset.ttf")[..]);
        MenuApp
    }

    fn window_config(&self) -> WindowConfig {
        WindowConfig {
            caption: false,
            ..Default::default()
        }
    }

    fn build(&mut self, cx: &mut BuildCx<'_>) {
        Menus::build(cx);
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
    out.extend(mouse(at, RawButtons::NONE, RawPhase::Up));
    out.push(redraw());
    out
}

fn secondary(at: (f32, f32)) -> Vec<RawEvent> {
    let mut out = mouse(at, RawButtons::NONE, RawPhase::Moved);
    out.extend(mouse(at, RawButtons::SECONDARY, RawPhase::Down));
    out.extend(mouse(at, RawButtons::NONE, RawPhase::Up));
    out.push(redraw());
    out
}

fn hover(at: (f32, f32)) -> Vec<RawEvent> {
    mouse(at, RawButtons::NONE, RawPhase::Moved)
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

/// `code` pressed with Alt held.
fn alt_key(code: Key) -> Vec<RawEvent> {
    let raw = |code: Key, pressed, alt| {
        RawEvent::Key(RawKey {
            window: WIN,
            code,
            logical: code.us_char(),
            pressed,
            repeat: false,
            modifiers: RawModifiers {
                alt,
                ..RawModifiers::default()
            },
        })
    };
    vec![
        raw(Key::AltLeft, true, true),
        raw(code, true, true),
        raw(code, false, true),
        raw(Key::AltLeft, false, false),
        redraw(),
        redraw(),
    ]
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

/// Frames for `ms` milliseconds, a wakeup before each.
fn wait(ms: u64) -> Vec<RawEvent> {
    (0..ms.div_ceil(16) + 1)
        .flat_map(|_| [RawEvent::Wakeup, redraw()])
        .collect()
}

fn run(steps: &[Vec<RawEvent>]) -> DrivenApp<MenuApp> {
    let mut script = vec![redraw(), redraw()];
    for step in steps {
        script.extend(step.iter().cloned());
    }
    script.push(redraw());
    drive_scripted::<MenuApp>(script, STEP)
}

/// The node under `id` named `label`, shown or not, and whether it shows.
fn named(store: &NodeStore, id: NodeId, label: &str) -> Option<(NodeId, bool)> {
    fn walk(store: &NodeStore, id: NodeId, label: &str, shown: bool) -> Option<(NodeId, bool)> {
        let shown = shown && !store.hidden(id);
        if store
            .semantics(id)
            .is_some_and(|s| s.label.as_deref() == Some(label))
        {
            return Some((id, shown));
        }
        let kids: Vec<NodeId> = store.arena().children(id).collect();
        kids.into_iter()
            .find_map(|kid| walk(store, kid, label, shown))
    }
    walk(store, id, label, true)
}

fn find(app: &DrivenApp<MenuApp>, label: &str) -> (NodeId, bool) {
    named(app.store(), app.root().unwrap(), label)
        .unwrap_or_else(|| panic!("nothing is named `{label}`"))
}

fn shows(app: &DrivenApp<MenuApp>, label: &str) -> bool {
    named(app.store(), app.root().unwrap(), label).is_some_and(|(_, shown)| shown)
}

fn middle(app: &DrivenApp<MenuApp>, label: &str) -> (f32, f32) {
    let r = app.store().world(find(app, label).0);
    (r.x + r.w * 0.5, r.y + r.h * 0.5)
}

/// Whether mark `which` of the row of marks shows.
fn marked(app: &DrivenApp<MenuApp>, which: usize) -> bool {
    let store = app.store();
    let column = app.root().unwrap();
    let row = store.arena().children(column).nth(2).unwrap();
    !store.hidden(store.arena().children(row).nth(which).unwrap())
}

fn mark_at(app: &DrivenApp<MenuApp>, which: usize) -> (f32, f32) {
    let store = app.store();
    let column = app.root().unwrap();
    let row = store.arena().children(column).nth(2).unwrap();
    let r = store.world(store.arena().children(row).nth(which).unwrap());
    (r.x + r.w * 0.5, r.y + r.h * 0.5)
}

#[test]
fn a_press_opens_the_menu_below_its_anchor_and_a_pick_runs_its_item() {
    let app = run(&[]);
    assert!(!shows(&app, "Cut"), "closed");
    let edit = middle(&app, "Edit");

    let app = run(&[click(edit)]);
    assert!(shows(&app, "Cut"), "open");
    let store = app.store();
    let (cut, _) = find(&app, "Cut");
    let (button, _) = find(&app, "Edit");
    let (c, b) = (store.world(cut), store.world(button));
    assert!(c.y > b.y + b.h - 1.0, "below its anchor: {c:?} {b:?}");
    assert!((c.x - b.x).abs() < 10.0, "from its start: {c:?} {b:?}");
    assert_eq!(store.semantics(cut).map(|s| s.role), Some(Role::MenuItem));
    let (bold, _) = find(&app, "Bold");
    assert_eq!(
        store.semantics(bold).map(|s| s.role),
        Some(Role::MenuItemCheckBox)
    );

    let cut = middle(&app, "Cut");
    let app = run(&[click(edit), click(cut)]);
    assert!(marked(&app, 0), "the pick ran its item");
    assert!(!shows(&app, "Cut"), "and closed the menu");
}

#[test]
fn a_check_item_reports_its_new_state() {
    let app = run(&[]);
    let edit = middle(&app, "Edit");
    let bold = middle(&run(&[click(edit)]), "Bold");
    let app = run(&[click(edit), click(bold)]);
    assert!(marked(&app, 1), "checked");
    let app = run(&[click(edit), click(bold), click(edit), click(bold)]);
    assert!(!marked(&app, 1), "and back");
}

#[test]
fn an_items_own_items_open_beside_it() {
    let app = run(&[]);
    let edit = middle(&app, "Edit");
    let share = middle(&run(&[click(edit)]), "Share");
    let app = run(&[click(edit), hover(share), wait(300)]);
    assert!(shows(&app, "Mail"), "the submenu opens on a rest");
    let store = app.store();
    let (s, m) = (
        store.world(find(&app, "Share").0),
        store.world(find(&app, "Mail").0),
    );
    assert!(m.x > s.x + s.w - 12.0, "beside it: {m:?} {s:?}");
    let mail = middle(&app, "Mail");
    let app = run(&[
        click(edit),
        hover(share),
        wait(300),
        hover(mail),
        click(mail),
    ]);
    assert!(marked(&app, 2), "a pick in the submenu runs its item");
    assert!(
        !shows(&app, "Mail") && !shows(&app, "Cut"),
        "and closes them all"
    );
}

#[test]
fn the_keys_move_through_it_and_pick() {
    let app = run(&[]);
    let edit = middle(&app, "Edit");
    let app = run(&[click(edit), key(Key::Escape)]);
    assert!(!shows(&app, "Cut"), "Escape closes it");
    // Down from the anchor opens it on its first item; Down again moves on.
    let app = run(&[
        click(edit),
        key(Key::Escape),
        key(Key::Down),
        key(Key::Down),
        key(Key::Enter),
    ]);
    assert!(marked(&app, 1), "Enter picked the second item, Bold");
    assert!(!shows(&app, "Cut"));
}

#[test]
fn a_context_menu_opens_at_a_secondary_press() {
    let app = run(&[]);
    let here = middle(&app, "Right-click here");
    let app = run(&[click(here)]);
    assert!(!shows(&app, "Paste"), "a primary press opens nothing");
    let app = run(&[secondary(here)]);
    assert!(shows(&app, "Paste"), "a secondary press opens it");
    let p = app.store().world(find(&app, "Paste").0);
    assert!(
        p.x >= here.0 - 12.0 && p.y >= here.1 - 12.0,
        "at the press: {p:?} {here:?}"
    );
    let paste = middle(&app, "Paste");
    let app = run(&[secondary(here), click(paste)]);
    assert!(marked(&app, 3));
}

#[test]
fn a_menu_bar_opens_its_titles_menus_the_pointer_crossing_to_the_next() {
    let app = run(&[]);
    assert_eq!(
        app.store().semantics(find(&app, "File").0).map(|s| s.role),
        Some(Role::MenuItem)
    );
    let file = middle(&app, "File");
    let view = middle(&app, "View");
    let app = run(&[click(file)]);
    assert!(shows(&app, "Open") && !shows(&app, "Zoom"));
    let app = run(&[click(file), hover(view)]);
    assert!(
        shows(&app, "Zoom") && !shows(&app, "Open"),
        "crossing opens the next"
    );
    let open = middle(&run(&[click(file)]), "Open");
    let app = run(&[click(file), click(open)]);
    assert!(marked(&app, 5));
    assert!(!shows(&app, "Open"));
}

#[test]
fn items_of_a_for_follow_their_list() {
    let app = run(&[]);
    let edit = middle(&app, "Edit");
    let more = mark_at(&app, 6);
    let app = run(&[click(more), click(edit)]);
    assert!(shows(&app, "Two"), "the new item shows");
    let two = middle(&app, "Two");
    let app = run(&[click(more), click(edit), click(two)]);
    assert!(marked(&app, 4), "and picks");
}

#[test]
fn alt_and_a_titles_access_key_open_its_menu_and_a_letter_picks() {
    set_alt_access(Some(true));
    let app = run(&[alt_key(Key::F)]);
    assert!(shows(&app, "Open"), "Alt+F opens File");
    let app = run(&[alt_key(Key::F), typed("o")]);
    assert!(marked(&app, 5), "O picks Open");
    assert!(!shows(&app, "Open"));
    set_alt_access(None);
}
