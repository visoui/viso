//! The diff view through the facade: the rows each layout lays out, their
//! colors and gutter, hunk navigation, folds kept in step between the
//! columns, and a session of a diff on its own: each side lexed as its own
//! text, copies leaving the gaps out.

mod common;

use std::cell::{Cell, RefCell};
use std::rc::Rc;

use common::{Key, RawEvent, RawModifiers, STEP, click, key, key_with, primary, redraw};
use viso::__test_support::{DrivenApp, drive_scripted};
use viso::prelude::*;
use viso::ui::{Axis, Component, FlexStyle, Sizing};
use viso_code_editor::diff::Diff;
use viso_code_editor::highlight::TokenKind;
use viso_code_editor::lang::Lang;
use viso_code_editor::{DiffLayout, DiffSide, DiffSlot, Session, Theme, diff_view};

thread_local! {
    static TEXTS: RefCell<(String, String)> = const { RefCell::new((String::new(), String::new())) };
    static LAYOUT: Cell<DiffLayout> = const { Cell::new(DiffLayout::Inline) };
    static SLOT: RefCell<DiffSlot> = RefCell::new(DiffSlot::default());
    static CONTEXT: Cell<usize> = const { Cell::new(1) };
}

struct DiffApp;

impl Application for DiffApp {
    fn new(cx: &mut AppCx) -> Self {
        cx.use_packaged_fonts(viso::packaged_fonts!("tests/fixtures"));
        DiffApp
    }

    fn window_config(&self) -> viso::ui::WindowConfig {
        viso::ui::WindowConfig {
            caption: false,
            ..Default::default()
        }
    }

    fn build(&mut self, cx: &mut BuildCx<'_>) {
        let (old, new) = TEXTS.with(|t| t.borrow().clone());
        let slot = SLOT.with(|s| s.borrow().clone());
        cx.flex(
            FlexStyle {
                size: Sizing::fill(),
                axis: Axis::Column,
                ..FlexStyle::default()
            },
            |cx| {
                diff_view(old, new)
                    .language(Rc::new(Lang::Rust))
                    .layout(LAYOUT.with(Cell::get))
                    .context(CONTEXT.with(Cell::get))
                    .family(viso::ui::FontFamily::Named("DejaVu Sans Mono".into()))
                    .size(Sizing::fixed(800.0, 400.0))
                    .handle(&slot)
                    .build(cx);
            },
        );
    }
}

fn run(old: &str, new: &str, layout: DiffLayout, steps: &[Vec<RawEvent>]) -> DrivenApp<DiffApp> {
    TEXTS.with(|t| *t.borrow_mut() = (old.to_owned(), new.to_owned()));
    LAYOUT.with(|l| l.set(layout));
    SLOT.with(|s| *s.borrow_mut() = DiffSlot::default());
    let mut script = vec![redraw(), redraw(), redraw()];
    for step in steps {
        script.extend(step.iter().cloned());
    }
    script.push(redraw());
    script.push(redraw());
    drive_scripted::<DiffApp>(script, STEP)
}

fn handle() -> viso_code_editor::DiffHandle {
    SLOT.with(|s| s.borrow().borrow().clone().expect("built"))
}

const OLD: &str = "fn a() {\n    let x = 1;\n    one();\n    two();\n    three();\n    four();\n    five();\n    drop_me();\n}\n";
const NEW: &str = "fn a() {\n    let y = 1;\n    one();\n    two();\n    three();\n    four();\n    five();\n}\nfn b() {}\n";

#[test]
fn one_column_numbers_both_sides_marks_changes_and_folds_the_rest() {
    let _app = run(OLD, NEW, DiffLayout::Inline, &[]);
    let h = handle();
    assert_eq!(
        h.dump(),
        "   1    1   fn a() {\n\
         \x20  2      -     let x = 1;\n\
         \x20       2 +     let y = 1;\n\
         \x20  3    3       one();\n\
         \x20  4    4       two(); \u{22ef} 2 unchanged lines\n\
         \x20  7    7       five();\n\
         \x20  8      -     drop_me();\n\
         \x20  9    8   }\n\
         \x20       9 + fn b() {}\n\
         \x20 10   10\n"
    );
    let editor = &h.editors()[0];
    let theme = Theme::default();
    let drawn = editor.drawn();
    let row = |line: usize| drawn.iter().find(|r| r.line == line).expect("drawn");
    // A removed row: its whole width behind it, its changed word brighter,
    // and its mark.
    let removed = row(1);
    assert!(
        removed
            .marks
            .iter()
            .any(|m| m.3 < 0.0 && m.4 == theme.diff_removed)
    );
    assert!(
        removed
            .marks
            .iter()
            .any(|m| m.3 > 0.0 && m.4 == theme.diff_removed_word)
    );
    assert!(
        removed
            .gutter_text
            .iter()
            .any(|g| g.1 == "-" && g.2 == theme.diff_removed_mark)
    );
    assert!(
        removed
            .gutter_marks
            .iter()
            .any(|m| m.2 == theme.diff_removed_mark)
    );
    let added = row(2);
    assert!(
        added
            .marks
            .iter()
            .any(|m| m.3 < 0.0 && m.4 == theme.diff_added)
    );
    assert!(
        added
            .gutter_text
            .iter()
            .any(|g| g.1 == "+" && g.2 == theme.diff_added_mark)
    );
    // An unchanged row has neither.
    assert!(
        !row(0)
            .marks
            .iter()
            .any(|m| m.4 == theme.diff_added || m.4 == theme.diff_removed)
    );
    // Its numbers: the old line's, then the new one's further right.
    let same = row(0);
    let numbers: Vec<_> = same
        .gutter_text
        .iter()
        .filter(|g| g.1 == "1")
        .map(|g| g.0)
        .collect();
    assert_eq!(numbers.len(), 2);
    assert!(numbers[0] < numbers[1]);
}

#[test]
fn side_by_side_rows_line_up_with_gaps_and_fold_together() {
    let _app = run(OLD, NEW, DiffLayout::SideBySide, &[]);
    let h = handle();
    assert_eq!(
        h.dump(),
        "   1   fn a() {                       |    1   fn a() {\n\
         \x20  2 -     let x = 1;                 |    2 +     let y = 1;\n\
         \x20  3       one();                     |    3       one();\n\
         \x20  4       two(); \u{22ef} 2 unchanged lines |    4       two(); \u{22ef} 2 unchanged lines\n\
         \x20  7       five();                    |    7       five();\n\
         \x20  8 -     drop_me();                 |        ~\n\
         \x20  9   }                              |    8   }\n\
         \x20      ~                              |    9 + fn b() {}\n\
         \x20 10                                  |   10\n"
    );
    let editors = h.editors();
    assert_eq!(editors.len(), 2);
    // The gap's row is shaded on its side.
    let theme = Theme::default();
    let gap = editors[1]
        .drawn()
        .into_iter()
        .find(|r| r.line == 7)
        .expect("the gap is drawn");
    assert!(gap.marks.iter().any(|m| m.3 < 0.0 && m.4 == theme.diff_gap));
    // A fold opened in one column opens in the other: the caret on the
    // folded row, then the key that unfolds.
    let (cell, lh) = editors[0].cell_size();
    let x = editors[0].text_x() + cell;
    let unfold = if viso::ui::primary_is_logo() {
        key_with(Key::BracketRight, primary(false, true))
    } else {
        key_with(Key::BracketRight, primary(true, false))
    };
    let _app = run(
        OLD,
        NEW,
        DiffLayout::SideBySide,
        &[click((x, lh * 3.5)), unfold],
    );
    let h = handle();
    let shown: Vec<usize> = h
        .editors()
        .iter()
        .map(|e| e.with(|s| s.shown_lines()))
        .collect();
    assert_eq!(shown, [11, 11], "{}", h.dump());
}

#[test]
fn f7_goes_from_change_to_change() {
    let old: String = (0..40).map(|i| format!("line {i}\n")).collect();
    let new = old
        .replace("line 5\n", "line five\n")
        .replace("line 30\n", "");
    let line = |app: &DrivenApp<DiffApp>| {
        let _ = app;
        handle().editors()[0].with(|s| s.doc().line_of(s.selections().primary().head))
    };
    let focus = click((200.0, 5.0));
    let app = run(
        &old,
        &new,
        DiffLayout::Inline,
        &[focus.clone(), key(Key::F7)],
    );
    assert_eq!(line(&app), 5);
    let shift = RawModifiers {
        shift: true,
        ..Default::default()
    };
    let app = run(
        &old,
        &new,
        DiffLayout::Inline,
        &[focus.clone(), key(Key::F7), key(Key::F7)],
    );
    assert_eq!(line(&app), 31);
    let app = run(
        &old,
        &new,
        DiffLayout::Inline,
        &[focus, key(Key::F7), key(Key::F7), key_with(Key::F7, shift)],
    );
    assert_eq!(line(&app), 5);
    // The row's text is the changed line's: the removed one, then the added.
    let h = handle();
    let rows =
        h.editors()[0].with(|s| (s.doc().line(5).into_owned(), s.doc().line(6).into_owned()));
    assert_eq!(rows, ("line 5".to_owned(), "line five".to_owned()));
}

#[test]
fn each_side_is_lexed_as_its_own_text() {
    let old = "let a = 1;\n/* start\nlet b = 2; */\nlet c = 3;\n";
    let new = "let a = 1;\nlet b = 2; */\nlet c = 3;\n";
    let diff = Rc::new(Diff::new(old, new));
    let mut s = Session::for_diff(Rc::clone(&diff), DiffSide::Both, 3, &Theme::default());
    s.set_language(Rc::new(Lang::Rust));
    assert_eq!(s.doc().line(1), "/* start");
    assert_eq!(s.kind_at(s.doc().line_start(1)), TokenKind::Comment);
    // The new side never opened the comment.
    assert_eq!(s.kind_at(s.doc().line_start(2)), TokenKind::Keyword);
    // The old side's column carries it on.
    let mut left = Session::for_diff(diff, DiffSide::Old, 3, &Theme::default());
    left.set_language(Rc::new(Lang::Rust));
    assert_eq!(left.kind_at(left.doc().line_start(2)), TokenKind::Comment);
}

#[test]
fn a_copy_leaves_the_gaps_out() {
    let diff = Rc::new(Diff::new("a\nb\nc\n", "a\nc\nd\n"));
    let mut right = Session::for_diff(diff, DiffSide::New, 3, &Theme::default());
    assert_eq!(right.doc().to_text(), "a\n\nc\nd\n");
    assert!(right.is_gap(1));
    right.select_all();
    assert_eq!(right.copy_text().as_deref(), Some("a\nc\nd\n"));
    // Read-only: typing changes nothing.
    right.type_text("x");
    assert_eq!(right.doc().to_text(), "a\n\nc\nd\n");
}

#[test]
fn the_columns_scroll_together() {
    let old: String = (0..300).map(|i| format!("line {i}\n")).collect();
    let new = old.replace("line 290\n", "line two ninety\n");
    let to_end = if viso::ui::primary_is_logo() {
        key_with(Key::Down, primary(false, false))
    } else {
        key_with(Key::End, primary(false, false))
    };
    CONTEXT.with(|c| c.set(1000));
    let _app = run(
        &old,
        &new,
        DiffLayout::SideBySide,
        &[click((100.0, 5.0)), to_end],
    );
    CONTEXT.with(|c| c.set(1));
    let h = handle();
    let editors = h.editors();
    let left = editors[0].with(|s| s.doc().line_of(s.selections().primary().head));
    assert!(left > 290, "the caret went down: {left}");
    // The right column drew the rows at the bottom too.
    let lines: Vec<usize> = editors[1].drawn().iter().map(|r| r.line).collect();
    assert!(lines.contains(&(left - 1)), "{lines:?}");
}
