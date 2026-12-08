//! Platform input that reaches the tree through the facade rather than a
//! widget handler: clipboard copy/cut/paste answered from the focused text
//! control's buffer, the text-entry area pushed for IME candidate windows and
//! the soft keyboard, a cancelled contact releasing capture, and per-contact
//! touch routing.

use std::cell::{Cell, RefCell};

use std::time::Duration;

use viso::__test_support::drive_scripted;
use viso::platform::{
    ClipboardReply, KeyCode, Modifiers as RawModifiers, PointerButtons as RawButtons, PointerId,
    PointerKind, PointerPhase as RawPhase, RawEvent, RawKey, RawPointer, WindowId,
};
use viso::prelude::*;
use viso::ui::{Autofill, Component, FlexStyle, PointerPhase, Sizing};
use viso::widgets::text_input;

const STEP: Duration = Duration::from_millis(16);
const WIN: WindowId = WindowId(1);

thread_local! {
    /// Pointer-downs the root saw, so a test can tell which contacts routed.
    static DOWNS: Cell<u32> = const { Cell::new(0) };
    /// Whether the root captures the pointer on press.
    static CAPTURE: Cell<bool> = const { Cell::new(false) };
    /// Every value the field reported through `on_change`, in order.
    static CHANGES: RefCell<Vec<String>> = const { RefCell::new(Vec::new()) };
    /// Whether the field masks its text.
    static SECURE: Cell<bool> = const { Cell::new(false) };
    /// What the field asks the system to fill it with.
    static FILL: Cell<Option<Autofill>> = const { Cell::new(None) };
}

/// A field seeded with "hello" filling the top of a counting root, secure
/// when [`SECURE`] is set.
struct FieldApp;

impl Application for FieldApp {
    fn new(_cx: &mut AppCx) -> Self {
        FieldApp
    }

    fn window_config(&self) -> viso::ui::WindowConfig {
        viso::ui::WindowConfig {
            caption: false,
            ..Default::default()
        }
    }

    fn build(&mut self, cx: &mut BuildCx<'_>) {
        let root = cx.flex(
            FlexStyle {
                size: Sizing::fill(),
                ..FlexStyle::default()
            },
            |cx| {
                let field = text_input("Name");
                let field = match FILL.with(Cell::get) {
                    Some(hint) => field.autofill(hint),
                    None => field,
                };
                field
                    .value("hello")
                    .secure(SECURE.with(Cell::get))
                    .size(Sizing::fixed(160.0, 30.0))
                    .on_change(|_ev, text| CHANGES.with(|c| c.borrow_mut().push(text.to_owned())))
                    .build(cx);
            },
        );
        let root_id = root.id();
        cx.on_pointer(root, move |ev| {
            let Some(p) = ev.pointer() else { return };
            if p.phase == PointerPhase::Down {
                DOWNS.with(|d| d.set(d.get() + 1));
                if CAPTURE.with(Cell::get) {
                    ev.capture_pointer(root_id);
                }
            }
        });
    }
}

fn redraw() -> RawEvent {
    RawEvent::RedrawRequested { window: WIN }
}

fn mouse(x: f64, y: f64, phase: RawPhase) -> RawEvent {
    let buttons = if phase == RawPhase::Down {
        RawButtons::PRIMARY
    } else {
        RawButtons::NONE
    };
    RawEvent::Pointer(RawPointer::mouse(
        WIN,
        x,
        y,
        buttons,
        RawModifiers::default(),
        phase,
    ))
}

fn touch(id: u64, x: f64, y: f64, phase: RawPhase) -> RawEvent {
    let down = matches!(phase, RawPhase::Down | RawPhase::Moved);
    RawEvent::Pointer(RawPointer {
        window: WIN,
        pointer: PointerId(id),
        kind: PointerKind::Touch,
        x,
        y,
        pressure: if down { 1.0 } else { 0.0 },
        buttons: if down {
            RawButtons::PRIMARY
        } else {
            RawButtons::NONE
        },
        modifiers: RawModifiers::default(),
        phase,
    })
}

/// Shift+Home: select from the caret (at the end of the seed) to the start.
fn select_all() -> RawEvent {
    RawEvent::Key(RawKey {
        window: WIN,
        code: KeyCode::Home,
        logical: KeyCode::Home.us_char(),
        pressed: true,
        repeat: false,
        modifiers: RawModifiers {
            shift: true,
            ..RawModifiers::default()
        },
    })
}

/// Lay out, click into the field past the end of its text, and lay out
/// again so focus is settled with the caret at the end.
fn focused() -> Vec<RawEvent> {
    vec![
        redraw(),
        mouse(150.0, 10.0, RawPhase::Down),
        mouse(150.0, 10.0, RawPhase::Up),
        redraw(),
    ]
}

#[test]
fn copy_answers_with_the_selection_and_leaves_the_text() {
    let reply = ClipboardReply::new();
    let mut script = focused();
    script.extend([
        select_all(),
        RawEvent::CopyRequested {
            window: WIN,
            cut: false,
            reply: reply.clone(),
        },
        redraw(),
    ]);
    let app = drive_scripted::<FieldApp>(script, STEP);
    assert_eq!(reply.take().and_then(|d| d.text).as_deref(), Some("hello"));
    assert_eq!(app.focused_text(), Some("hello"));
}

#[test]
fn a_bare_caret_copies_nothing() {
    let reply = ClipboardReply::new();
    let mut script = focused();
    script.push(RawEvent::CopyRequested {
        window: WIN,
        cut: true,
        reply: reply.clone(),
    });
    script.push(redraw());
    let app = drive_scripted::<FieldApp>(script, STEP);
    assert_eq!(
        reply.take(),
        None,
        "an empty selection leaves the clipboard"
    );
    assert_eq!(app.focused_text(), Some("hello"), "and cuts nothing");
}

#[test]
fn cut_answers_with_the_selection_and_removes_it() {
    let reply = ClipboardReply::new();
    let mut script = focused();
    script.extend([
        select_all(),
        RawEvent::CopyRequested {
            window: WIN,
            cut: true,
            reply: reply.clone(),
        },
        redraw(),
    ]);
    CHANGES.with(|c| c.borrow_mut().clear());
    let app = drive_scripted::<FieldApp>(script, STEP);
    assert_eq!(reply.take().and_then(|d| d.text).as_deref(), Some("hello"));
    assert_eq!(app.focused_text(), Some(""));
    assert_eq!(CHANGES.with(|c| c.borrow().clone()), [String::new()]);
}

#[test]
fn a_secure_field_gives_nothing_to_copy_or_cut() {
    SECURE.with(|s| s.set(true));
    let reply = ClipboardReply::new();
    let mut script = focused();
    script.extend([
        select_all(),
        RawEvent::CopyRequested {
            window: WIN,
            cut: true,
            reply: reply.clone(),
        },
        redraw(),
    ]);
    let app = drive_scripted::<FieldApp>(script, STEP);
    SECURE.with(|s| s.set(false));
    assert_eq!(reply.take(), None, "the clipboard never sees its text");
    assert_eq!(app.focused_text(), Some("hello"), "and it cuts nothing");
    let entry = app.text_entry().flatten().expect("it has focus");
    assert!(entry.secure, "the platform's input takes it as a secret");
    assert_eq!(
        entry.autofill,
        Some(Autofill::Password),
        "and the system fills it with a password"
    );
}

#[test]
fn the_dsl_names_each_autofill_hint_in_the_platform_s_order() {
    let prelude = include_str!("../../dsl/src/resolve/prelude.vs");
    let body = prelude
        .split_once("export enum Autofill {")
        .and_then(|(_, rest)| rest.split_once('}'))
        .expect("the prelude declares `Autofill`")
        .0;
    let named: Vec<&str> = body.split_whitespace().collect();
    let snake = |hint: Autofill| {
        let mut out = String::new();
        for (i, c) in format!("{hint:?}").chars().enumerate() {
            if c.is_uppercase() && i > 0 {
                out.push('_');
            }
            out.push(c.to_ascii_lowercase());
        }
        out
    };
    let platform: Vec<String> = Autofill::ALL.into_iter().map(snake).collect();
    assert_eq!(named, platform, "a DSL tag indexes `Autofill::ALL`");
}

#[test]
fn a_field_asks_the_system_for_what_its_hint_names() {
    FILL.with(|f| f.set(Some(Autofill::OneTimeCode)));
    let app = drive_scripted::<FieldApp>(focused(), STEP);
    FILL.with(|f| f.set(None));
    let entry = app.text_entry().flatten().expect("it has focus");
    assert_eq!(entry.autofill, Some(Autofill::OneTimeCode));

    let plain = drive_scripted::<FieldApp>(focused(), STEP);
    let entry = plain.text_entry().flatten().expect("it has focus");
    assert_eq!(entry.autofill, None, "a plain field asks for nothing");
}

#[test]
fn paste_replaces_the_selection_on_one_line() {
    let mut script = focused();
    script.extend([
        select_all(),
        RawEvent::Paste {
            window: WIN,
            data: viso::platform::ClipboardData::text("two\r\nlines"),
            token: None,
        },
        redraw(),
    ]);
    CHANGES.with(|c| c.borrow_mut().clear());
    let app = drive_scripted::<FieldApp>(script, STEP);
    assert_eq!(app.focused_text(), Some("two lines"));
    assert_eq!(CHANGES.with(|c| c.borrow().clone()), ["two lines"]);
}

// The caret is read from the shaped text, which a headless window has only
// in a headless build: elsewhere it has no device to shape on.
#[cfg(feature = "headless")]
#[test]
fn focusing_a_field_pushes_its_box_as_the_text_entry_area() {
    let app = drive_scripted::<FieldApp>(vec![redraw()], STEP);
    assert_eq!(
        app.text_entry(),
        Some(None),
        "with nothing focused the area is pushed clear once"
    );

    // The area is the caret's column, after the text and inside the box.
    let app = drive_scripted::<FieldApp>(focused(), STEP);
    let entry = app
        .text_entry()
        .flatten()
        .expect("a focused field has an area");
    let caret = entry.caret;
    assert!(caret.width < 4.0, "a caret column, not the box: {caret:?}");
    assert!(caret.height > 0.0 && caret.height < 30.0, "{caret:?}");
    assert!(
        caret.x > 20.0 && caret.x < 160.0,
        "after the text: {caret:?}"
    );
    assert!(!entry.secure, "a plain field takes no secret");
}

#[test]
fn a_cancelled_contact_releases_capture() {
    CAPTURE.with(|c| c.set(true));
    let held = drive_scripted::<FieldApp>(
        vec![redraw(), touch(7, 20.0, 60.0, RawPhase::Down), redraw()],
        STEP,
    );
    assert!(held.store().capture().is_some(), "the press captured");
    let app = drive_scripted::<FieldApp>(
        vec![
            redraw(),
            touch(7, 20.0, 60.0, RawPhase::Down),
            touch(7, 20.0, 60.0, RawPhase::Cancel),
            redraw(),
        ],
        STEP,
    );
    CAPTURE.with(|c| c.set(false));
    assert_eq!(app.store().capture(), None);
}

#[test]
fn a_second_finger_routes_alongside_the_first() {
    DOWNS.with(|d| d.set(0));
    let _ = drive_scripted::<FieldApp>(
        vec![
            redraw(),
            touch(1, 20.0, 60.0, RawPhase::Down),
            touch(2, 40.0, 60.0, RawPhase::Down),
            touch(2, 40.0, 60.0, RawPhase::Up),
            touch(1, 20.0, 60.0, RawPhase::Up),
            touch(3, 20.0, 60.0, RawPhase::Down),
            touch(3, 20.0, 60.0, RawPhase::Up),
            redraw(),
        ],
        STEP,
    );
    assert_eq!(DOWNS.with(Cell::get), 3);
}
