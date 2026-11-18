//! Inlay hints in a session: text in a line's cells that is not in the
//! document. A caret steps over a hint as over nothing, up and down land
//! beside one, a click on one lands at its byte, selections and copies
//! leave hints out, and each hint stays with the text it is of as the text
//! around it is edited.

use viso::ui::text_edit::Motion;
use viso_code_editor::session::{Inlay, InlayKind};
use viso_code_editor::{Config, Selection, Selections, Session};

const TEXT: &str = "let a = add(1, 2);\nlet total = a;\n";

/// A session of `TEXT` with a type hint after `a` and parameter hints
/// before `1` and `2`.
fn hinted() -> Session {
    let mut s = Session::new(TEXT);
    s.set_inlays(vec![
        Inlay::new(15, "y:", InlayKind::Parameter).padded(false, true),
        Inlay::new(5, ": i32", InlayKind::Type),
        Inlay::new(12, "x:", InlayKind::Parameter).padded(false, true),
    ]);
    s
}

fn caret(s: &mut Session, at: usize) {
    s.set_selections(Selections::new(vec![Selection::caret(at)], 0));
}

fn head(s: &Session) -> usize {
    s.selections().primary().head
}

fn hints(s: &Session) -> Vec<(usize, String)> {
    s.line_inlay_list(0)
        .iter()
        .map(|i| (i.at, i.text.clone()))
        .collect()
}

#[test]
fn hints_take_cells_but_no_bytes() {
    let s = hinted();
    assert_eq!(s.doc().to_text(), TEXT);
    // A caret at a hint's byte stands before it; past it, the text moves
    // over by its cells: its text's, a cell of room, its padding.
    let col = |at| s.point_of(at).2;
    assert_eq!(col(5), 5);
    assert_eq!(col(6), 6 + 6);
    assert_eq!(col(12), 12 + 6);
    assert_eq!(col(13), 13 + 6 + 4);
    assert_eq!(col(16), 16 + 6 + 4 + 4);
    assert_eq!(s.widest_cells(), 18 + 6 + 4 + 4);
}

#[test]
fn a_caret_steps_over_a_hint_as_over_nothing() {
    let mut s = hinted();
    caret(&mut s, 4);
    let mut seen = vec![head(&s)];
    for _ in 0..3 {
        s.move_cursors(Motion::Right, false);
        seen.push(head(&s));
    }
    assert_eq!(seen, [4, 5, 6, 7]);
    for _ in 0..3 {
        s.move_cursors(Motion::Left, false);
    }
    assert_eq!(head(&s), 4);
    // By word, the hints are not words.
    caret(&mut s, 8);
    s.move_cursors(Motion::WordRight, false);
    assert_eq!(head(&s), 11);
    caret(&mut s, 11);
    s.move_cursors(Motion::WordLeft, false);
    assert_eq!(head(&s), 8);
    // The line's end is the text's, before nothing drawn after it.
    caret(&mut s, 0);
    s.move_cursors(Motion::LineEnd, false);
    assert_eq!(head(&s), 18);
}

#[test]
fn up_and_down_land_beside_a_hint_and_keep_their_column() {
    let mut s = hinted();
    // Under the type hint's cells: up lands at its byte.
    caret(&mut s, TEXT.find("total").unwrap() + 4);
    assert_eq!(s.point_of(head(&s)).2, 8);
    s.move_cursors(Motion::Up, false);
    assert_eq!(head(&s), 5);
    // Down goes back to the column it aimed for.
    s.move_cursors(Motion::Down, false);
    assert_eq!(s.point_of(head(&s)).2, 8);
    // Past the hint, up lands on the byte drawn in that column.
    caret(&mut s, TEXT.rfind(';').unwrap());
    let col = s.point_of(head(&s)).2;
    assert_eq!(col, 13);
    s.move_cursors(Motion::Up, false);
    assert_eq!(head(&s), 7);
    assert_eq!(s.point_of(head(&s)).2, 13);
}

#[test]
fn a_click_on_a_hint_lands_at_its_byte() {
    let s = hinted();
    for x in [5.0, 7.5, 10.9] {
        assert_eq!(s.position_at(0, 0, x), 5, "at {x}");
    }
    // Past the hint, the nearer side of the space after `a`.
    assert_eq!(s.position_at(0, 0, 11.4), 5);
    assert_eq!(s.position_at(0, 0, 11.6), 6);
    // On a padded hint's padding, still its byte.
    assert_eq!(s.position_at(0, 0, 21.5), 12);
}

#[test]
fn selections_and_copies_leave_hints_out() {
    let mut s = hinted();
    caret(&mut s, 0);
    s.move_cursors(Motion::LineEnd, true);
    assert_eq!(s.selections().primary().range(), 0..18);
    assert_eq!(s.copy_text().as_deref(), Some("let a = add(1, 2);"));
    // A selection grown a grapheme at a time over a hint takes one byte a
    // step.
    caret(&mut s, 4);
    s.move_cursors(Motion::Right, true);
    s.move_cursors(Motion::Right, true);
    assert_eq!(s.copy_text().as_deref(), Some("a "));
    // A cut takes the text and leaves the hints by theirs.
    caret(&mut s, 8);
    s.move_cursors(Motion::WordRight, true);
    assert_eq!(s.cut().as_deref(), Some("add"));
    assert_eq!(s.doc().line(0), "let a = (1, 2);");
    assert_eq!(
        hints(&s),
        [(5, ": i32".into()), (9, "x:".into()), (12, "y:".into())]
    );
}

#[test]
fn a_hint_stays_with_the_text_it_is_of() {
    let mut s = hinted();
    // Typed at the end of a name, the name grows and its type follows it.
    caret(&mut s, 5);
    s.type_text("b");
    assert_eq!(s.doc().line(0), "let ab = add(1, 2);");
    assert_eq!(hints(&s)[0], (6, ": i32".into()));
    // Typed at the start of an argument, the argument grows behind its
    // parameter's name.
    caret(&mut s, 13);
    s.type_text("9");
    assert_eq!(s.doc().line(0), "let ab = add(91, 2);");
    assert_eq!(hints(&s)[1], (13, "x:".into()));
    // Deleting the text a hint sits inside takes the hint.
    s.replace_range(12..15, "");
    assert_eq!(s.doc().line(0), "let ab = add, 2);");
    assert_eq!(
        hints(&s),
        [(6, ": i32".into()), (14, "y:".into())],
        "the hint inside the deleted text goes"
    );
}

#[test]
fn a_wrapped_line_counts_its_hints() {
    let mut s = hinted();
    s.set_config(Config {
        wrap: true,
        ..Config::default()
    });
    s.set_wrap_cells(16);
    let mut plain = Session::new(TEXT);
    plain.set_config(s.config());
    plain.set_wrap_cells(16);
    // The hints' cells wrap the line to more rows than its text alone.
    let (hinted_rows, plain_rows) = (s.line_rows(0), plain.line_rows(0));
    assert!(
        hinted_rows.len() > plain_rows.len(),
        "{hinted_rows:?} {plain_rows:?}"
    );
    // No row is wider than the wrap, its hints counted.
    for at in 0..=18 {
        let (_, _, col) = s.point_of(at);
        assert!(col <= 16, "{at}: {col}");
    }
    assert!(s.point_of(16).1 > plain.point_of(16).1);
}
