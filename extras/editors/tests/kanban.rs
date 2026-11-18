//! A kanban board driven through the facade: a mouse carries a card onto
//! another to land in the gap before it, or onto a column to land at its
//! end; Alt with the arrows moves the focused card along its column and into
//! the next, keeping the focus, and each move is told and announced; its
//! handle adds and removes cards; its semantics are lists of list items and
//! a live region.

mod common;

use std::cell::{Cell, RefCell};

use common::*;
use viso::__test_support::{DrivenApp, drive_scripted};
use viso::platform::{
    KeyCode as Key, PointerButtons as RawButtons, PointerPhase as RawPhase, RawEvent,
};
use viso::prelude::*;
use viso::ui::{
    BoxStyle, FlexStyle, Inset, LeafStyle, NodeId, NodeStore, PointerButtons, Role, Sizing,
};
use viso_editors::{CardId, KanbanHandle, kanban};

/// What a click on the test's spot runs.
type Action = Box<dyn Fn(&mut EventCx<'_>, KanbanHandle)>;

thread_local! {
    static MOVES: RefCell<Vec<(CardId, usize, usize, usize)>> = const { RefCell::new(Vec::new()) };
    static HANDLE: Cell<Option<KanbanHandle>> = const { Cell::new(None) };
    static ACTION: RefCell<Option<Action>> = const { RefCell::new(None) };
}

fn moves() -> Vec<(CardId, usize, usize, usize)> {
    MOVES.with(|h| std::mem::take(&mut *h.borrow_mut()))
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
            size: (900.0, 600.0),
            ..Default::default()
        }
    }

    fn build(&mut self, cx: &mut BuildCx<'_>) {
        cx.flex(
            FlexStyle {
                axis: viso::ui::Axis::Column,
                size: Sizing::fill(),
                padding: Inset::all(20.0),
                gap: 10.0,
                ..FlexStyle::default()
            },
            |cx| {
                let h = kanban("Sprint")
                    .column("To do", [1, 2, 3])
                    .column("Doing", [4])
                    .column("Done", [])
                    .card(|cx, _| {
                        cx.leaf(LeafStyle {
                            size: Sizing::fixed(200.0, 36.0),
                            style: BoxStyle::NONE,
                        });
                    })
                    .on_move(|_, card, from, to, at| {
                        MOVES.with(|m| m.borrow_mut().push((card, from, to, at)))
                    })
                    .build(cx);
                HANDLE.with(|c| c.set(Some(h)));
                // A spot a test clicks to run what it set.
                let spot = cx.leaf(LeafStyle {
                    size: Sizing::fixed(40.0, 40.0),
                    style: BoxStyle::NONE,
                });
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

fn run(steps: &[Vec<RawEvent>]) -> DrivenApp<App> {
    moves();
    let mut script = vec![redraw(), redraw()];
    for step in steps {
        script.extend(step.iter().cloned());
        script.extend(std::iter::repeat_n(redraw(), 30));
    }
    drive_scripted::<App>(script, STEP)
}

fn handle() -> KanbanHandle {
    HANDLE.with(|c| c.get()).unwrap()
}

/// The node named `label` in role `role` under `root`.
fn named(store: &NodeStore, root: NodeId, role: Role, label: &str) -> NodeId {
    let tree = store.derive_semantics(root);
    tree.nodes
        .iter()
        .find(|n| n.role == role && n.label.as_deref() == Some(label))
        .unwrap_or_else(|| panic!("no {role:?} {label:?}"))
        .id
}

fn card(app: &DrivenApp<App>, id: CardId) -> NodeId {
    named(
        app.store(),
        app.root().unwrap(),
        Role::ListItem,
        &format!("Card {id}"),
    )
}

/// A press at `from` carried to `to` in ten steps, then let go.
fn carry(from: (f32, f32), to: (f32, f32)) -> Vec<RawEvent> {
    let mut out = vec![
        mouse(from, RawButtons::NONE, RawPhase::Moved),
        mouse(from, RawButtons::PRIMARY, RawPhase::Down),
        redraw(),
    ];
    for k in 1..=10 {
        let t = k as f32 / 10.0;
        let at = (from.0 + (to.0 - from.0) * t, from.1 + (to.1 - from.1) * t);
        out.push(mouse(at, RawButtons::PRIMARY, RawPhase::Moved));
        out.push(redraw());
    }
    out.push(mouse(to, RawButtons::PRIMARY, RawPhase::Up));
    out.push(redraw());
    out
}

#[test]
fn a_card_carried_onto_another_lands_in_the_gap_before_it() {
    let app = run(&[]);
    let (one, three) = (card(&app, 1), card(&app, 3));
    let from = at(app.store(), one, 0.5, 0.5);
    let to = at(app.store(), three, 0.5, 0.4);
    let app = run(&[carry(from, to)]);
    assert_eq!(
        handle().columns(app.states()),
        [vec![2, 1, 3], vec![4], vec![]]
    );
    assert_eq!(moves(), [(1, 0, 0, 1)]);
    let (one, two) = (card(&app, 1), card(&app, 2));
    assert!(
        app.store().world(two).y < app.store().world(one).y,
        "the nodes moved too"
    );
}

#[test]
fn a_card_carried_onto_a_column_lands_at_its_end() {
    let app = run(&[]);
    let done = named(app.store(), app.root().unwrap(), Role::List, "Done");
    let from = at(app.store(), card(&app, 2), 0.5, 0.5);
    let to = at(app.store(), done, 0.5, 0.5);
    let app = run(&[carry(from, (to.0, to.1 + 100.0))]);
    assert_eq!(
        handle().columns(app.states()),
        [vec![1, 3], vec![4], vec![2]]
    );
    assert_eq!(moves(), [(2, 0, 2, 0)]);
    assert_eq!(handle().find(app.states(), 2), Some((2, 0)));
}

#[test]
fn alt_and_the_arrows_move_the_focused_card_and_announce_it() {
    let app = run(&[
        key(Key::Tab),
        key_with(Key::Down, alt()),
        key_with(Key::Right, alt()),
        key_with(Key::Up, alt()),
    ]);
    assert_eq!(
        handle().columns(app.states()),
        [vec![2, 3], vec![1, 4], vec![]]
    );
    assert_eq!(moves(), [(1, 0, 0, 1), (1, 0, 1, 1), (1, 1, 1, 0)]);
    let one = card(&app, 1);
    assert_eq!(app.store().focused(), Some(one), "the card keeps the focus");
    let status = named(
        app.store(),
        app.root().unwrap(),
        Role::Status,
        "Card 1 moved to Doing, position 1 of 2",
    );
    assert_eq!(
        app.store().semantics(status).unwrap().live,
        viso::ui::LiveRegion::Polite
    );
    let state = app.store().semantic_state(one).unwrap();
    assert_eq!(state.position, Some((1, 2)));
}

#[test]
fn its_handle_adds_and_removes_cards() {
    ACTION.with(|a| {
        *a.borrow_mut() = Some(Box::new(|ev, h| {
            h.add_card(ev, 9, 2, 0);
            h.remove_card(ev, 3);
            h.move_card(ev, 4, 0, 0);
        }))
    });
    let app = run(&[]);
    let board = app
        .store()
        .arena()
        .first_child(app.root().unwrap())
        .unwrap();
    let spot = app.store().arena().next_sibling(board).unwrap();
    let app = run(&[click(at(app.store(), spot, 0.5, 0.5))]);
    ACTION.with(|a| a.borrow_mut().take());
    assert_eq!(
        handle().columns(app.states()),
        [vec![4, 1, 2], vec![], vec![9]]
    );
    assert!(moves().is_empty(), "a move from code is not a user's");
    let nine = card(&app, 9);
    let done = named(app.store(), app.root().unwrap(), Role::List, "Done");
    assert_eq!(app.store().parent(nine), Some(done));
    let tree = app.store().derive_semantics(app.root().unwrap());
    assert!(
        !tree
            .nodes
            .iter()
            .any(|n| n.label.as_deref() == Some("Card 3"))
    );
}

#[test]
fn a_board_is_lists_of_cards_and_a_live_region() {
    let app = run(&[]);
    let board = app
        .store()
        .arena()
        .first_child(app.root().unwrap())
        .unwrap();
    let text = semantics(app.store(), board);
    let expect = [
        "group \"Sprint\"",
        "  group",
        "    group",
        "      label \"To do\"",
        "      group",
        "        group",
        "          list \"To do\"",
        "            listitem \"Card 1\" 1/3",
        "            listitem \"Card 2\" 2/3",
        "            listitem \"Card 3\" 3/3",
    ];
    for (line, want) in text.lines().zip(expect) {
        assert_eq!(line, want, "{text}");
    }
    assert!(text.contains("list \"Done\""), "{text}");
    assert!(text.trim_end().ends_with("status live=polite"), "{text}");
}
