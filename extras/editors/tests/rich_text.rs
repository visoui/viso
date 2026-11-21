//! The rich text document edited without a view: text and blocks edited,
//! marks shifting with the text around them, undo and redo with typed runs
//! coalesced, the clipboard as text and as Markdown, and the Markdown
//! shortcuts typed into it.

use viso_editors::rich_text::{
    Block, BlockKind, DocPos, DocSelection, Document, Mark, MarkKind, MarkSpan, Motion, RichText,
};

fn doc(blocks: Vec<Block>) -> RichText {
    RichText::from_blocks(blocks)
}

fn at(block: usize, offset: usize) -> DocPos {
    DocPos::new(block, offset)
}

fn texts(rt: &RichText) -> Vec<String> {
    rt.document()
        .blocks()
        .iter()
        .map(|b| b.text().to_owned())
        .collect()
}

fn kinds(rt: &RichText) -> Vec<BlockKind> {
    rt.document()
        .blocks()
        .iter()
        .map(|b| b.kind.clone())
        .collect()
}

fn type_str(rt: &mut RichText, s: &str) {
    for c in s.chars() {
        rt.type_text(&c.to_string());
    }
}

#[test]
fn marks_shift_and_grow_with_the_text_around_them() {
    let mut rt = doc(vec![
        Block::paragraph("hello world").with_mark(6..11, Mark::Bold),
    ]);
    rt.set_selection(DocSelection::caret(at(0, 0)));
    rt.insert_text(">> ");
    let b = rt.document().block(0);
    assert_eq!(b.text(), ">> hello world");
    assert_eq!(b.marks(), &[MarkSpan::new(9..14, Mark::Bold)]);
    // Typed at the mark's end, text takes the mark.
    rt.set_selection(DocSelection::caret(at(0, 14)));
    rt.type_text("!");
    assert_eq!(
        rt.document().block(0).marks(),
        &[MarkSpan::new(9..15, Mark::Bold)]
    );
    // Deleting into the mark shrinks it; deleting it all removes it.
    rt.set_selection(DocSelection::new(at(0, 7), at(0, 11)));
    rt.delete_selection();
    let b = rt.document().block(0);
    assert_eq!(b.text(), ">> hellrld!");
    assert_eq!(b.marks(), &[MarkSpan::new(7..11, Mark::Bold)]);
    rt.set_selection(DocSelection::new(at(0, 6), at(0, 11)));
    rt.delete_selection();
    assert!(rt.document().block(0).marks().is_empty());
}

#[test]
fn enter_splits_a_block_and_backspace_joins_it_back() {
    let mut rt = doc(vec![
        Block::new(BlockKind::Heading(2), "Title here").with_mark(0..5, Mark::Italic),
    ]);
    rt.set_selection(DocSelection::caret(at(0, 5)));
    rt.enter();
    assert_eq!(texts(&rt), ["Title", " here"]);
    // A heading broken goes on as a paragraph.
    assert_eq!(kinds(&rt), [BlockKind::Heading(2), BlockKind::Paragraph]);
    assert_eq!(rt.selection(), DocSelection::caret(at(1, 0)));
    rt.backspace(false);
    assert_eq!(texts(&rt), ["Title here"]);
    assert_eq!(rt.selection(), DocSelection::caret(at(0, 5)));
    assert_eq!(
        rt.document().block(0).marks(),
        &[MarkSpan::new(0..5, Mark::Italic)]
    );
}

#[test]
fn a_list_item_goes_on_as_another_and_an_empty_one_leaves_the_list() {
    let mut rt = doc(vec![Block::new(BlockKind::Bullet { depth: 0 }, "one")]);
    rt.set_selection(DocSelection::caret(at(0, 3)));
    rt.enter();
    assert_eq!(kinds(&rt)[1], BlockKind::Bullet { depth: 0 });
    assert!(rt.indent());
    assert_eq!(kinds(&rt)[1], BlockKind::Bullet { depth: 1 });
    // An empty nested item comes out a level, then out of the list.
    rt.enter();
    assert_eq!(kinds(&rt)[1], BlockKind::Bullet { depth: 0 });
    rt.enter();
    assert_eq!(kinds(&rt)[1], BlockKind::Paragraph);
    // Backspace at a list item's start makes it a paragraph.
    rt.set_selection(DocSelection::caret(at(0, 0)));
    rt.backspace(false);
    assert_eq!(kinds(&rt)[0], BlockKind::Paragraph);
}

#[test]
fn toggling_a_mark_over_a_selection_across_blocks() {
    let mut rt = doc(vec![Block::paragraph("abc"), Block::paragraph("def")]);
    rt.set_selection(DocSelection::new(at(0, 1), at(1, 2)));
    assert!(!rt.has_mark(MarkKind::Bold));
    rt.toggle_mark(MarkKind::Bold);
    assert!(rt.has_mark(MarkKind::Bold));
    assert_eq!(
        rt.document().block(0).marks(),
        &[MarkSpan::new(1..3, Mark::Bold)]
    );
    assert_eq!(
        rt.document().block(1).marks(),
        &[MarkSpan::new(0..2, Mark::Bold)]
    );
    rt.toggle_mark(MarkKind::Bold);
    assert!(rt.document().blocks().iter().all(|b| b.marks().is_empty()));
    // At a caret, a toggled mark is what the next typed text takes.
    rt.set_selection(DocSelection::caret(at(0, 3)));
    rt.toggle_mark(MarkKind::Italic);
    rt.type_text("x");
    assert_eq!(
        rt.document().block(0).marks(),
        &[MarkSpan::new(3..4, Mark::Italic)]
    );
}

#[test]
fn set_block_kind_and_links() {
    let mut rt = doc(vec![Block::paragraph("a"), Block::paragraph("b")]);
    rt.select_all();
    rt.set_block_kind(BlockKind::Ordered { depth: 0, start: 1 });
    assert_eq!(
        kinds(&rt),
        [
            BlockKind::Ordered { depth: 0, start: 1 },
            BlockKind::Ordered { depth: 0, start: 1 }
        ]
    );
    rt.set_selection(DocSelection::new(at(1, 0), at(1, 1)));
    rt.set_link(Some("https://example.com"));
    assert_eq!(
        rt.document().block(1).marks(),
        &[MarkSpan::new(
            0..1,
            Mark::Link("https://example.com".into())
        )]
    );
    rt.set_link(None);
    assert!(rt.document().block(1).marks().is_empty());
}

#[test]
fn undo_takes_back_a_typed_run_at_once_and_redo_brings_it_again() {
    let mut rt = doc(vec![Block::paragraph("")]);
    type_str(&mut rt, "hello");
    type_str(&mut rt, " world");
    assert_eq!(texts(&rt), ["hello world"]);
    // A space closes the run it ends: "hello " and "world" are two steps.
    assert!(rt.undo());
    assert_eq!(texts(&rt), ["hello "]);
    assert!(rt.undo());
    assert_eq!(texts(&rt), [""]);
    assert!(!rt.undo());
    assert!(rt.redo());
    assert!(rt.redo());
    assert_eq!(texts(&rt), ["hello world"]);
    assert_eq!(rt.selection(), DocSelection::caret(at(0, 11)));
    // A move between keystrokes ends the run.
    rt.move_by(Motion::Left, false);
    rt.type_text("X");
    rt.type_text("Y");
    assert_eq!(texts(&rt), ["hello worlXYd"]);
    assert!(rt.undo());
    assert_eq!(texts(&rt), ["hello world"]);
    // Backspaces in a row are one step.
    rt.move_by(Motion::DocEnd, false);
    for _ in 0..5 {
        rt.backspace(false);
    }
    assert_eq!(texts(&rt), ["hello "]);
    assert!(rt.undo());
    assert_eq!(texts(&rt), ["hello world"]);
    // A split block is one step.
    rt.set_selection(DocSelection::caret(at(0, 5)));
    rt.enter();
    assert!(rt.undo());
    assert_eq!(texts(&rt), ["hello world"]);
    assert!(rt.redo());
    assert_eq!(texts(&rt), ["hello", " world"]);
}

#[test]
fn graphemes_and_words_move_the_caret() {
    let mut rt = doc(vec![
        Block::paragraph("e\u{301}t\u{e9} deux"),
        Block::paragraph("x"),
    ]);
    rt.set_selection(DocSelection::caret(at(0, 0)));
    rt.move_by(Motion::Right, false);
    // A letter and its combining accent are one step.
    assert_eq!(rt.selection().head, at(0, 3));
    rt.move_by(Motion::WordRight, false);
    assert_eq!(rt.selection().head, at(0, 6));
    rt.move_by(Motion::WordRight, true);
    assert_eq!(rt.selection(), DocSelection::new(at(0, 6), at(0, 11)));
    rt.move_by(Motion::Right, false);
    assert_eq!(rt.selection().head, at(0, 11));
    // Past a block's end into the next.
    rt.move_by(Motion::Right, false);
    assert_eq!(rt.selection().head, at(1, 0));
    rt.backspace(false);
    assert_eq!(texts(&rt), ["e\u{301}t\u{e9} deuxx"]);
    rt.backspace(true);
    assert_eq!(texts(&rt), ["e\u{301}t\u{e9} x"]);
}

#[test]
fn copy_and_paste_as_text_and_as_markdown() {
    let mut rt = doc(vec![
        Block::new(BlockKind::Heading(1), "Head"),
        Block::paragraph("some bold text").with_mark(5..9, Mark::Bold),
    ]);
    rt.select_all();
    assert_eq!(rt.selected_text(), "Head\nsome bold text");
    assert_eq!(rt.selected_markdown(), "# Head\n\nsome **bold** text\n");
    // Within one block, what is copied is a paragraph of it.
    rt.set_selection(DocSelection::new(at(1, 5), at(1, 14)));
    assert_eq!(rt.selected_markdown(), "**bold** text\n");
    let mut other = doc(vec![Block::paragraph("[]")]);
    other.set_selection(DocSelection::caret(at(0, 1)));
    other.paste_markdown("- a\n- *b*");
    assert_eq!(texts(&other), ["[a", "b]"]);
    assert_eq!(kinds(&other)[1], BlockKind::Bullet { depth: 0 });
    assert_eq!(
        other.document().block(1).marks(),
        &[MarkSpan::new(0..1, Mark::Italic)]
    );
    let mut plain = doc(vec![Block::paragraph("")]);
    plain.paste_text("one\r\ntwo **x**");
    assert_eq!(texts(&plain), ["one", "two **x**"]);
}

#[test]
fn markdown_typed_turns_into_what_it_stands_for() {
    let mut rt = doc(vec![Block::paragraph("")]);
    rt.set_shortcuts(true);
    type_str(&mut rt, "## Title");
    assert_eq!(kinds(&rt)[0], BlockKind::Heading(2));
    assert_eq!(texts(&rt), ["Title"]);
    rt.enter();
    type_str(&mut rt, "- item");
    assert_eq!(kinds(&rt)[1], BlockKind::Bullet { depth: 0 });
    assert_eq!(texts(&rt)[1], "item");
    rt.enter();
    rt.enter();
    type_str(&mut rt, "a **bold** b");
    let b = rt.document().block(2);
    assert_eq!(b.kind, BlockKind::Paragraph);
    assert_eq!(b.text(), "a bold b");
    assert_eq!(b.marks(), &[MarkSpan::new(2..6, Mark::Bold)]);
    rt.enter();
    type_str(&mut rt, "```");
    assert!(matches!(kinds(&rt)[3], BlockKind::Code { .. }));
    assert_eq!(texts(&rt)[3], "");
    // A shortcut is a step of its own: undo shows what was typed.
    let mut again = doc(vec![Block::paragraph("")]);
    again.set_shortcuts(true);
    type_str(&mut again, "> ");
    assert_eq!(kinds(&again)[0], BlockKind::Quote);
    assert!(again.undo());
    assert_eq!(kinds(&again)[0], BlockKind::Paragraph);
    assert_eq!(texts(&again), ["> "]);
}

#[test]
fn a_document_is_never_without_a_block() {
    let d = Document::new(Vec::new());
    assert_eq!(d.len(), 1);
    let mut rt = doc(vec![Block::new(BlockKind::Rule, "")]);
    rt.select_all();
    rt.delete_selection();
    assert_eq!(rt.document().len(), 1);
}
