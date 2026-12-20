//! The rich text editor driven through the facade: a press places the
//! caret, typed text lands there, Shift with the arrows selects, the
//! primary modifier with B bolds the selection, an edit gives new text only
//! to the block it changed, the Markdown editor reads its source again a
//! block at a time, and the editor reads as a named text field holding the
//! document's text.

mod common;

use std::cell::{Cell, RefCell};

use common::*;
use viso::__test_support::{DrivenApp, drive_scripted};
use viso::platform::{
    KeyCode as Key, Modifiers as RawModifiers, RawEvent, RawImePreedit, RawScroll, RawText,
    ScrollPhase,
};
use viso::prelude::*;
use viso::ui::{BoxStyle, FlexStyle, LeafStyle, NodeId, PointerButtons, Sizing};
use viso_editors::rich_text::{
    Block, BlockKind, DocPos, DocSelection, Document, Mark, MarkKind, MarkSpan, RichTextHandle,
    markdown_editor, rich_text_editor,
};

/// What a click on the test's spot runs.
type Action = Box<dyn Fn(&mut EventCx<'_>, RichTextHandle)>;

thread_local! {
    static HANDLE: Cell<Option<RichTextHandle>> = const { Cell::new(None) };
    static ACTION: RefCell<Option<Action>> = const { RefCell::new(None) };
    static SOURCE: RefCell<Option<String>> = const { RefCell::new(None) };
    static CHANGES: Cell<usize> = const { Cell::new(0) };
    static DOC: RefCell<Option<Document>> = const { RefCell::new(None) };
}

/// The document the rich text app starts from: a heading and paragraphs.
fn start_doc() -> Document {
    let mut blocks = vec![
        Block::new(BlockKind::Heading(1), "Notes"),
        Block::paragraph("hello world").with_mark(0..5, Mark::Italic),
        Block::new(BlockKind::Bullet { depth: 0 }, "first"),
        Block::new(BlockKind::Ordered { depth: 0, start: 1 }, "second"),
    ];
    for i in 0..40 {
        blocks.push(Block::paragraph(format!("filler paragraph {i}")));
    }
    Document::new(blocks)
}

struct App;

impl Application for App {
    fn new(cx: &mut AppCx) -> Self {
        cx.load_font(
            &include_bytes!("../../../crates/text/tests/fixtures/DejaVuSans-subset.ttf")[..],
        );
        App
    }

    fn window_config(&self) -> viso::ui::WindowConfig {
        viso::ui::WindowConfig {
            caption: false,
            size: (800.0, 600.0),
            ..Default::default()
        }
    }

    fn build(&mut self, cx: &mut BuildCx<'_>) {
        cx.flex(
            FlexStyle {
                axis: viso::ui::Axis::Column,
                size: Sizing::fill(),
                ..FlexStyle::default()
            },
            |cx| {
                let spot = cx.leaf(LeafStyle {
                    size: Sizing::fixed(40.0, 40.0),
                    style: BoxStyle::NONE,
                });
                let editor = match SOURCE.with(|s| s.borrow().clone()) {
                    Some(src) => markdown_editor(&src),
                    None => {
                        rich_text_editor(DOC.with(|d| d.borrow().clone()).unwrap_or_else(start_doc))
                    }
                };
                let h = editor
                    .on_change(|_, _| CHANGES.with(|c| c.set(c.get() + 1)))
                    .build(cx);
                HANDLE.with(|c| c.set(Some(h)));
                cx.on_pointer(spot, move |ev| {
                    if ev
                        .pointer()
                        .is_some_and(|p| p.released(PointerButtons::PRIMARY))
                    {
                        ACTION.with(|a| {
                            if let Some(f) = a.borrow().as_ref() {
                                f(ev, h);
                            }
                        });
                    }
                });
            },
        );
    }
}

fn run(source: Option<&str>, steps: &[Vec<RawEvent>]) -> DrivenApp<App> {
    SOURCE.with(|s| *s.borrow_mut() = source.map(str::to_owned));
    CHANGES.with(|c| c.set(0));
    let mut script = vec![redraw(), redraw(), redraw()];
    for step in steps {
        script.extend(step.iter().cloned());
        script.extend(std::iter::repeat_n(redraw(), 3));
    }
    drive_scripted::<App>(script, STEP)
}

fn handle() -> RichTextHandle {
    HANDLE.with(|c| c.get()).expect("built")
}

fn typed(text: &str) -> Vec<RawEvent> {
    vec![
        RawEvent::Text(RawText {
            window: WIN,
            text: text.into(),
        }),
        redraw(),
        redraw(),
    ]
}

fn preedit(text: &str) -> Vec<RawEvent> {
    vec![
        RawEvent::ImePreedit(RawImePreedit {
            window: WIN,
            text: text.into(),
            caret: text.len(),
            clauses: Default::default(),
        }),
        redraw(),
        redraw(),
    ]
}

/// The platform's primary modifier.
fn primary() -> RawModifiers {
    if viso::ui::primary_is_logo() {
        RawModifiers {
            logo: true,
            ..RawModifiers::default()
        }
    } else {
        RawModifiers {
            control: true,
            ..RawModifiers::default()
        }
    }
}

/// The text node of block `i`.
fn text_node(app: &DrivenApp<App>, i: usize) -> NodeId {
    handle()
        .text_node(app.states(), i)
        .expect("the block's row is mounted")
}

fn settle(app: &mut DrivenApp<App>, steps: &[Vec<RawEvent>]) {
    for step in steps {
        app.step(step.iter().cloned(), 2);
        app.settle(2);
    }
}

#[test]
fn typing_selecting_and_bolding() {
    let mut app = run(None, &[]);
    let h = handle();
    let store = app.store();
    // A press at the start of "hello world" puts the caret there.
    let first = text_node(&app, 1);
    let r = store.world(first);
    assert!(r.w > 100.0 && r.h > 5.0, "laid out: {r:?}");
    let press = within(store, first, 1.0, r.h * 0.5);
    settle(&mut app, &[click(press)]);
    assert_eq!(
        h.selection(app.states()),
        Some(DocSelection::caret(DocPos::new(1, 0)))
    );
    settle(&mut app, &[typed("A"), typed("b"), typed("c")]);
    assert!(h.text(app.states()).contains("\nAbchello world\n"));
    assert_eq!(CHANGES.with(Cell::get), 3);
    // Typing gives new text to the one block typed in.
    assert_eq!(h.relaid(app.states()), 1);
    // At a block's start, typed text takes the marks of the text after
    // it. Shift with Left selects back over what was typed.
    let shift_left = key_with(Key::Left, shift());
    settle(
        &mut app,
        &[shift_left.clone(), shift_left.clone(), shift_left],
    );
    assert_eq!(
        h.selection(app.states()),
        Some(DocSelection::new(DocPos::new(1, 3), DocPos::new(1, 0)))
    );
    // The selection is drawn over the three characters, from the text's
    // left edge.
    let quads = drawn_quads(&app, 1);
    assert_eq!(quads.len(), 1, "{quads:?}");
    let sel = quads[0];
    assert!(sel.x.abs() < 0.5 && sel.w > 10.0 && sel.h > 10.0, "{sel:?}");
    settle(&mut app, &[key_with(Key::B, primary())]);
    assert!(h.has_mark(app.states(), MarkKind::Bold));
    let marks = h
        .with(app.states(), |rt| rt.document().block(1).marks().to_vec())
        .expect("built");
    assert_eq!(
        marks,
        [
            MarkSpan::new(0..3, Mark::Bold),
            MarkSpan::new(0..8, Mark::Italic),
        ]
    );
    // Undo takes the bold back; the selection stays.
    settle(&mut app, &[key_with(Key::Z, primary())]);
    assert!(!h.has_mark(app.states(), MarkKind::Bold));
    // Enter breaks the block: one block changed, one added.
    settle(&mut app, &[key(Key::Right), key(Key::Enter)]);
    let text = h.text(app.states());
    assert!(text.contains("\nAbc\nhello world\n"), "{text:?}");
    assert_eq!(h.relaid(app.states()), 2);
    // The caret is drawn at the start of the block it is in, and the block
    // it left draws nothing.
    let caret = drawn_quads(&app, 2);
    assert_eq!(caret.len(), 1, "{caret:?}");
    assert!(caret[0].w < 3.0 && caret[0].x < 2.0 && caret[0].h > 10.0);
    assert!(drawn_quads(&app, 1).is_empty());
}

/// The quads drawn over block `i`'s text: the selection and the caret.
fn drawn_quads(app: &DrivenApp<App>, i: usize) -> Vec<viso::ui::Rect> {
    let store = app.store();
    let marks = store
        .arena()
        .next_sibling(text_node(app, i))
        .expect("the marks over the text");
    store.drawing(marks).map_or(Vec::new(), |d| {
        d.primitives()
            .iter()
            .filter_map(|p| match p {
                viso::ui::Primitive::Quad(q) => Some(q.rect),
                _ => None,
            })
            .collect()
    })
}

#[test]
fn an_input_method_composes_in_place_and_commits() {
    let mut app = run(None, &[]);
    let h = handle();
    let first = text_node(&app, 1);
    let r = app.store().world(first);
    let press = within(app.store(), first, 1.0, r.h * 0.5);
    settle(&mut app, &[click(press)]);
    settle(&mut app, &[preedit("ni")]);
    // The composition is drawn, not yet in the document.
    assert!(h.text(app.states()).contains("\nhello world\n"));
    assert_eq!(
        h.with(app.states(), |rt| rt.preedit().map(|(t, _)| t.to_owned())),
        Some(Some("ni".to_owned()))
    );
    settle(&mut app, &[typed("你")]);
    assert!(h.text(app.states()).contains("\n你hello world\n"));
    assert_eq!(
        h.with(app.states(), |rt| rt.preedit().is_none()),
        Some(true)
    );
}

#[test]
fn the_editor_reads_as_a_text_field_holding_the_document() {
    let mut app = run(None, &[]);
    let root = handle().root(app.states()).expect("built");
    let tree = semantics(app.store(), root);
    let first = tree.lines().next().expect("a node");
    assert!(
        first.starts_with(
            "textfield \"Rich text editor\" value=\"Notes\\nhello world\\nfirst\\nsecond\\n"
        ),
        "{tree}"
    );
    // What is selected is told too.
    ACTION.with(|a| {
        *a.borrow_mut() = Some(Box::new(|ev, h| {
            h.select(ev, DocSelection::new(DocPos::new(1, 0), DocPos::new(1, 5)));
        }))
    });
    settle(&mut app, &[click((20.0, 20.0))]);
    let node = app.store().semantics(root).cloned().expect("semantics");
    assert_eq!(node.hint.as_deref(), Some("5 characters selected"));
}

#[test]
fn the_markdown_editor_reads_its_source_again_a_block_at_a_time() {
    let mut src = String::from("# Title\n\n");
    for i in 0..60 {
        src.push_str(&format!("Paragraph {i} with *some* text.\n\n"));
    }
    let mut app = run(Some(&src), &[]);
    let h = handle();
    assert_eq!(h.markdown(app.states()), src);
    let edited = src.replace("Paragraph 3 ", "Paragraph 3 **new** ");
    let to = edited.clone();
    ACTION.with(|a| {
        *a.borrow_mut() = Some(Box::new(move |ev, h| h.set_markdown(ev, &to)));
    });
    settle(&mut app, &[click((20.0, 20.0))]);
    assert!(
        h.reparsed(app.states()) <= 3,
        "{}",
        h.reparsed(app.states())
    );
    assert_eq!(h.relaid(app.states()), 1);
    assert_eq!(h.markdown(app.states()), edited);
    let block = h
        .with(app.states(), |rt| {
            let b = rt.document().block(4);
            (b.text().to_owned(), b.marks().to_vec())
        })
        .expect("built");
    assert_eq!(block.0, "Paragraph 3 new with some text.");
    assert!(block.1.contains(&MarkSpan::new(12..15, Mark::Bold)));
    // Only the blocks in view hold rows.
    let mounted = h.mounted(app.states());
    assert!(mounted > 10 && mounted < 61, "{mounted}");
    // Typing into it writes back only the block typed in.
    let text = text_node(&app, 2);
    let r = app.store().world(text);
    let press = within(app.store(), text, 1.0, r.h * 0.5);
    settle(&mut app, &[click(press), typed("X")]);
    let md = h.markdown(app.states());
    assert!(
        md.contains("\n\nXParagraph 1 with *some* text.\n\n"),
        "{md}"
    );
    // A shortcut typed turns the block into a heading.
    settle(&mut app, &[key(Key::Home), typed("#"), typed(" ")]);
    let md = h.markdown(app.states());
    assert!(
        md.contains("\n\n# XParagraph 1 with *some* text.\n\n"),
        "{md}"
    );
}

fn wheel(dy: f32) -> Vec<RawEvent> {
    vec![
        RawEvent::Scroll(RawScroll {
            window: WIN,
            x: 300.0,
            y: 300.0,
            delta_x: 0.0,
            delta_y: f64::from(dy),
            modifiers: RawModifiers::default(),
            phase: ScrollPhase::None,
        }),
        redraw(),
        redraw(),
    ]
}

/// The first block whose text is mounted and lies between `top` and
/// `bottom` in the window.
fn block_between(app: &DrivenApp<App>, len: usize, top: f32, bottom: f32) -> Option<usize> {
    (0..len).find(|&i| {
        handle().text_node(app.states(), i).is_some_and(|t| {
            let r = app.store().world(t);
            r.y >= top && r.y + r.h <= bottom
        })
    })
}

#[test]
fn a_long_document_holds_rows_for_what_it_shows_and_follows_the_caret() {
    let len = 3000;
    let mut src = String::new();
    for i in 0..len {
        src.push_str(&format!("Paragraph {i}.\n\n"));
    }
    let mut app = run(Some(&src), &[]);
    let h = handle();
    let mounted = h.mounted(app.states());
    assert!(mounted > 10 && mounted < 61, "{mounted}");
    // The caret to the document's end: its block is mounted and in view.
    let first = text_node(&app, 0);
    let r = app.store().world(first);
    let press = within(app.store(), first, 1.0, r.h * 0.5);
    let end = if viso::ui::primary_is_logo() {
        key_with(Key::Down, primary())
    } else {
        key_with(Key::End, primary())
    };
    settle(&mut app, &[click(press), end]);
    settle(&mut app, &[vec![redraw()], vec![redraw()]]);
    let head = h.selection(app.states()).expect("built").head;
    assert_eq!(head.block, len - 1);
    let last = h
        .text_node(app.states(), len - 1)
        .expect("the caret's block is mounted");
    let r = app.store().world(last);
    assert!(r.y >= 0.0 && r.y + r.h <= 600.0, "in view: {r:?}");
    settle(&mut app, &[typed("Z")]);
    assert!(h.text(app.states()).ends_with("Paragraph 2999.Z"));
    // Scrolled back up a long way, a press lands on the block under it.
    for _ in 0..20 {
        settle(&mut app, &[wheel(-2000.0)]);
    }
    let mounted = h.mounted(app.states());
    assert!(mounted < 61, "{mounted}");
    let i = block_between(&app, len, 100.0, 500.0).expect("a block in view");
    assert!(i < len - 100, "scrolled up: {i}");
    let t = text_node(&app, i);
    let r = app.store().world(t);
    let press = within(app.store(), t, 2.0, r.h * 0.5);
    settle(&mut app, &[click(press)]);
    assert_eq!(h.selection(app.states()).expect("built").head.block, i);
}

/// Runs `f` with the editor's handle at the press of the test's spot.
fn act(app: &mut DrivenApp<App>, f: impl Fn(&mut EventCx<'_>, RichTextHandle) + 'static) {
    ACTION.with(|a| *a.borrow_mut() = Some(Box::new(f)));
    settle(app, &[click((20.0, 20.0))]);
}

/// Presses block 0 at the left edge of the selection drawn over it.
fn press_selection(app: &mut DrivenApp<App>) {
    let q = drawn_quads(app, 0)[0];
    let p = within(app.store(), text_node(app, 0), q.x + 0.5, q.y + q.h * 0.5);
    settle(app, &[click(p)]);
}

#[test]
fn a_long_block_drawn_in_pieces_reads_as_one_run_of_lines() {
    const LINE: usize = 19;
    let code: String = (0..2000)
        .map(|i| format!("line {i:05} of code\n"))
        .collect();
    assert_eq!(code.len(), 2000 * LINE);
    DOC.with(|d| {
        *d.borrow_mut() = Some(Document::new(vec![
            Block::new(
                BlockKind::Code {
                    language: String::new(),
                },
                code.clone(),
            ),
            Block::paragraph("after"),
        ]))
    });
    let mut app = run(None, &[]);
    DOC.with(|d| d.borrow_mut().take());
    let h = handle();
    let store = app.store();
    let column = text_node(&app, 0);
    let mut pieces = 0;
    let mut child = store.arena().first_child(column);
    while let Some(c) = child {
        pieces += 1;
        child = store.arena().next_sibling(c);
    }
    assert!(pieces >= 5, "{pieces} pieces");
    // The first piece ends at the line break past its size: down from three
    // before its end lands on the next piece's first line, as far in.
    let joint = code[4096..].find('\n').unwrap() + 4096 + 1;
    assert_eq!(joint % LINE, 0);
    let at = |o: usize| DocSelection::caret(DocPos::new(0, o));
    let one = |o: usize| DocSelection::new(DocPos::new(0, o), DocPos::new(0, o + 1));
    act(&mut app, move |ev, h| h.select(ev, one(joint - 3)));
    press_selection(&mut app);
    assert_eq!(h.selection(app.states()), Some(at(joint - 3)));
    settle(&mut app, &[key(Key::Down)]);
    assert_eq!(h.selection(app.states()), Some(at(joint + LINE - 3)));
    settle(&mut app, &[key(Key::Up)]);
    assert_eq!(h.selection(app.states()), Some(at(joint - 3)));
    // The caret is drawn on its line, below the lines before it.
    let caret = drawn_quads(&app, 0);
    assert_eq!(caret.len(), 1, "{caret:?}");
    let line_h = caret[0].h;
    let row = (joint / LINE - 1) as f32;
    assert!(
        (caret[0].y - row * line_h).abs() < 1.0,
        "{caret:?} on row {row}"
    );
    // A selection over the joint is drawn on both its lines.
    act(&mut app, move |ev, h| {
        h.select(
            ev,
            DocSelection::new(DocPos::new(0, joint - 3), DocPos::new(0, joint + 5)),
        )
    });
    let sel = drawn_quads(&app, 0);
    assert_eq!(sel.len(), 2, "{sel:?}");
    assert!(sel[1].x.abs() < 0.5 && sel[1].y > sel[0].y, "{sel:?}");
    // Typed text lands where the caret is; taking out the joint's break
    // joins the two lines.
    act(&mut app, move |ev, h| h.select(ev, one(joint)));
    press_selection(&mut app);
    assert_eq!(h.selection(app.states()), Some(at(joint)));
    settle(&mut app, &[typed("Z"), key(Key::Left), key(Key::Backspace)]);
    let text = h.text(app.states());
    let mut want = code.clone();
    want.insert(joint, 'Z');
    want.remove(joint - 1);
    assert!(text.starts_with(&want[..want.len() - 1]), "edited");
    assert_eq!(h.selection(app.states()), Some(at(joint - 1)));
    let caret = drawn_quads(&app, 0);
    assert_eq!(caret.len(), 1, "{caret:?}");
    assert!(
        (caret[0].y - row * line_h).abs() < 1.0,
        "{caret:?} on row {row}"
    );
    assert!(caret[0].x > 50.0, "after the line's text: {caret:?}");
}
