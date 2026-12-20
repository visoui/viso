//! The [`Kanban`] board — columns of cards carried between columns and
//! along them.
//!
//! Each column is a titled list that scrolls down; its cards are built by
//! the application's [`card`](Kanban::card) builder from their ids, each id
//! naming one card for as long as the board shows it. A card is carried by
//! drag and drop: a mouse drags it past the slop, a finger holds it a long
//! press, and its preview follows the pointer. Over another card a bar marks
//! the gap before it, where the card lands let go there; over a column away
//! from its cards the column lights, and the card lands at its end. The
//! board's own cards are all it takes.
//!
//! To the keyboard each card is a Tab stop: Alt or Control with Up and Down
//! moves the focused card along its column, with Left and Right into the
//! column beside, at the same place or its end; the card keeps the focus
//! and its column scrolls to show it. Space or Enter lifts it as a drag and
//! drop does, Tab and the arrows then step it over the places it may land,
//! Space or Enter drops it and Escape puts it back.
//!
//! Each move fires [`on_move`](Kanban::on_move) with the card, the column
//! it left, the column it came to and its place there, and is announced.
//! [`KanbanHandle`] moves, adds and removes cards from code.
//!
//! Semantics: a group named by its label holding each column's list, named
//! by its title, of list items named by [`card_label`](Kanban::card_label),
//! each telling its place in its column; and a polite live region saying
//! each move.
//!
//! Invalidation: a move relinks the card's node from one list to the other
//! (`MEASURE` and `LAYOUT` of the two lists), nothing rebuilt; the carried
//! preview marks only transforms.
//!
//! ```
//! use viso_editors::kanban;
//! use viso_ui::{BindingTable, BuildCx, Component, NodeStore, SemanticProjector, StateStore, TextEdits, VirtualLists};
//! use viso_widgets::label;
//!
//! let mut store = NodeStore::new();
//! let mut states = StateStore::new();
//! let mut bindings = BindingTable::new();
//! let mut lists = VirtualLists::new();
//! let mut text_edits = TextEdits::new();
//! let mut projectors = SemanticProjector::new();
//! let mut cx = BuildCx::with_reactive(&mut store, &mut states, &mut bindings, &mut lists, &mut text_edits, &mut projectors);
//! let board = kanban("Sprint")
//!     .column("To do", [1, 2])
//!     .column("Done", [3])
//!     .card(|cx, id| label(format!("Task {id}")).build(cx))
//!     .card_label(|id| format!("Task {id}"))
//!     .on_move(|_ev, card, from, to, index| {
//!         let _ = (card, from, to, index);
//!     })
//!     .build(&mut cx);
//! assert_eq!(board.columns(&cx), vec![vec![1, 2], vec![3]]);
//! ```

use std::cell::RefCell;
use std::rc::Rc;

use viso_ui::{
    Align, Axis, BoxStyle, BuildCx, Component, Controls, CursorIcon, DirtyClass, DragAccept,
    DragData, DragKind, DropOperation, DropPhase, DropTarget, EventCx, FlexStyle, Inset, Key,
    LeafStyle, Length, LiveRegion, NodeId, NodeStore, Rgba, Role, ScrollStyle, SemanticState,
    Semantics, Shadow, Sizing, StackStyle, StateId, StateValue, StateWriter, StructureCx, Vec2,
};
use viso_widgets::label;

use crate::canvas::{Callback, callback, raise};

/// A card's id: names one card for as long as the board shows it.
pub type CardId = u64;

/// What a drag carries from a board's card.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct Carried {
    /// The board it came from.
    board: u64,
    card: CardId,
}

/// How a [`Kanban`] board looks.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct KanbanStyle {
    /// Each column's width.
    pub column_width: f32,
    /// Each column's height; its cards scroll within it.
    pub column_height: Length,
    /// The room between columns.
    pub gap: f32,
    /// The room between cards.
    pub card_gap: f32,
    /// A column's box.
    pub column: BoxStyle,
    /// A card's box.
    pub card: BoxStyle,
    /// The room inside a card round its content.
    pub card_padding: f32,
    /// The size and colour of a column's title.
    pub title_size: f32,
    pub title_color: Rgba,
    /// The bar marking where a carried card lands, and the light of a column
    /// it lands at the end of.
    pub marker: Rgba,
    pub highlight: Rgba,
    /// How opaque a carried card's preview is, and the shadow it casts.
    pub preview_opacity: f32,
    pub preview_shadow: Option<Shadow>,
}

impl Default for KanbanStyle {
    fn default() -> Self {
        use viso_ui::ColorToken;
        KanbanStyle {
            column_width: 240.0,
            column_height: Length::Fixed(420.0),
            gap: 12.0,
            card_gap: 8.0,
            column: BoxStyle::solid(ColorToken::Surface.rgba()).with_radius(8.0),
            card: BoxStyle {
                border: viso_ui::Border {
                    width: 1.0,
                    color: ColorToken::Outline.alpha(0.5),
                },
                ..BoxStyle::solid(ColorToken::Background.rgba()).with_radius(6.0)
            },
            card_padding: 10.0,
            title_size: 14.0,
            title_color: ColorToken::Foreground.rgba(),
            marker: ColorToken::Accent.rgba(),
            highlight: ColorToken::Accent.alpha(0.12),
            preview_opacity: 0.9,
            preview_shadow: Some(Shadow {
                color: Rgba::new(0.0, 0.0, 0.0, 0.25),
                offset: Vec2::new(0.0, 6.0),
                blur: 18.0,
                spread: 0.0,
                inset: false,
            }),
        }
    }
}

/// What runs with each card a user moves.
type OnMove = Callback<dyn FnMut(&mut EventCx<'_>, CardId, usize, usize, usize)>;
/// What builds a card's content from its id.
type CardBuilder = Rc<dyn Fn(&mut BuildCx<'_>, CardId)>;
/// What names a card from its id.
type CardLabel = Rc<dyn Fn(CardId) -> String>;
/// What a move says: the card's name, the column's title, its place there
/// counted from one, and the column's count.
type Announce = Rc<dyn Fn(&str, &str, usize, usize) -> String>;

/// Columns of cards carried between columns and along them. Construct one
/// with [`kanban`].
pub struct Kanban {
    label: String,
    columns: Vec<(String, Vec<CardId>)>,
    content: Option<CardBuilder>,
    card_label: CardLabel,
    announce: Announce,
    style: KanbanStyle,
    on_move: OnMove,
    handle: Option<KanbanHandle>,
}

/// A board named `label` with no columns.
pub fn kanban(label: impl Into<String>) -> Kanban {
    Kanban {
        label: label.into(),
        columns: Vec::new(),
        content: None,
        card_label: Rc::new(|id| format!("Card {id}")),
        announce: Rc::new(|card, column, at, count| {
            format!("{card} moved to {column}, position {at} of {count}")
        }),
        style: KanbanStyle::default(),
        on_move: callback(),
        handle: None,
    }
}

impl Kanban {
    /// Add a column titled `title` holding `cards`, top first. An id the
    /// board already shows is left out.
    pub fn column(
        mut self,
        title: impl Into<String>,
        cards: impl IntoIterator<Item = CardId>,
    ) -> Self {
        let mut ids: Vec<CardId> = Vec::new();
        for id in cards {
            let known = ids.contains(&id) || self.columns.iter().any(|(_, c)| c.contains(&id));
            if !known {
                ids.push(id);
            }
        }
        self.columns.push((title.into(), ids));
        self
    }

    /// Build each card's content with `content`, from its id; it runs again
    /// for the preview a drag carries.
    pub fn card(mut self, content: impl Fn(&mut BuildCx<'_>, CardId) + 'static) -> Self {
        self.content = Some(Rc::new(content));
        self
    }

    /// Name each card to assistive technology, and in what a move says
    /// (default "Card {id}").
    pub fn card_label(mut self, name: impl Fn(CardId) -> String + 'static) -> Self {
        self.card_label = Rc::new(name);
        self
    }

    /// Say a move with `say`, given the card's name, the column's title,
    /// its place there counted from one and the column's count (default
    /// "{card} moved to {column}, position {at} of {count}").
    pub fn announce(mut self, say: impl Fn(&str, &str, usize, usize) -> String + 'static) -> Self {
        self.announce = Rc::new(say);
        self
    }

    /// Run `handler` with each card moved by the pointer or the keyboard:
    /// the card, the column it left, the one it came to and its place there.
    pub fn on_move(
        self,
        handler: impl FnMut(&mut EventCx<'_>, CardId, usize, usize, usize) + 'static,
    ) -> Self {
        *self.on_move.borrow_mut() = Some(Box::new(handler));
        self
    }

    /// Replace the whole [`KanbanStyle`].
    pub fn style(mut self, style: KanbanStyle) -> Self {
        self.style = style;
        self
    }

    /// Bind `handle`, minted with [`BuildCx::handle`] before the board is
    /// built, so closures declared earlier can drive it.
    pub fn handle(mut self, handle: KanbanHandle) -> Self {
        self.handle = Some(handle);
        self
    }

    /// Build the board into `cx` and return its handle.
    pub fn build(mut self, cx: &mut BuildCx<'_>) -> KanbanHandle {
        let handle = *self.handle.get_or_insert_with(|| cx.handle());
        Component::build(&self, cx);
        handle
    }
}

/// A built column.
#[derive(Debug)]
struct Column {
    title: String,
    cards: Vec<CardId>,
    /// The list its cards' nodes lie in.
    list: NodeId,
    /// The light under its cards.
    highlight: NodeId,
}

/// A built card's nodes.
#[derive(Debug, Clone, Copy)]
struct CardNodes {
    id: CardId,
    /// The card, a child of its column's list: what the pointer and the
    /// keyboard carry, the focus rests on and a carried card drops on.
    node: NodeId,
    /// The bar marking the gap before it.
    marker: NodeId,
}

/// A change the next flush makes to the tree.
#[derive(Debug, Clone, Copy)]
enum Pending {
    /// Put the card's node where the model has it.
    Relink(CardId),
    /// Build the card's nodes, where the model has it.
    Add(CardId),
    /// Free the card's nodes.
    Remove(CardId),
}

#[derive(Debug, Default)]
struct Board {
    columns: Vec<Column>,
    cards: Vec<CardNodes>,
    pending: Vec<Pending>,
    /// What the live region says next.
    say: Option<String>,
    status: Option<NodeId>,
}

impl Board {
    /// The column and place of `card`.
    fn find(&self, card: CardId) -> Option<(usize, usize)> {
        self.columns
            .iter()
            .enumerate()
            .find_map(|(c, col)| col.cards.iter().position(|&id| id == card).map(|i| (c, i)))
    }

    fn nodes(&self, card: CardId) -> Option<CardNodes> {
        self.cards.iter().find(|n| n.id == card).copied()
    }
}

/// What a built board's handlers and its handle share.
struct Parts {
    board: u64,
    model: RefCell<Board>,
    /// The cell raised to apply what is pending.
    flush: StateId,
    content: Option<CardBuilder>,
    card_label: CardLabel,
    announce: Announce,
    style: KanbanStyle,
    on_move: OnMove,
}

impl Parts {
    fn carried<'a>(&self, data: &'a DragData) -> Option<&'a Carried> {
        data.get::<Carried>().filter(|c| c.board == self.board)
    }

    /// Moves `card` to place `index` of column `to` (held to it), queueing
    /// the relink and what the live region says; returns where it was, or
    /// `None` when it stays.
    fn move_card(
        &self,
        w: &mut dyn StateWriter,
        card: CardId,
        to: usize,
        index: usize,
    ) -> Option<(usize, usize)> {
        let mut m = self.model.borrow_mut();
        let (from, at) = m.find(card)?;
        if to >= m.columns.len() {
            return None;
        }
        let len = m.columns[to].cards.len() - usize::from(from == to);
        let index = index.min(len);
        if (from, at) == (to, index) {
            return None;
        }
        m.columns[from].cards.remove(at);
        m.columns[to].cards.insert(index, card);
        m.pending.push(Pending::Relink(card));
        let count = m.columns[to].cards.len();
        let said = (self.announce)(
            &(self.card_label)(card),
            &m.columns[to].title,
            index + 1,
            count,
        );
        m.say = Some(said);
        drop(m);
        raise(w, self.flush);
        Some((from, at))
    }

    /// Moves `card` as a user asked, telling `on_move`.
    fn user_move(&self, ev: &mut EventCx<'_>, card: CardId, to: usize, index: usize) -> bool {
        let Some((from, _)) = self.move_card(ev, card, to, index) else {
            return false;
        };
        let at = self.model.borrow().find(card).map_or(index, |(_, i)| i);
        if let Some(f) = self.on_move.borrow_mut().as_mut() {
            f(ev, card, from, to, at);
        }
        true
    }

    /// Moves `card` into the gap before `before`.
    fn drop_before(&self, ev: &mut EventCx<'_>, card: CardId, before: CardId) {
        let found = {
            let m = self.model.borrow();
            (m.find(card), m.find(before))
        };
        let (Some((from, at)), Some((to, there))) = found else {
            return;
        };
        let index = if from == to && at < there {
            there - 1
        } else {
            there
        };
        self.user_move(ev, card, to, index);
    }

    /// What a card's drop target hears.
    fn card_drop(&self, ev: &mut EventCx<'_>, nodes: CardNodes) {
        let Some(drop) = ev.drop_event().cloned() else {
            return;
        };
        let Some(&carried) = self.carried(&drop.data) else {
            return;
        };
        match drop.phase {
            DropPhase::Enter => ev.set_hidden(nodes.marker, carried.card == nodes.id),
            DropPhase::Leave => ev.set_hidden(nodes.marker, true),
            DropPhase::Drop => {
                ev.set_hidden(nodes.marker, true);
                if carried.card != nodes.id {
                    self.drop_before(ev, carried.card, nodes.id);
                }
            }
        }
    }

    /// What a column's drop target hears: a card let go over it lands at
    /// its end.
    fn column_drop(&self, ev: &mut EventCx<'_>, column: usize) {
        let Some(drop) = ev.drop_event().cloned() else {
            return;
        };
        let Some(&carried) = self.carried(&drop.data) else {
            return;
        };
        let Some(highlight) = self.model.borrow().columns.get(column).map(|c| c.highlight) else {
            return;
        };
        match drop.phase {
            DropPhase::Enter => ev.set_hidden(highlight, false),
            DropPhase::Leave => ev.set_hidden(highlight, true),
            DropPhase::Drop => {
                ev.set_hidden(highlight, true);
                self.user_move(ev, carried.card, column, usize::MAX);
            }
        }
    }

    /// What a focused card's keys ask: Alt or Control with an arrow moves
    /// it.
    fn card_key(&self, ev: &mut EventCx<'_>, card: CardId) {
        let Some(k) = ev.key().copied().filter(|k| k.pressed) else {
            return;
        };
        let m = k.modifiers;
        if !(m.alt || m.control) || m.logo {
            return;
        }
        let Some((column, at)) = self.model.borrow().find(card) else {
            return;
        };
        let columns = self.model.borrow().columns.len();
        let (to, index) = match k.key {
            Key::Up if at > 0 => (column, at - 1),
            Key::Down => (column, at + 1),
            Key::Left if column > 0 => (column - 1, at),
            Key::Right if column + 1 < columns => (column + 1, at),
            Key::Up | Key::Left | Key::Right => {
                ev.stop_propagation();
                return;
            }
            _ => return,
        };
        ev.stop_propagation();
        if self.user_move(ev, card, to, index)
            && let Some(nodes) = self.model.borrow().nodes(card)
        {
            ev.request_focus(nodes.node);
            ev.scroll_into_view(nodes.node);
        }
    }

    /// Makes the tree what the model says.
    fn apply(self: &Rc<Self>, s: &mut StructureCx<'_>) {
        let pending = std::mem::take(&mut self.model.borrow_mut().pending);
        if pending.is_empty() {
            return;
        }
        let mut scratch = Vec::new();
        for op in pending {
            match op {
                Pending::Add(card) => {
                    let Some((column, _)) = self.model.borrow().find(card) else {
                        continue;
                    };
                    let list = self.model.borrow().columns[column].list;
                    let nodes = {
                        let mut cx = BuildCx::with_parent(s.store, s.states, s.bindings, list);
                        build_card(&mut cx, self, card)
                    };
                    self.model.borrow_mut().cards.push(nodes);
                    s.store.mark_dirty(
                        list,
                        DirtyClass::MEASURE | DirtyClass::LAYOUT | DirtyClass::PAINT,
                    );
                    self.relink(s.store, card);
                }
                Pending::Relink(card) => self.relink(s.store, card),
                Pending::Remove(card) => {
                    let mut m = self.model.borrow_mut();
                    if let Some(i) = m.cards.iter().position(|n| n.id == card) {
                        let nodes = m.cards.swap_remove(i);
                        s.store.free_tree(nodes.node, s.effects, &mut scratch);
                    }
                }
            }
        }
        let mut m = self.model.borrow_mut();
        // Each card's node found once, not by a walk of them all per card.
        let node: std::collections::HashMap<CardId, NodeId> =
            m.cards.iter().map(|n| (n.id, n.node)).collect();
        for col in &m.columns {
            let count = col.cards.len() as u32;
            for (i, card) in col.cards.iter().enumerate() {
                if let Some(&node) = node.get(card) {
                    let state = SemanticState::default().with_position(i as u32 + 1, count);
                    s.store.set_semantic_state(node, state);
                }
            }
        }
        if let (Some(said), Some(status)) = (m.say.take(), m.status) {
            let semantics = Semantics::role(Role::Status)
                .with_live(LiveRegion::Polite)
                .with_label(said);
            s.store.set_semantics(status, semantics);
        }
    }

    /// Links `card`'s node into its column's list before the card after it.
    fn relink(&self, store: &mut NodeStore, card: CardId) {
        let m = self.model.borrow();
        let (Some((column, at)), Some(nodes)) = (m.find(card), m.nodes(card)) else {
            return;
        };
        let col = &m.columns[column];
        let before = col
            .cards
            .get(at + 1)
            .and_then(|&next| m.nodes(next))
            .map(|n| n.node);
        let changed = DirtyClass::MEASURE | DirtyClass::LAYOUT | DirtyClass::PAINT;
        if let Some(old) = store.parent(nodes.node) {
            store.arena_detach(nodes.node);
            store.mark_dirty(old, changed);
        }
        store.arena_insert_before(col.list, nodes.node, before);
        store.set_hidden(nodes.marker, true);
    }
}

/// Builds card `card` into `cx`, under the list it lies in: one node the
/// pointer and the keyboard carry, the focus rests on and a carried card is
/// dropped on, holding the content, the preview a drag lifts and the bar
/// marking the gap before it.
fn build_card(cx: &mut BuildCx<'_>, parts: &Rc<Parts>, card: CardId) -> CardNodes {
    let st = parts.style;
    let content = parts.content.clone();
    let body = |cx: &mut BuildCx<'_>| {
        cx.flex(
            FlexStyle {
                axis: Axis::Column,
                padding: Inset::all(st.card_padding),
                align: Align::Stretch,
                size: Sizing {
                    width: Length::fill(),
                    height: Length::Fit,
                },
                style: st.card,
                ..FlexStyle::default()
            },
            |cx| {
                if let Some(content) = &content {
                    content(cx, card);
                }
            },
        )
    };
    let mut lifted = None;
    let mut marker = None;
    let node = cx.stack(
        StackStyle {
            size: Sizing {
                width: Length::fill(),
                height: Length::Fit,
            },
            ..StackStyle::default()
        },
        |cx| {
            body(cx);
            let layer = cx.stack(
                StackStyle {
                    size: Sizing::fill(),
                    ..StackStyle::default()
                },
                |cx| {
                    let lift = body(cx);
                    if let Some(shadow) = st.preview_shadow {
                        cx.shadow(lift, shadow);
                    }
                },
            );
            cx.opacity(layer, st.preview_opacity);
            lifted = Some(layer);
            let bar = cx.leaf(LeafStyle {
                size: Sizing {
                    width: Length::fill(),
                    height: Length::Fixed(3.0),
                },
                style: BoxStyle::solid(st.marker).with_radius(1.5),
            });
            cx.set_hidden(bar, true);
            marker = Some(bar);
        },
    );
    let marker = marker.expect("built");
    let lift = -(st.card_gap * 0.5 + 1.5);
    cx.structure(|s| s.store.set_translate(marker.id(), Vec2::new(0.0, lift)));
    cx.drag_source(
        node,
        DragData::value(Carried {
            board: parts.board,
            card,
        }),
    );
    if let Some(layer) = lifted {
        cx.drag_preview(node, layer);
    }
    cx.drop_target(
        node,
        DropTarget {
            accepts: vec![DragAccept::Value(DragKind::of::<Carried>())],
            operation: DropOperation::Move,
        },
    );
    cx.focusable(node, true);
    cx.cursor(node, CursorIcon::Grab);
    cx.semantics(
        node,
        Semantics::role(Role::ListItem)
            .with_label((parts.card_label)(card))
            .with_merged(true),
    );
    let nodes = CardNodes {
        id: card,
        node: node.id(),
        marker: marker.id(),
    };
    let p = Rc::clone(parts);
    cx.on_key(node, move |ev| {
        if ev.drop_event().is_some() {
            p.card_drop(ev, nodes);
        } else {
            p.card_key(ev, card);
        }
    });
    nodes
}

impl Component for Kanban {
    fn build(&self, cx: &mut BuildCx<'_>) {
        let st = self.style;
        let flush = cx.state(StateValue::Int(0));
        // The board's own state cell names it: no other live board holds it.
        let board = (u64::from(flush.generation()) << 32) | u64::from(flush.index());
        let parts = Rc::new(Parts {
            board,
            model: RefCell::new(Board::default()),
            flush,
            content: self.content.clone(),
            card_label: Rc::clone(&self.card_label),
            announce: Rc::clone(&self.announce),
            style: st,
            on_move: Rc::clone(&self.on_move),
        });
        let root = cx.stack(
            StackStyle {
                size: Sizing {
                    width: Length::Fit,
                    height: Length::Fit,
                },
                ..StackStyle::default()
            },
            |cx| {
                cx.flex(
                    FlexStyle {
                        axis: Axis::Row,
                        gap: st.gap,
                        size: Sizing {
                            width: Length::Fit,
                            height: Length::Fit,
                        },
                        ..FlexStyle::default()
                    },
                    |cx| {
                        for (c, (title, cards)) in self.columns.iter().enumerate() {
                            build_column(cx, &parts, c, title, cards);
                        }
                    },
                );
                let status = cx.leaf(LeafStyle {
                    size: Sizing::fixed(1.0, 1.0),
                    style: BoxStyle::NONE,
                });
                cx.semantics(
                    status,
                    Semantics::role(Role::Status).with_live(LiveRegion::Polite),
                );
                parts.model.borrow_mut().status = Some(status.id());
            },
        );
        cx.semantics(
            root,
            Semantics::role(Role::Group).with_label(self.label.clone()),
        );
        let weak = Rc::downgrade(&parts);
        cx.structure(move |s| {
            s.store.add_structure_hook(root.id(), [flush], move |s, _| {
                if let Some(parts) = weak.upgrade() {
                    parts.apply(s);
                }
            });
        });
        if let Some(handle) = self.handle {
            cx.bind_control(handle.0, root.id(), parts);
        }
    }
}

/// Builds column `c` titled `title` holding `cards`.
fn build_column(cx: &mut BuildCx<'_>, parts: &Rc<Parts>, c: usize, title: &str, cards: &[CardId]) {
    let st = parts.style;
    let mut list = None;
    let mut highlight = None;
    let mut zone = None;
    cx.flex(
        FlexStyle {
            axis: Axis::Column,
            gap: 8.0,
            padding: Inset::all(8.0),
            align: Align::Stretch,
            size: Sizing {
                width: Length::Fixed(st.column_width),
                height: st.column_height,
            },
            style: st.column,
            ..FlexStyle::default()
        },
        |cx| {
            label(title.to_owned())
                .font_size(st.title_size)
                .color(st.title_color)
                .build(cx);
            let z = cx.stack(
                StackStyle {
                    size: Sizing::fill(),
                    ..StackStyle::default()
                },
                |cx| {
                    let light = cx.leaf(LeafStyle {
                        size: Sizing::fill(),
                        style: BoxStyle::solid(st.highlight).with_radius(6.0),
                    });
                    cx.set_hidden(light, true);
                    highlight = Some(light.id());
                    cx.scroll(
                        ScrollStyle {
                            axis: Axis::Column,
                            size: Sizing::fill(),
                            ..ScrollStyle::default()
                        },
                        |cx| {
                            let l = cx.flex(
                                FlexStyle {
                                    axis: Axis::Column,
                                    gap: st.card_gap,
                                    padding: Inset::all(2.0),
                                    align: Align::Stretch,
                                    size: Sizing {
                                        width: Length::fill(),
                                        height: Length::Fit,
                                    },
                                    ..FlexStyle::default()
                                },
                                |cx| {
                                    let count = cards.len() as u32;
                                    for (i, &card) in cards.iter().enumerate() {
                                        let nodes = build_card(cx, parts, card);
                                        let state = SemanticState::default()
                                            .with_position(i as u32 + 1, count);
                                        cx.structure(|s| {
                                            s.store.set_semantic_state(nodes.node, state)
                                        });
                                        parts.model.borrow_mut().cards.push(nodes);
                                    }
                                },
                            );
                            cx.semantics(
                                l,
                                Semantics::role(Role::List).with_label(title.to_owned()),
                            );
                            list = Some(l.id());
                        },
                    );
                },
            );
            zone = Some(z);
        },
    );
    let zone = zone.expect("built");
    cx.drop_target(
        zone,
        DropTarget {
            accepts: vec![DragAccept::Value(DragKind::of::<Carried>())],
            operation: DropOperation::Move,
        },
    );
    cx.semantics(zone, Semantics::role(Role::Group));
    let p = Rc::clone(parts);
    cx.on_key(zone, move |ev| p.column_drop(ev, c));
    parts.model.borrow_mut().columns.push(Column {
        title: title.to_owned(),
        cards: cards.to_vec(),
        list: list.expect("built"),
        highlight: highlight.expect("built"),
    });
}

viso_ui::control_handle! {
    /// A handle an application keeps to read a built board's columns and
    /// move, add and remove its cards.
    ///
    /// `Copy`, an id alone: `build` returns it, or mint one first with
    /// [`BuildCx::handle`] for closures declared before the board. Once it
    /// is gone, reads find nothing and writes do nothing. Writes do not fire
    /// `on_move`; a move is announced.
    pub struct KanbanHandle;
}

impl KanbanHandle {
    /// Each column's cards, top first.
    pub fn columns(self, cx: &impl Controls) -> Vec<Vec<CardId>> {
        cx.control::<Parts>(self.0)
            .map(|p| {
                p.model
                    .borrow()
                    .columns
                    .iter()
                    .map(|c| c.cards.clone())
                    .collect()
            })
            .unwrap_or_default()
    }

    /// The column and place of `card`, if the board shows it.
    pub fn find(self, cx: &impl Controls, card: CardId) -> Option<(usize, usize)> {
        cx.control::<Parts>(self.0)?.model.borrow().find(card)
    }

    /// Move `card` to place `index` of column `to`, held to it.
    pub fn move_card(self, w: &mut dyn StateWriter, card: CardId, to: usize, index: usize) {
        if let Some(p) = w.controls().get::<Parts>(self.0) {
            p.move_card(w, card, to, index);
        }
    }

    /// Add card `card` at place `index` of column `to`, held to it; an id
    /// the board shows already is left where it is.
    pub fn add_card(self, w: &mut dyn StateWriter, card: CardId, to: usize, index: usize) {
        let Some(p) = w.controls().get::<Parts>(self.0) else {
            return;
        };
        {
            let mut m = p.model.borrow_mut();
            if m.find(card).is_some() || to >= m.columns.len() {
                return;
            }
            let cards = &mut m.columns[to].cards;
            cards.insert(index.min(cards.len()), card);
            m.pending.push(Pending::Add(card));
        }
        raise(w, p.flush);
    }

    /// Remove card `card`, freeing its nodes.
    pub fn remove_card(self, w: &mut dyn StateWriter, card: CardId) {
        let Some(p) = w.controls().get::<Parts>(self.0) else {
            return;
        };
        {
            let mut m = p.model.borrow_mut();
            let Some((column, at)) = m.find(card) else {
                return;
            };
            m.columns[column].cards.remove(at);
            m.pending.push(Pending::Remove(card));
        }
        raise(w, p.flush);
    }
}
