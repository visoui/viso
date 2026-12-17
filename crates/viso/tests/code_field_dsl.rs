//! A view's `CodeField`: the framework builds its cells inside it at its
//! value; typing writes the bound state back and runs `changed`, the last
//! cell filled runs `submitted`, a value from outside shows (and typing on
//! from it is reported), `invalid` wears the error look and shakes, `length`
//! builds the cells again, `input: text` takes letters, and a code cleared
//! in the handler that heard it complete empties the cells.
#![cfg(feature = "headless")]

use std::time::Duration;

use viso::__test_support::{DrivenApp, drive_scripted};
use viso::platform::{
    KeyCode as Key, Modifiers as RawModifiers, PointerButtons as RawButtons,
    PointerPhase as RawPhase, RawEvent, RawKey, RawPointer, RawText, WindowId,
};
use viso::prelude::*;
use viso::ui::{NodeId, NodeStore, Role, StateValue, WindowConfig};

const STEP: Duration = Duration::from_millis(16);
const WIN: WindowId = WindowId(1);

viso::component! {
    Verify {
        state code = "";
        state edits = 0;
        state tries = 0;
        state wrong = false;
        state long = false;
        state word = "";
        view {
            Row {
                width: 900dp;
                height: 400dp;
                padding: 20dp;
                gap: 20dp;
                Column {
                    gap: 20dp;
                    CodeField {
                        label: "Sign-in code";
                        length: if long { 8 } else { 6 };
                        invalid: wrong;
                        bind value <=> code;
                        on changed(e) { edits += 1; wrong = false; }
                        on submitted { tries += 1; wrong = code != "246810"; }
                    }
                    CodeField {
                        length: 4;
                        input: text;
                        secure: true;
                        bind value <=> word;
                        on submitted { if word != "a1B2" { word = ""; } }
                    }
                }
                Column {
                    Text { width: 20dp; height: 20dp; on click { code = "12"; } }
                    Text { width: 20dp; height: 20dp; on click { long = !long; } }
                    Text { width: 20dp; height: 20dp; visible: code == "123"; }
                    Text { width: 20dp; height: 20dp; visible: tries > 0; }
                    Text { width: 20dp; height: 20dp; visible: code == "12"; }
                    Text { width: 20dp; height: 20dp; visible: word == "a1B2"; }
                }
            }
        }
    }
}

struct VerifyApp;

impl Application for VerifyApp {
    fn new(cx: &mut AppCx) -> Self {
        cx.load_font(&include_bytes!("../../text/tests/fixtures/DejaVuSans-subset.ttf")[..]);
        VerifyApp
    }

    fn window_config(&self) -> WindowConfig {
        WindowConfig {
            caption: false,
            ..Default::default()
        }
    }

    fn build(&mut self, cx: &mut BuildCx<'_>) {
        Verify::build(cx);
    }
}

fn redraw() -> RawEvent {
    RawEvent::RedrawRequested { window: WIN }
}

fn click(at: (f32, f32)) -> Vec<RawEvent> {
    let mouse = |buttons, phase| {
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
        mouse(RawButtons::NONE, RawPhase::Moved),
        mouse(RawButtons::PRIMARY, RawPhase::Down),
        redraw(),
        mouse(RawButtons::PRIMARY, RawPhase::Up),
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

fn run(steps: &[Vec<RawEvent>]) -> DrivenApp<VerifyApp> {
    let mut script = vec![redraw(), redraw()];
    for step in steps {
        script.extend(step.iter().cloned());
    }
    script.push(redraw());
    drive_scripted::<VerifyApp>(script, STEP)
}

/// The fields' column, and the column of toggles and marks.
fn columns(app: &DrivenApp<VerifyApp>) -> (NodeId, NodeId) {
    let store = app.store();
    let mut kids = store.arena().children(app.root().unwrap());
    (kids.next().unwrap(), kids.next().unwrap())
}

/// The `which`th code field.
fn node(app: &DrivenApp<VerifyApp>, which: usize) -> NodeId {
    let store = app.store();
    store.arena().children(columns(app).0).nth(which).unwrap()
}

/// The `which`th of the toggles and marks.
fn control(app: &DrivenApp<VerifyApp>, which: usize) -> NodeId {
    let store = app.store();
    store.arena().children(columns(app).1).nth(which).unwrap()
}

/// The text field inside node `node`'s parts, and its cells.
fn parts(store: &NodeStore, node: NodeId) -> (NodeId, Vec<NodeId>) {
    let root = store.arena().children(node).next().unwrap();
    let mut kids = store.arena().children(root);
    let (row, field) = (kids.next().unwrap(), kids.next().unwrap());
    (field, store.arena().children(row).collect())
}

fn middle(store: &NodeStore, id: NodeId) -> (f32, f32) {
    let r = store.world(id);
    (r.x + r.w * 0.5, r.y + r.h * 0.5)
}

fn text(app: &DrivenApp<VerifyApp>, which: usize) -> String {
    let (field, _) = parts(app.store(), node(app, which));
    app.field_text(field).unwrap_or_default().to_owned()
}

fn shows(app: &DrivenApp<VerifyApp>, which: usize) -> bool {
    !app.store().hidden(control(app, which))
}

fn invalid(app: &DrivenApp<VerifyApp>) -> bool {
    let (_, cells) = parts(app.store(), node(app, 0));
    let look = app.store().interaction_style(cells[0]).unwrap();
    matches!(
        look.pressed_cell.and_then(|c| app.states().get(c)),
        Some(StateValue::Bool(true))
    )
}

#[test]
fn its_cells_stand_named_by_its_label_and_typing_writes_the_state_back() {
    let app = run(&[]);
    let store = app.store();
    let (field, cells) = parts(store, node(&app, 0));
    assert_eq!(cells.len(), 6);
    let semantics = store.semantics(field).unwrap();
    assert_eq!(
        (semantics.role, semantics.label.as_deref()),
        (Role::TextField, Some("Sign-in code"))
    );
    let (secret, four) = parts(store, node(&app, 1));
    assert_eq!(four.len(), 4);
    assert_eq!(store.semantics(secret).unwrap().role, Role::SecureField);
    let at = middle(store, field);

    let app = run(&[click(at), typed("12"), typed("3")]);
    assert!(shows(&app, 2), "the bound state holds what was typed");
    assert_eq!(text(&app, 0), "123");
    assert!(!shows(&app, 3), "not complete");
}

#[test]
fn the_last_cell_submits_and_a_wrong_code_is_marked_until_it_changes() {
    let app = run(&[]);
    let at = middle(app.store(), parts(app.store(), node(&app, 0)).0);
    let app = run(&[click(at), typed("111111")]);
    assert!(shows(&app, 3), "submitted");
    assert!(invalid(&app), "wrong");
    let app = run(&[click(at), typed("111111"), key(Key::Backspace)]);
    assert!(!invalid(&app), "changed: no longer wrong");
    let app = run(&[click(at), typed("246810")]);
    assert!(shows(&app, 3));
    assert!(!invalid(&app));
}

#[test]
fn a_code_given_from_outside_shows_and_typing_on_from_it_is_reported() {
    let app = run(&[]);
    let at = middle(app.store(), parts(app.store(), node(&app, 0)).0);
    let set = middle(app.store(), control(&app, 0));
    let app = run(&[click(set)]);
    assert_eq!(text(&app, 0), "12");
    assert!(shows(&app, 4));
    let app = run(&[click(set), click(at), typed("3")]);
    assert!(shows(&app, 2), "typed on from it");
    let app = run(&[click(set), click(at), typed("3"), key(Key::Backspace)]);
    assert!(shows(&app, 4), "and back to it");
}

#[test]
fn a_new_length_builds_the_cells_again_keeping_the_code() {
    let app = run(&[]);
    let at = middle(app.store(), parts(app.store(), node(&app, 0)).0);
    let longer = middle(app.store(), control(&app, 1));
    let app = run(&[click(at), typed("123"), click(longer)]);
    let (_, cells) = parts(app.store(), node(&app, 0));
    assert_eq!(cells.len(), 8);
    assert_eq!(text(&app, 0), "123");
}

#[test]
fn a_text_field_takes_letters_and_digits() {
    let app = run(&[]);
    let at = middle(app.store(), parts(app.store(), node(&app, 1)).0);
    let app = run(&[click(at), typed("a1-B2 c")]);
    assert!(shows(&app, 5), "letters and digits, up to its length");
    assert_eq!(text(&app, 1), "a1B2");
}

#[test]
fn a_code_cleared_as_it_completes_empties_its_cells() {
    let app = run(&[]);
    let at = middle(app.store(), parts(app.store(), node(&app, 1)).0);
    // Pasted whole, the state goes from empty to the code and back to empty
    // within the one event.
    let app = run(&[click(at), typed("zzzz")]);
    assert_eq!(text(&app, 1), "");
    let app = run(&[click(at), typed("zz"), typed("zz")]);
    assert_eq!(text(&app, 1), "");
    let app = run(&[click(at), typed("zzzz"), typed("a1B2")]);
    assert!(shows(&app, 5), "typed again after the clear");
}
