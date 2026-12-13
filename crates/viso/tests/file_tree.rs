//! File trees driven through the facade: a chevron opens and closes its
//! folder, a press selects (Shift grows a range, the primary modifier adds),
//! the keys walk, open, close and select, a double press or Enter activates
//! a file, a folder whose children come later asks for them, the cursor's row
//! scrolls into view, and a row scrolled away and back is still selected.
#![cfg(feature = "headless")]

use std::cell::{Cell, RefCell};
use std::time::Duration;

use viso::__test_support::{DrivenApp, drive_scripted};
use viso::platform::{
    KeyCode as Key, Modifiers as RawModifiers, PointerButtons as RawButtons,
    PointerPhase as RawPhase, RawEvent, RawKey, RawPointer, RawScroll, ScrollPhase, WindowId,
};
use viso::prelude::*;
use viso::ui::{Axis, FlexStyle, NodeId, NodeStore, Role, Sizing};
use viso::widgets::{FileTreeHandle, NodeKey, SelectMode, TreeNode, file_tree};

const STEP: Duration = Duration::from_millis(16);
const WIN: WindowId = WindowId(1);
/// The default row height; the tree sits at the origin, 300 by 200.
const ROW: f32 = 22.0;

thread_local! {
    static HEARD: RefCell<Vec<String>> = const { RefCell::new(Vec::new()) };
    static MULTI: Cell<bool> = const { Cell::new(false) };
    static BIG: Cell<bool> = const { Cell::new(false) };
}

fn heard() -> Vec<String> {
    HEARD.with(|h| std::mem::take(&mut *h.borrow_mut()))
}

fn hear(what: String) {
    HEARD.with(|h| h.borrow_mut().push(what));
}

/// `project` (open) over `src` (`main.rs`, `lib.rs`), `lazy` (its children
/// come later), `Cargo.toml` and `README.md`; big, 300 more files after.
fn roots() -> Vec<TreeNode> {
    let mut children = vec![
        TreeNode::dir(
            NodeKey(101),
            "src",
            vec![
                TreeNode::file(NodeKey(1), "main.rs"),
                TreeNode::file(NodeKey(2), "lib.rs"),
            ],
        ),
        TreeNode::unloaded(NodeKey(102), "lazy"),
        TreeNode::file(NodeKey(3), "Cargo.toml"),
        TreeNode::file(NodeKey(4), "README.md"),
    ];
    if BIG.with(Cell::get) {
        children.extend((0..300).map(|i| TreeNode::file(NodeKey(1000 + i), format!("x{i}"))));
    }
    vec![TreeNode::dir(NodeKey(100), "project", children)]
}

struct TreeApp;

impl Application for TreeApp {
    fn new(cx: &mut AppCx) -> Self {
        cx.load_font(&include_bytes!("../../text/tests/fixtures/DejaVuSans-subset.ttf")[..]);
        TreeApp
    }

    fn window_config(&self) -> viso::ui::WindowConfig {
        viso::ui::WindowConfig {
            caption: false,
            ..Default::default()
        }
    }

    fn build(&mut self, cx: &mut BuildCx<'_>) {
        let mode = if MULTI.with(Cell::get) {
            SelectMode::Multi
        } else {
            SelectMode::Single
        };
        let handle: FileTreeHandle = cx.handle();
        cx.flex(
            FlexStyle {
                size: Sizing::fill(),
                axis: Axis::Column,
                ..FlexStyle::default()
            },
            |cx| {
                file_tree(roots())
                    .open(NodeKey(100))
                    .select_mode(mode)
                    .size(Sizing::fixed(300.0, 200.0))
                    .on_select(|_, keys| hear(format!("select {:?}", keys_of(keys))))
                    .on_activate(|_, key| hear(format!("activate {}", key.0)))
                    .on_load(move |ev, key| {
                        hear(format!("load {}", key.0));
                        handle.set_children(ev, key, vec![TreeNode::file(NodeKey(50), "deep.rs")]);
                    })
                    .handle(handle)
                    .build(cx);
            },
        );
    }
}

fn keys_of(keys: &[NodeKey]) -> Vec<u64> {
    keys.iter().map(|k| k.0).collect()
}

fn redraw() -> RawEvent {
    RawEvent::RedrawRequested { window: WIN }
}

fn mouse(x: f32, y: f32, buttons: RawButtons, mods: RawModifiers, phase: RawPhase) -> RawEvent {
    RawEvent::Pointer(RawPointer::mouse(
        WIN,
        f64::from(x),
        f64::from(y),
        buttons,
        mods,
        phase,
    ))
}

fn press_with(at: (f32, f32), mods: RawModifiers) -> Vec<RawEvent> {
    vec![
        mouse(at.0, at.1, RawButtons::NONE, mods, RawPhase::Moved),
        mouse(at.0, at.1, RawButtons::PRIMARY, mods, RawPhase::Down),
        mouse(at.0, at.1, RawButtons::PRIMARY, mods, RawPhase::Up),
    ]
}

fn click_with(at: (f32, f32), mods: RawModifiers) -> Vec<RawEvent> {
    let mut out = press_with(at, mods);
    out.extend([redraw(), redraw()]);
    out
}

fn click(at: (f32, f32)) -> Vec<RawEvent> {
    click_with(at, RawModifiers::default())
}

fn double_click(at: (f32, f32)) -> Vec<RawEvent> {
    let mut out = press_with(at, RawModifiers::default());
    out.extend(press_with(at, RawModifiers::default()));
    out.extend([redraw(), redraw()]);
    out
}

fn key_with(code: Key, modifiers: RawModifiers) -> Vec<RawEvent> {
    let raw = |pressed| {
        RawEvent::Key(RawKey {
            window: WIN,
            code,
            logical: code.us_char(),
            pressed,
            repeat: false,
            modifiers,
        })
    };
    vec![raw(true), raw(false), redraw(), redraw()]
}

fn key(code: Key) -> Vec<RawEvent> {
    key_with(code, RawModifiers::default())
}

fn shift() -> RawModifiers {
    RawModifiers {
        shift: true,
        ..RawModifiers::default()
    }
}

fn primary() -> RawModifiers {
    let apple = viso::ui::primary_is_logo();
    RawModifiers {
        logo: apple,
        control: !apple,
        ..RawModifiers::default()
    }
}

fn wheel(dy: f32) -> Vec<RawEvent> {
    vec![
        RawEvent::Scroll(RawScroll {
            window: WIN,
            x: 150.0,
            y: 100.0,
            delta_x: 0.0,
            delta_y: f64::from(dy),
            modifiers: RawModifiers::default(),
            phase: ScrollPhase::None,
        }),
        redraw(),
        redraw(),
        redraw(),
    ]
}

fn run(steps: &[Vec<RawEvent>]) -> DrivenApp<TreeApp> {
    heard();
    let mut script = vec![redraw(), redraw()];
    for step in steps {
        script.extend(step.iter().cloned());
    }
    script.push(redraw());
    drive_scripted::<TreeApp>(script, STEP)
}

/// Where row `row`'s label is, unscrolled.
fn on_row(row: usize) -> (f32, f32) {
    (150.0, row as f32 * ROW + ROW / 2.0)
}

/// Where row `row`'s chevron is, at depth `depth`.
fn chevron(row: usize, depth: usize) -> (f32, f32) {
    (
        depth as f32 * 16.0 + 2.0 + 8.0,
        row as f32 * ROW + ROW / 2.0,
    )
}

/// A row the tree shows: its name, whether selected, a folder's whether
/// open, and its top on screen.
#[derive(Debug, Clone, PartialEq)]
struct Row {
    name: String,
    selected: bool,
    open: Option<bool>,
    top: f32,
}

fn find(store: &NodeStore, root: NodeId, keep: &dyn Fn(NodeId) -> bool) -> Vec<NodeId> {
    let mut out = Vec::new();
    let mut stack = vec![root];
    while let Some(id) = stack.pop() {
        if keep(id) {
            out.push(id);
        }
        let kids: Vec<NodeId> = store.arena().children(id).collect();
        stack.extend(kids.into_iter().rev());
    }
    out
}

/// The rows mounted, top to bottom.
fn rows(app: &DrivenApp<TreeApp>) -> Vec<Row> {
    let store = app.store();
    let mut out: Vec<Row> = find(store, app.root().unwrap(), &|id| {
        store
            .semantics(id)
            .is_some_and(|s| s.role == Role::TreeItem)
    })
    .into_iter()
    .map(|id| {
        let state = store.semantic_state(id).unwrap_or_default();
        Row {
            name: store
                .semantics(id)
                .and_then(|s| s.label.clone())
                .unwrap_or_default(),
            selected: state.selected == Some(true),
            open: state.expanded,
            top: store.world(id).y,
        }
    })
    .collect();
    out.sort_by(|a, b| a.top.total_cmp(&b.top));
    out
}

/// The names of the rows on screen (the tree is 200 tall).
fn shown(app: &DrivenApp<TreeApp>) -> Vec<String> {
    rows(app)
        .into_iter()
        .filter(|r| r.top >= -0.5 && r.top < 200.0)
        .map(|r| r.name)
        .collect()
}

fn selected(app: &DrivenApp<TreeApp>) -> Vec<String> {
    rows(app)
        .into_iter()
        .filter(|r| r.selected)
        .map(|r| r.name)
        .collect()
}

fn row(app: &DrivenApp<TreeApp>, name: &str) -> Row {
    rows(app)
        .into_iter()
        .find(|r| r.name == name)
        .unwrap_or_else(|| panic!("row {name} is mounted"))
}

fn reset() {
    MULTI.with(|m| m.set(false));
    BIG.with(|b| b.set(false));
}

#[test]
fn a_chevron_opens_and_closes_its_folder() {
    reset();
    let app = run(&[]);
    assert_eq!(
        shown(&app),
        ["project", "src", "lazy", "Cargo.toml", "README.md"]
    );
    assert_eq!(row(&app, "src").open, Some(false));
    let app = run(&[click(chevron(1, 1))]);
    assert_eq!(
        shown(&app),
        [
            "project",
            "src",
            "main.rs",
            "lib.rs",
            "lazy",
            "Cargo.toml",
            "README.md"
        ]
    );
    assert_eq!(row(&app, "src").open, Some(true));
    assert_eq!(
        row(&app, "main.rs").top,
        2.0 * ROW,
        "a child goes under its folder"
    );
    let app = run(&[click(chevron(1, 1)), click(chevron(1, 1))]);
    assert_eq!(
        shown(&app),
        ["project", "src", "lazy", "Cargo.toml", "README.md"]
    );
    assert!(heard().is_empty(), "a chevron selects nothing");
}

#[test]
fn a_press_selects_and_the_arrows_move_the_selection() {
    reset();
    let app = run(&[click(on_row(3))]);
    assert_eq!(selected(&app), ["Cargo.toml"]);
    assert_eq!(heard(), ["select [3]"]);
    let app = run(&[click(on_row(3)), key(Key::Down)]);
    assert_eq!(selected(&app), ["README.md"]);
    let app = run(&[click(on_row(3)), key(Key::Up), key(Key::Up)]);
    assert_eq!(selected(&app), ["src"]);
    // The primary modifier moves the cursor alone.
    let app = run(&[click(on_row(3)), key_with(Key::Up, primary())]);
    assert_eq!(selected(&app), ["Cargo.toml"]);
    let app = run(&[click(on_row(3)), key(Key::Home)]);
    assert_eq!(selected(&app), ["project"]);
}

#[test]
fn right_and_left_open_close_and_step() {
    reset();
    // On `src`: Right opens it, Right again steps in, Left steps back out,
    // Left again closes it.
    let app = run(&[click(on_row(1)), key(Key::Right)]);
    assert_eq!(row(&app, "src").open, Some(true));
    let app = run(&[click(on_row(1)), key(Key::Right), key(Key::Right)]);
    assert_eq!(selected(&app), ["main.rs"]);
    let app = run(&[
        click(on_row(1)),
        key(Key::Right),
        key(Key::Right),
        key(Key::Left),
    ]);
    assert_eq!(selected(&app), ["src"]);
    let app = run(&[click(on_row(1)), key(Key::Right), key(Key::Left)]);
    assert_eq!(row(&app, "src").open, Some(false));
    // From a file, Left goes to its folder; on the open root, it closes.
    let app = run(&[click(on_row(4)), key(Key::Left), key(Key::Left)]);
    assert_eq!(shown(&app), ["project"]);
    assert_eq!(selected(&app), ["project"]);
}

#[test]
fn a_double_press_or_enter_activates_a_file_and_opens_a_folder() {
    reset();
    let _ = run(&[double_click(on_row(4))]);
    assert!(heard().contains(&"activate 4".to_owned()));
    let _ = run(&[click(on_row(3)), key(Key::Enter)]);
    assert!(heard().contains(&"activate 3".to_owned()));
    let app = run(&[double_click(on_row(1))]);
    assert_eq!(row(&app, "src").open, Some(true));
    let app = run(&[click(on_row(1)), key(Key::Enter)]);
    assert_eq!(row(&app, "src").open, Some(true));
}

#[test]
fn a_folder_asks_for_its_children_when_it_first_opens() {
    reset();
    let app = run(&[click(chevron(2, 1))]);
    assert_eq!(heard(), ["load 102"]);
    assert_eq!(
        shown(&app),
        [
            "project",
            "src",
            "lazy",
            "deep.rs",
            "Cargo.toml",
            "README.md"
        ]
    );
    // Closed and opened again, it asks no more.
    let _ = run(&[
        click(chevron(2, 1)),
        click(chevron(2, 1)),
        click(chevron(2, 1)),
    ]);
    assert_eq!(heard(), ["load 102"]);
}

#[test]
fn a_multiple_selection_grows_with_shift_and_the_primary_modifier() {
    reset();
    MULTI.with(|m| m.set(true));
    let app = run(&[
        click(on_row(1)),
        key_with(Key::Down, shift()),
        key_with(Key::Down, shift()),
    ]);
    assert_eq!(selected(&app), ["src", "lazy", "Cargo.toml"]);
    let app = run(&[click(on_row(1)), click_with(on_row(3), shift())]);
    assert_eq!(selected(&app), ["src", "lazy", "Cargo.toml"]);
    let app = run(&[click(on_row(1)), click_with(on_row(4), primary())]);
    assert_eq!(selected(&app), ["src", "README.md"]);
    let app = run(&[click(on_row(1)), key_with(Key::A, primary())]);
    assert_eq!(selected(&app).len(), 5);
    reset();
}

#[test]
fn a_letter_goes_to_the_next_name_it_starts() {
    reset();
    let app = run(&[click(on_row(0)), key(Key::R)]);
    assert_eq!(selected(&app), ["README.md"]);
    let app = run(&[click(on_row(0)), key(Key::L)]);
    assert_eq!(selected(&app), ["lazy"]);
}

#[test]
fn the_cursor_s_row_scrolls_into_view_and_keeps_its_selection() {
    reset();
    BIG.with(|b| b.set(true));
    let app = run(&[click(on_row(0)), key(Key::End)]);
    let last = row(&app, "x299");
    assert!(last.selected);
    assert!(
        last.top >= 0.0 && last.top + ROW <= 200.0 + 0.5,
        "the last row shows whole: {last:?}"
    );
    // Scrolled away and back, a selected row is still selected.
    let app = run(&[click(on_row(3)), wheel(2000.0)]);
    assert!(
        !shown(&app).contains(&"Cargo.toml".to_owned()),
        "scrolled away"
    );
    let app = run(&[click(on_row(3)), wheel(2000.0), wheel(-4000.0)]);
    assert!(row(&app, "Cargo.toml").selected);
    reset();
}
