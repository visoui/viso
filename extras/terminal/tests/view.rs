//! The terminal view over the retained tree: output fed through its handle
//! shows as one text node a visible row, colored by spans; only the rows
//! whose content changed are shaped again, a scroll moves the rest; the
//! backgrounds, the cursor and the underlines are one batch of quads; keys
//! and typed text reach `on_input` as the bytes an xterm sends; the
//! scrollback scrolls by the wheel's travel; and the view reads to an
//! assistive technology as a named text field holding the visible text.

use std::cell::RefCell;
use std::collections::HashMap;
use std::rc::Rc;

use viso::ui::{
    BindingTable, BuildCx, DispatchPhase, EffectStore, EventCx, FocusChange, ImeEvent, Key,
    KeyEvent, Modifiers, NodeId, NodeStore, Primitive, Role, SemanticProjector, StateStore,
    TextEdits, TextRequest, VirtualLists, run_structure_hooks,
};
use viso_terminal::{Palette, TerminalHandle, srgb, terminal};

enum Ev {
    Key(KeyEvent),
    Ime(ImeEvent),
    Focus(FocusChange),
}

struct Rig {
    store: NodeStore,
    states: StateStore,
    bindings: BindingTable,
    effects: EffectStore,
    lists: VirtualLists,
    root: NodeId,
    handle: TerminalHandle,
    sent: Rc<RefCell<Vec<u8>>>,
    /// What each text node was last asked to show.
    shaped: HashMap<NodeId, TextRequest>,
}

const CELL: f32 = 8.0;

impl Rig {
    fn new(cols: usize, rows: usize) -> Rig {
        let mut store = NodeStore::new();
        let mut states = StateStore::new();
        let mut bindings = BindingTable::new();
        let mut lists = VirtualLists::new();
        let mut text_edits = TextEdits::new();
        let mut projectors = SemanticProjector::new();
        let sent = Rc::new(RefCell::new(Vec::new()));
        let heard = Rc::clone(&sent);
        let (root, handle) = {
            let mut cx = BuildCx::with_reactive(
                &mut store,
                &mut states,
                &mut bindings,
                &mut lists,
                &mut text_edits,
                &mut projectors,
            );
            let handle = terminal()
                .grid(cols, rows)
                .font_size(13.0)
                .scrollback(100)
                .label("Shell")
                .on_input(move |_, bytes| heard.borrow_mut().extend_from_slice(bytes))
                .build(&mut cx);
            (cx.root().unwrap(), handle)
        };
        let mut rig = Rig {
            store,
            states,
            bindings,
            effects: EffectStore::default(),
            lists,
            root,
            handle,
            sent,
            shaped: HashMap::new(),
        };
        rig.shape();
        rig
    }

    /// Takes the text requests a pass made, as the shaper does; returns
    /// how many there were.
    fn shape(&mut self) -> usize {
        let mut out = Vec::new();
        self.store.take_text_requests(&mut out);
        let n = out.len();
        for (id, request) in out {
            self.shaped.insert(id, *request);
        }
        n
    }

    /// Runs the structure pass the writes so far ask for; returns how many
    /// text nodes it shaped.
    fn pass(&mut self) -> usize {
        let mut changed = Vec::new();
        self.states.take_pending(&mut changed);
        run_structure_hooks(
            &mut self.store,
            &mut self.states,
            &mut self.bindings,
            &mut self.effects,
            &mut self.lists,
            &changed,
        );
        self.shape()
    }

    fn feed(&mut self, bytes: &str) -> usize {
        self.handle.feed(&mut self.states, bytes.as_bytes());
        self.pass()
    }

    fn content(&self) -> NodeId {
        self.store.arena().children(self.root).nth(1).unwrap()
    }

    /// The visible rows as their text nodes draw them, top down.
    fn rows(&self) -> Vec<String> {
        let arena = self.store.arena();
        let mut rows: Vec<(f32, String)> = arena
            .children(self.content())
            .skip(1)
            .filter(|&row| !self.store.hidden(row))
            .map(|row| {
                let mut line = String::new();
                for seg in arena.children(row) {
                    let col = (self.store.translate(seg).x / CELL).round() as usize;
                    while line.chars().count() < col {
                        line.push(' ');
                    }
                    line.push_str(&self.shaped[&seg].text);
                }
                (self.store.translate(row).y, line)
            })
            .collect();
        rows.sort_by(|a, b| a.0.total_cmp(&b.0));
        rows.into_iter().map(|(_, l)| l).collect()
    }

    /// The text requests of visible row `k`.
    fn row_requests(&self, k: usize) -> Vec<TextRequest> {
        let lh = (13.0f32 * 1.25).round();
        let arena = self.store.arena();
        let row = arena
            .children(self.content())
            .skip(1)
            .find(|&r| !self.store.hidden(r) && self.store.translate(r).y == k as f32 * lh)
            .expect("a row box there");
        arena
            .children(row)
            .map(|seg| self.shaped[&seg].clone())
            .collect()
    }

    fn quads(&self) -> Vec<(f32, f32, f32, f32)> {
        let drawing = self
            .store
            .drawing(self.store.arena().first_child(self.content()).unwrap())
            .unwrap();
        let Primitive::Quads(batch) = &drawing.primitives()[0] else {
            panic!("a batch of quads")
        };
        batch
            .quads
            .iter()
            .map(|q| (q.rect.x, q.rect.y, q.rect.w, q.rect.h))
            .collect()
    }

    fn dispatch(&mut self, ev: Ev) {
        let mut handler = self
            .store
            .take_key_handler(self.root)
            .expect("a key handler");
        {
            let mut cx = match &ev {
                Ev::Key(k) => EventCx::__new_key(&mut self.states, &self.bindings, k),
                Ev::Ime(i) => EventCx::__new_ime(&mut self.states, &self.bindings, i),
                Ev::Focus(f) => EventCx::__new_focus(&mut self.states, &self.bindings, *f),
            };
            cx.__set_place(&self.store, self.root, DispatchPhase::Target, None);
            cx.__set_focused(Some(self.root));
            handler(&mut cx);
        }
        self.store.restore_key_handler(self.root, handler);
    }

    fn key(&mut self, key: Key, logical: Option<char>, modifiers: Modifiers) {
        self.dispatch(Ev::Key(KeyEvent {
            key,
            logical,
            pressed: true,
            repeat: false,
            modifiers,
        }));
    }

    fn text(&mut self, text: &str) {
        self.dispatch(Ev::Ime(ImeEvent::Commit { text: text.into() }));
    }

    fn focus(&mut self) {
        self.dispatch(Ev::Focus(FocusChange::Gained));
        self.pass();
    }

    fn sent(&self) -> Vec<u8> {
        std::mem::take(&mut *self.sent.borrow_mut())
    }
}

#[test]
fn output_shows_as_a_text_node_a_row() {
    let mut rig = Rig::new(20, 4);
    rig.feed("hello\r\n\x1b[31mred\x1b[0m and plain\r\n  indented");
    assert_eq!(rig.rows(), ["hello", "red and plain", "  indented", ""]);
    let red = rig.row_requests(1);
    assert_eq!(red.len(), 1);
    assert_eq!(red[0].spans.len(), 1, "the red word is a span of its own");
    assert_eq!(red[0].spans[0].range, 0..4, "a space keeps the span going");
    assert_eq!(
        red[0].spans[0].style.color,
        Some(Palette::default().indexed(1))
    );
    assert_eq!(red[0].color, Palette::default().foreground);
}

#[test]
fn spans_color_the_runs_and_wide_characters_keep_to_their_cells() {
    let mut store = NodeStore::new();
    let mut states = StateStore::new();
    let mut bindings = BindingTable::new();
    let mut lists = VirtualLists::new();
    let mut text_edits = TextEdits::new();
    let mut projectors = SemanticProjector::new();
    let mut cx = BuildCx::with_reactive(
        &mut store,
        &mut states,
        &mut bindings,
        &mut lists,
        &mut text_edits,
        &mut projectors,
    );
    let handle = terminal().grid(20, 2).build(&mut cx);
    let root = cx.root().unwrap();
    drop(cx);
    handle.feed(
        &mut states,
        "ab\x1b[1;38;2;255;0;0mCD\x1b[0mef \u{4e2d}\u{6587}!".as_bytes(),
    );
    let mut changed = Vec::new();
    states.take_pending(&mut changed);
    run_structure_hooks(
        &mut store,
        &mut states,
        &mut bindings,
        &mut EffectStore::default(),
        &mut lists,
        &changed,
    );
    let content = store.arena().children(root).nth(1).unwrap();
    let row = store
        .arena()
        .children(content)
        .skip(1)
        .find(|&r| store.translate(r).y == 0.0 && !store.hidden(r))
        .unwrap();
    let segs: Vec<_> = store.arena().children(row).collect();
    assert_eq!(segs.len(), 3, "a run, the wide characters, a run");
    let run = store.text_request(segs[0]).unwrap();
    assert_eq!(run.text, "abCDef");
    assert_eq!(run.spans.len(), 1);
    assert_eq!(run.spans[0].range, 2..4);
    assert_eq!(run.spans[0].style.color, Some(srgb(255, 0, 0)));
    assert_eq!(run.spans[0].style.weight, Some(viso::ui::FontWeight::BOLD));
    // Side by side, the wide characters draw as one text, each held to
    // its two cells.
    let wide = store.text_request(segs[1]).unwrap();
    assert_eq!(wide.text, "\u{4e2d}\u{6587}");
    assert_eq!(wide.spans.len(), 1);
    assert_eq!(wide.spans[0].range, 0..6);
    assert_eq!(wide.spans[0].style.cell, Some(2.0 * CELL));
    assert_eq!(store.translate(segs[1]).x, 7.0 * CELL);
    assert_eq!(store.translate(segs[2]).x, 11.0 * CELL);
}

#[test]
fn only_changed_rows_are_shaped_and_a_scroll_moves_the_rest() {
    let mut rig = Rig::new(20, 4);
    assert_eq!(rig.feed("one\r\ntwo\r\nthree\r\nfour"), 4);
    assert_eq!(rig.feed("!"), 1, "one row changed");
    assert_eq!(rig.rows(), ["one", "two", "three", "four!"]);
    // A line feed at the bottom: the rows move, the new one alone is new.
    assert_eq!(rig.feed("\r\nfive"), 1);
    assert_eq!(rig.rows(), ["two", "three", "four!", "five"]);
    assert_eq!(
        rig.feed("\x1b[2;1H\x1b[2K"),
        0,
        "a blanked row has no text to shape"
    );
    assert_eq!(rig.rows(), ["two", "", "four!", "five"]);
    assert_eq!(rig.feed(""), 0, "nothing changed, nothing shaped");
}

#[test]
fn backgrounds_and_the_cursor_are_one_batch() {
    let mut rig = Rig::new(10, 3);
    rig.feed("\x1b[41mab\x1b[42mc\x1b[0m d\x1b[44m  \x1b[0m\r\n\x1b[4mul\x1b[0m");
    let lh = (13.0f32 * 1.25).round();
    let quads = rig.quads();
    assert_eq!(
        &quads[..3],
        [
            (0.0, 0.0, 2.0 * CELL, lh),
            (2.0 * CELL, 0.0, CELL, lh),
            (5.0 * CELL, 0.0, 2.0 * CELL, lh),
        ],
        "each run of a color is one quad; the default background none"
    );
    // The underline under row 1, then the cursor (unfocused: an outline).
    assert_eq!(quads.len(), 5);
    assert_eq!(quads[3].0, 0.0);
    assert_eq!(quads[3].2, 2.0 * CELL);
    assert!(quads[3].1 > lh && quads[3].1 < 2.0 * lh);
    assert_eq!(quads[4], (2.0 * CELL, lh, CELL, lh));
    rig.feed("\x1b[?25l");
    assert_eq!(rig.quads().len(), 4, "a hidden cursor draws nothing");
}

#[test]
fn keys_and_text_reach_on_input_as_xterm_bytes() {
    let mut rig = Rig::new(20, 4);
    rig.focus();
    let none = Modifiers::default();
    rig.text("ls -l");
    rig.key(Key::Enter, None, none);
    rig.key(Key::Backspace, None, none);
    rig.key(Key::Up, None, none);
    rig.key(
        Key::C,
        Some('c'),
        Modifiers {
            control: true,
            ..none
        },
    );
    rig.key(Key::A, Some('a'), none);
    assert_eq!(
        rig.sent(),
        b"ls -l\r\x7f\x1b[A\x03",
        "a plain letter comes as text"
    );
    rig.feed("\x1b[?1h");
    rig.key(Key::Down, None, none);
    rig.key(Key::F5, None, none);
    assert_eq!(rig.sent(), b"\x1bOB\x1b[15~");
    // Replies to the program's queries go the same way.
    rig.feed("\x1b[2;3H\x1b[6n");
    assert_eq!(rig.sent(), b"\x1b[2;3R");
    rig.feed("\x1b[?1004h");
    rig.dispatch(Ev::Focus(FocusChange::Lost));
    assert_eq!(rig.sent(), b"\x1b[O");
}

#[test]
fn a_focused_block_cursor_inverts_its_character() {
    let mut rig = Rig::new(10, 2);
    rig.feed("abc\x1b[1;2H");
    rig.focus();
    let palette = Palette::default();
    let row = rig.row_requests(0);
    assert_eq!(row[0].text, "abc");
    assert_eq!(row[0].spans[0].range, 1..2);
    assert_eq!(row[0].spans[0].style.color, Some(palette.cursor_text));
    let quads = rig.quads();
    assert_eq!(
        quads.last(),
        Some(&(CELL, 0.0, CELL, (13.0f32 * 1.25).round()))
    );
}

#[test]
fn the_wheel_scrolls_the_scrollback_by_its_travel() {
    let mut rig = Rig::new(10, 3);
    for i in 0..8 {
        rig.feed(&format!("l{i}\r\n"));
    }
    assert_eq!(rig.rows(), ["l6", "l7", ""]);
    let lh = (13.0f32 * 1.25).round();
    rig.handle.scroll_lines(&mut rig.states, 2.0);
    rig.pass();
    assert_eq!(rig.rows(), ["l4", "l5", "l6"]);
    // Half a line more: the rows move by half a line, one more shows.
    rig.handle.scroll_lines(&mut rig.states, 0.5);
    rig.pass();
    assert_eq!(rig.rows(), ["l3", "l4", "l5", "l6"]);
    assert_eq!(rig.store.translate(rig.content()).y, 4.0 - lh * 0.5);
    // Output while scrolled back keeps the lines in view.
    rig.feed("l8\r\n");
    assert_eq!(rig.rows(), ["l3", "l4", "l5", "l6"]);
    assert_eq!(rig.handle.scrolled_lines(&rig.states), 3.5);
    // Typing goes back to the bottom.
    rig.text("x");
    rig.pass();
    assert_eq!(rig.rows(), ["l7", "l8", ""]);
    assert_eq!(rig.sent(), b"x");
    assert_eq!(rig.handle.scrolled_lines(&rig.states), 0.0);
    rig.handle.scroll_lines(&mut rig.states, 100.0);
    rig.pass();
    assert_eq!(rig.rows(), ["l0", "l1", "l2"], "held at the oldest line");
}

#[test]
fn it_reads_as_a_named_text_field_of_its_visible_text() {
    let mut rig = Rig::new(12, 3);
    rig.feed("$ echo hi\r\nhi\r\n$ ");
    let s = rig.store.semantics(rig.root).unwrap();
    let snapshot = format!(
        "{} {:?} {:?} hidden={}",
        s.role.label(),
        s.label,
        s.value,
        s.hidden
    );
    assert_eq!(
        snapshot,
        "textfield Some(\"Shell\") Some(\"$ echo hi\\nhi\\n$\") hidden=false"
    );
    assert_eq!(s.role, Role::TextField);
    assert!(rig.store.focusable(rig.root));
    let content = rig.store.semantics(rig.content()).unwrap();
    assert!(content.hidden, "the rows are not read twice");
    assert_eq!(rig.handle.title(&rig.states), "");
    rig.feed("\x1b]0;build\x07");
    assert_eq!(rig.handle.title(&rig.states), "build");
    assert_eq!(rig.handle.grid_size(&rig.states), Some((12, 3)));
    assert!(
        rig.store.text_entry(rig.root).is_some(),
        "it takes typed text"
    );
}

#[test]
fn resize_through_the_handle_redraws_at_the_new_size() {
    let mut rig = Rig::new(10, 3);
    rig.feed("a\r\nb\r\nc");
    rig.handle.resize(&mut rig.states, 10, 2);
    rig.pass();
    assert_eq!(rig.rows(), ["b", "c"]);
    assert_eq!(
        rig.handle.with_screen(&rig.states, |s| s.scrollback_len()),
        Some(1)
    );
}
