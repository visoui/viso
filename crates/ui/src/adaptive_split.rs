//! The seam an adaptive split stands on: a list beside its detail where the
//! room is wide, one in front of the other where it is narrow.
//!
//! The split's root lays its children in a row: the list, a divider, the
//! detail, and a paged stack the panes move into when they stack. Where the
//! size class the environment gives the root (the window's, or the nearest
//! adaptive scope's) is at least [`PaneStyle::side_by_side`], the list stands
//! at [`PaneStyle::list_width`] with the detail filling the rest. Narrower,
//! the panes move into the stack, which fills the root: the detail in front
//! while it is shown, else the list. A back gesture (Escape, Backspace or the
//! system back action while focus is in the stack) returns to the list.
//! Whether the detail is shown is kept across size classes, so a window
//! narrowed with the detail shown keeps it in front.
//!
//! Both panes build once; a size class change moves them between the row
//! and the stack without rebuilding, so their state, scroll and focus
//! survive. Focus in a pane the stack folds away moves to the pane in front:
//! back where it was when that pane last had it, else its first focusable
//! node, else the stack itself, so a back gesture still reaches the split.
//! A pane brought to the front of the stack takes the focus held nowhere,
//! as a page pushed or popped does.

use std::cell::Cell;
use std::rc::Rc;

use crate::adaptive::{AnchorId, EnvField, SizeClass};
use crate::{
    BuildCx, DirtyClass, EventCx, Handle, Key, Length, NodeId, NodeStore, PageTransition, Rgba,
    Sizing, StateId, StateStore, StateValue,
};

/// Which pane of an adaptive split is in front when the panes stack.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum SplitPane {
    /// The list.
    List,
    /// The detail.
    Detail,
}

/// Where an adaptive split's panes stand.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct PaneStyle {
    /// The list pane's width beside the detail (dp).
    pub list_width: f32,
    /// The narrowest size class the panes stand side by side at; narrower,
    /// they stack.
    pub side_by_side: SizeClass,
    /// How the stacked panes trade places: the platform's own way by default.
    pub transition: PageTransition,
}

impl Default for PaneStyle {
    fn default() -> Self {
        PaneStyle {
            list_width: 320.0,
            side_by_side: SizeClass::Expanded,
            transition: PageTransition::Native,
        }
    }
}

/// What runs with the pane brought to the front, by the user or the split's
/// owner.
pub type OnPane = Rc<dyn Fn(&mut EventCx<'_>, SplitPane)>;

/// An adaptive split's nodes: its root and, in it, the list, the divider,
/// the detail and the empty stack, in that order.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct PaneNodes {
    pub root: NodeId,
    pub list: NodeId,
    pub divider: NodeId,
    pub detail: NodeId,
    pub stack: NodeId,
}

/// An attached adaptive split; see the [module docs](self). Clones share it.
#[derive(Clone)]
pub struct PaneSplit(Rc<Seam>);

struct Seam {
    nodes: PaneNodes,
    anchor: Cell<Option<AnchorId>>,
    /// Whether the detail is shown: in front while the panes stack.
    open: StateId,
    style: Cell<PaneStyle>,
    /// Whether the panes stack, `None` before they are first arranged.
    stacked: Cell<Option<bool>>,
    /// Where focus was in each pane when it was last folded away.
    focus: Cell<[Option<NodeId>; 2]>,
    /// The pane last in front while the panes stacked.
    front: Cell<Option<usize>>,
    on_change: OnPane,
}

/// The rank of a size class, narrowest first.
fn rank(class: SizeClass) -> u8 {
    match class {
        SizeClass::Compact => 0,
        SizeClass::Medium => 1,
        SizeClass::Expanded => 2,
    }
}

/// Whether `node` is `pane` or inside it.
fn within(store: &NodeStore, node: NodeId, pane: NodeId) -> bool {
    let mut at = Some(node);
    while let Some(n) = at {
        if n == pane {
            return true;
        }
        at = store.parent(n);
    }
    false
}

/// The first focusable node of `pane`, in tree order.
fn first_focusable(store: &NodeStore, pane: NodeId) -> Option<NodeId> {
    let arena = store.arena();
    let mut stack = vec![pane];
    while let Some(node) = stack.pop() {
        if store.focusable(node) && store.enabled(node) {
            return Some(node);
        }
        let at = stack.len();
        stack.extend(arena.children(node));
        stack[at..].reverse();
    }
    None
}

impl PaneSplit {
    /// Make `nodes` an adaptive split standing as `style` says, `front` in
    /// front while the panes stack, the divider drawn in `divider`;
    /// `on_change` runs with each pane a back gesture or [`show`](Self::show)
    /// brings to the front.
    pub fn attach(
        cx: &mut BuildCx<'_>,
        nodes: PaneNodes,
        style: PaneStyle,
        divider: Rgba,
        front: SplitPane,
        on_change: OnPane,
    ) -> PaneSplit {
        let seam = Rc::new(Seam {
            nodes,
            anchor: Cell::new(None),
            open: cx.state(StateValue::Bool(front == SplitPane::Detail)),
            style: Cell::new(style),
            stacked: Cell::new(None),
            focus: Cell::new([None; 2]),
            front: Cell::new(None),
            on_change,
        });
        let stack = Handle::of(nodes.stack);
        cx.clip(stack, true);
        cx.set_hidden(stack, true);
        let back = Rc::clone(&seam);
        cx.on_key(stack, move |ev| back.key(ev));
        let arranged = Rc::clone(&seam);
        cx.structure(move |s| {
            s.store.set_fill(nodes.divider, divider);
            let anchor = s.states.anchor_env(nodes.root, None);
            let class = s
                .states
                .anchor_cell(anchor, EnvField::SizeClass)
                .expect("an anchored field");
            arranged.anchor.set(Some(anchor));
            arranged.arrange(s.store, s.states);
            let open = arranged.open;
            s.store
                .add_structure_hook(nodes.divider, [class, open], move |s, _| {
                    arranged.arrange(s.store, s.states);
                });
        });
        PaneSplit(seam)
    }

    /// Bring `pane` to the front, reporting it when it was not there.
    pub fn show(&self, ev: &mut EventCx<'_>, pane: SplitPane) {
        self.0.show(ev, pane);
    }

    /// Bring `pane` to the front as code tells it: nothing is reported.
    pub fn set(&self, states: &mut StateStore, pane: SplitPane) {
        states.set(self.0.open, StateValue::Bool(pane == SplitPane::Detail));
    }

    /// Stand the panes as `style` says from now on.
    pub fn set_style(&self, store: &mut NodeStore, states: &mut StateStore, style: PaneStyle) {
        if self.0.style.get() == style {
            return;
        }
        self.0.style.set(style);
        if self.0.stacked.get().is_some() {
            // Laid out again from the start: the list's width may be new.
            self.0.stacked.set(None);
            self.0.arrange(store, states);
        }
    }

    /// Whether the panes stack, `None` before they are first arranged.
    pub fn stacked(&self) -> Option<bool> {
        self.0.stacked.get()
    }
}

impl Seam {
    fn show(&self, ev: &mut EventCx<'_>, pane: SplitPane) {
        let open = pane == SplitPane::Detail;
        if ev.get(self.open) == Some(StateValue::Bool(open)) {
            return;
        }
        ev.set(self.open, StateValue::Bool(open));
        (self.on_change)(ev, pane);
    }

    /// A back gesture returns to the list while the detail is in front.
    fn key(&self, ev: &mut EventCx<'_>) {
        let Some(k) = ev.key().copied() else { return };
        if !k.pressed || k.repeat {
            return;
        }
        if matches!(k.key, Key::Escape | Key::Backspace | Key::Back)
            && self.stacked.get() == Some(true)
            && ev.get(self.open) == Some(StateValue::Bool(true))
        {
            self.show(ev, SplitPane::List);
            ev.stop_propagation();
        }
    }

    /// Arrange the panes for the size class at the root and the pane in
    /// front, and keep focus out of a folded pane.
    fn arrange(&self, store: &mut NodeStore, states: &mut StateStore) {
        let Some(anchor) = self.anchor.get() else {
            return;
        };
        if !store.arena().is_live(self.nodes.root) {
            states.release_anchor(anchor);
            self.anchor.set(None);
            return;
        }
        let style = self.style.get();
        let class = states.env().size_class(anchor).unwrap_or_default();
        let stacked = rank(class) < rank(style.side_by_side);
        let front = usize::from(states.get(self.open) == Some(StateValue::Bool(true)));
        if self.stacked.get() != Some(stacked) {
            self.relink(store, stacked, front);
            self.stacked.set(Some(stacked));
        } else if stacked {
            store.set_page(self.nodes.stack, Some(front), style.transition);
        }
        if stacked {
            // The other pane brought to the front takes the focus as a page
            // pushed or popped does, unless it is elsewhere.
            let turned = self.front.get().is_some_and(|was| was != front);
            self.refocus(store, front, turned);
        }
        self.front.set(stacked.then_some(front));
    }

    /// Move the panes into the stack, showing pane `front`, or back into the
    /// row either side of the divider.
    fn relink(&self, store: &mut NodeStore, stacked: bool, front: usize) {
        let PaneNodes {
            root,
            list,
            divider,
            detail,
            stack,
        } = self.nodes;
        for pane in [list, detail] {
            store.arena_detach(pane);
        }
        let list_size = if stacked {
            Sizing::fill()
        } else {
            Sizing {
                width: Length::Fixed(self.style.get().list_width),
                height: Length::fill(),
            }
        };
        store.set_fixed_size(list, list_size);
        store.set_fixed_size(detail, Sizing::fill());
        if stacked {
            store.arena_insert_before(stack, list, None);
            store.arena_insert_before(stack, detail, None);
            store.set_page(stack, Some(front), PageTransition::None);
        } else {
            store.arena_insert_before(root, list, Some(divider));
            store.arena_insert_before(root, detail, Some(stack));
        }
        store.set_hidden(stack, !stacked);
        store.set_hidden(divider, stacked);
        let all =
            DirtyClass::MEASURE | DirtyClass::LAYOUT | DirtyClass::PAINT | DirtyClass::SEMANTICS;
        for node in [root, stack, list, detail] {
            store.mark_dirty(node, all);
        }
    }

    /// Move focus held in the pane the stack folds — or, `turned` to pane
    /// `front` just now, focus held nowhere — to pane `front`: where it was
    /// there last, else its first focusable node, else the stack.
    fn refocus(&self, store: &mut NodeStore, front: usize, turned: bool) {
        let panes = [self.nodes.list, self.nodes.detail];
        let folded = 1 - front;
        let focused = store.focused();
        let away = focused.is_some_and(|f| within(store, f, panes[folded]));
        if !away && !(turned && (focused.is_none() || focused == Some(self.nodes.stack))) {
            return;
        }
        let mut focus = self.focus.get();
        if away {
            focus[folded] = focused;
        }
        let back = focus[front]
            .filter(|&n| store.arena().is_live(n) && within(store, n, panes[front]))
            .filter(|&n| store.focusable(n) && store.enabled(n))
            .or_else(|| first_focusable(store, panes[front]))
            // Nothing there takes it: the stack holds it, so a back
            // gesture still reaches the split.
            .unwrap_or(self.nodes.stack);
        focus[front] = None;
        self.focus.set(focus);
        store.set_focused(Some(back));
    }
}
