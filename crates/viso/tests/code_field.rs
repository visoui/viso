//! Code fields driven through the facade: a press focuses the field over the
//! cells and the next cell wears the active look; typing adds at the end
//! whatever the arrows did, letters are refused by a digits field, a paste
//! replaces the code with its digits, Backspace steps back; the last cell
//! filled reports the code complete, as Enter does on a full field; a wrong
//! code marked invalid wears the error look and shakes; the field asks the
//! system for a one-time code and reads out its characters one by one.
#![cfg(feature = "headless")]

use std::cell::{Cell, RefCell};
use std::time::Duration;

use viso::__test_support::{DrivenApp, GoldenImage, drive_scripted, drive_scripted_frames, golden};
use viso::platform::{
    ClipboardData, KeyCode as Key, Modifiers as RawModifiers, PointerButtons as RawButtons,
    PointerPhase as RawPhase, RawEvent, RawKey, RawPointer, RawText, WindowId,
};
use viso::prelude::*;
use viso::ui::{Autofill, Axis, FlexStyle, InputKind, Inset, NodeId, Role, Sizing, StateValue};
use viso::widgets::{CodeFieldHandle, code_field};

const STEP: Duration = Duration::from_millis(16);
const WIN: WindowId = WindowId(1);

/// The code the app takes.
const RIGHT: &str = "246810";

thread_local! {
    static HEARD: RefCell<Vec<String>> = const { RefCell::new(Vec::new()) };
    static SECURE: Cell<bool> = const { Cell::new(false) };
}

fn heard() -> Vec<String> {
    HEARD.with(|h| std::mem::take(&mut *h.borrow_mut()))
}

fn hear(what: String) {
    HEARD.with(|h| h.borrow_mut().push(what));
}

/// A six-digit code field at 100, 100 that marks a code other than
/// [`RIGHT`] invalid, and valid again as it changes.
struct CodeApp;

impl Application for CodeApp {
    fn new(cx: &mut AppCx) -> Self {
        cx.load_font(&include_bytes!("../../text/tests/fixtures/DejaVuSans-subset.ttf")[..]);
        CodeApp
    }

    fn window_config(&self) -> viso::ui::WindowConfig {
        viso::ui::WindowConfig {
            caption: false,
            size: (440.0, 220.0),
            ..Default::default()
        }
    }

    fn build(&mut self, cx: &mut BuildCx<'_>) {
        let field: CodeFieldHandle = cx.handle();
        cx.flex(
            FlexStyle {
                size: Sizing::fill(),
                axis: Axis::Column,
                padding: Inset {
                    left: 100.0,
                    top: 100.0,
                    ..Inset::default()
                },
                ..FlexStyle::default()
            },
            |cx| {
                code_field()
                    .label("Verification code")
                    .secure(SECURE.with(Cell::get))
                    .on_change(move |ev, code| {
                        hear(format!("change {code}"));
                        field.set_invalid(ev, false);
                    })
                    .on_complete(move |ev, code| {
                        hear(format!("complete {code}"));
                        if code != RIGHT {
                            field.set_invalid(ev, true);
                        }
                    })
                    .handle(field)
                    .build(cx);
            },
        );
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

fn paste(text: &str) -> Vec<RawEvent> {
    vec![
        RawEvent::Paste {
            window: WIN,
            data: ClipboardData::text(text),
            token: None,
        },
        redraw(),
        redraw(),
    ]
}

/// `n` frames passing, a wakeup before each.
fn frames(n: usize) -> Vec<RawEvent> {
    (0..n).flat_map(|_| [RawEvent::Wakeup, redraw()]).collect()
}

/// The middle of the third cell, where a press lands.
const ON_CELLS: (f32, f32) = (100.0 + 2.5 * 44.0 + 2.0 * 8.0, 126.0);

fn run(steps: &[Vec<RawEvent>]) -> DrivenApp<CodeApp> {
    heard();
    let mut script = vec![redraw(), redraw()];
    for step in steps {
        script.extend(step.iter().cloned());
    }
    script.push(redraw());
    drive_scripted::<CodeApp>(script, STEP)
}

/// A code field's row of cells and the field over them.
struct Parts {
    row: NodeId,
    cells: Vec<NodeId>,
    field: NodeId,
}

fn parts(app: &DrivenApp<CodeApp>) -> Parts {
    let store = app.store();
    let root = store.arena().children(app.root().unwrap()).next().unwrap();
    let mut kids = store.arena().children(root);
    let (row, field) = (kids.next().unwrap(), kids.next().unwrap());
    Parts {
        row,
        cells: store.arena().children(row).collect(),
        field,
    }
}

/// How many glyphs each cell draws.
fn cells(app: &DrivenApp<CodeApp>, p: &Parts) -> Vec<usize> {
    let store = app.store();
    p.cells
        .iter()
        .map(|&cell| {
            let text = store.arena().children(cell).next().unwrap();
            match store.content_payload(text) {
                Some(viso::ui::Content::Text { glyphs, .. }) => glyphs.len(),
                _ => 0,
            }
        })
        .collect()
}

/// Which cell wears the active look, and whether its caret shows.
fn active(app: &DrivenApp<CodeApp>, p: &Parts) -> Option<(usize, bool)> {
    let store = app.store();
    p.cells.iter().enumerate().find_map(|(i, &cell)| {
        let look = store.interaction_style(cell).unwrap();
        let on = matches!(
            look.hover_cell.and_then(|c| app.states().get(c)),
            Some(StateValue::Bool(true))
        );
        let caret = store.arena().children(cell).nth(1).unwrap();
        on.then(|| (i, !store.hidden(caret)))
    })
}

fn invalid(app: &DrivenApp<CodeApp>, p: &Parts) -> bool {
    let look = app.store().interaction_style(p.cells[0]).unwrap();
    matches!(
        look.pressed_cell.and_then(|c| app.states().get(c)),
        Some(StateValue::Bool(true))
    )
}

#[test]
fn a_press_focuses_the_field_and_typing_fills_the_cells_at_the_end() {
    let app = run(&[]);
    let p = parts(&app);
    let store = app.store();
    assert_eq!(p.cells.len(), 6);
    let row = store.world(p.row);
    assert_eq!((row.x, row.y, row.w, row.h), (100.0, 100.0, 304.0, 52.0));
    assert_eq!(store.world(p.field), row, "the field lies over the cells");
    assert_eq!(store.opacity(p.field), 0.0, "drawing nothing");
    let semantics = store.semantics(p.field).unwrap();
    assert_eq!(semantics.role, Role::TextField);
    assert_eq!(semantics.label.as_deref(), Some("Verification code"));
    assert_eq!(active(&app, &p), None, "no active cell before the focus");

    let app = run(&[click(ON_CELLS)]);
    let p = parts(&app);
    assert_eq!(app.store().focused(), Some(p.field));
    assert_eq!(active(&app, &p), Some((0, true)), "the first, its caret on");
    let entry = app.text_entry().flatten().expect("it has the focus");
    assert_eq!(entry.autofill, Some(Autofill::OneTimeCode));
    assert_eq!(entry.kind, InputKind::Digits);

    let app = run(&[click(ON_CELLS), typed("12"), key(Key::Left), typed("3")]);
    let p = parts(&app);
    assert_eq!(heard(), ["change 12", "change 123"], "added at the end");
    assert_eq!(cells(&app, &p), [1, 1, 1, 0, 0, 0]);
    assert_eq!(app.field_text(p.field), Some("123"));
    assert_eq!(active(&app, &p), Some((3, true)));
    assert_eq!(
        app.store().semantics(p.field).unwrap().value.as_deref(),
        Some("1 2 3"),
        "read out one by one"
    );

    let app = run(&[
        click(ON_CELLS),
        typed("12"),
        typed("x"),
        key(Key::Backspace),
    ]);
    let p = parts(&app);
    assert_eq!(heard(), ["change 12", "change 1"], "a letter is refused");
    assert_eq!(cells(&app, &p), [1, 0, 0, 0, 0, 0]);
    assert_eq!(active(&app, &p), Some((1, true)));
}

#[test]
fn a_paste_replaces_the_code_and_the_last_cell_completes_it() {
    let app = run(&[click(ON_CELLS), typed("9"), paste("Your code is 246-810.")]);
    let p = parts(&app);
    assert_eq!(heard(), ["change 9", "change 246810", "complete 246810"]);
    assert_eq!(cells(&app, &p), [1; 6]);
    assert_eq!(app.field_text(p.field), Some("246810"));
    assert_eq!(active(&app, &p), Some((5, false)), "the last, no caret");
    assert!(!invalid(&app, &p));

    run(&[
        click(ON_CELLS),
        typed("2468"),
        typed("1"),
        typed("0"),
        key(Key::Enter),
    ]);
    assert_eq!(
        heard(),
        [
            "change 2468",
            "change 24681",
            "change 246810",
            "complete 246810",
            "complete 246810",
        ],
        "Enter on a full field completes it again"
    );
}

#[test]
fn a_wrong_code_marked_invalid_shakes_until_it_changes() {
    // A few frames into the shake: the run stops short of it ending.
    heard();
    let mut script = vec![redraw(), redraw()];
    script.extend(click(ON_CELLS));
    script.extend(typed("111111"));
    script.extend(frames(3));
    let app = drive_scripted_frames::<CodeApp>(script, STEP, 12);
    let p = parts(&app);
    assert_eq!(heard(), ["change 111111", "complete 111111"]);
    assert!(invalid(&app, &p), "the error look");
    assert_ne!(app.store().translate(p.row).x, 0.0, "shaking");

    let app = run(&[click(ON_CELLS), typed("111111")]);
    let p = parts(&app);
    assert_eq!(app.store().translate(p.row).x, 0.0, "the shake ends");
    assert!(invalid(&app, &p), "the look holds");

    let app = run(&[click(ON_CELLS), typed("111111"), key(Key::Backspace)]);
    let p = parts(&app);
    assert!(!invalid(&app, &p), "valid again as it changes");
    assert_eq!(cells(&app, &p), [1, 1, 1, 1, 1, 0]);
}

#[test]
fn a_secure_field_dots_its_cells_and_reads_out_nothing() {
    SECURE.with(|s| s.set(true));
    let app = run(&[click(ON_CELLS), typed("42")]);
    SECURE.with(|s| s.set(false));
    let p = parts(&app);
    assert_eq!(cells(&app, &p), [1, 1, 0, 0, 0, 0]);
    assert_eq!(app.field_text(p.field), Some("42"));
    let semantics = app.store().semantics(p.field).unwrap();
    assert_eq!(semantics.role, Role::SecureField);
    assert_eq!(semantics.value, None);
    assert_eq!(heard(), ["change 42"]);
}

/// The window's pixels held to this platform's golden `name`: the cells'
/// digits are of a weight the loaded face lacks, drawn in the platform's.
fn held(app: &DrivenApp<CodeApp>, name: &str) {
    let (w, h, bgra) = app.pixels().expect("the window has a surface");
    let path = std::path::PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join(format!("tests/golden/{name}.png"));
    golden::check_on_host(&path, &GoldenImage::from_bgra8(w, h, &bgra), 2);
}

#[test]
fn its_cells_draw_the_code_the_active_one_and_the_error_look() {
    held(&run(&[click(ON_CELLS), typed("123")]), "code_field");
    held(
        &run(&[click(ON_CELLS), typed("111111")]),
        "code_field-invalid",
    );
}
