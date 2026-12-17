//! The [`Pagination`] control — previous and next buttons round the page
//! numbers, the far ones folded into gaps.
//!
//! It shows the first and last page, the current page with `siblings` either
//! side, and an ellipsis for each run left out, so it keeps one width
//! whatever page is current: its slots are built once and relabelled when
//! the page changes. A press on a number, or on previous or next, goes there
//! and fires `on_change` with the new page (counted from one); Left and Right
//! on any of its buttons step a page, Home and End go to the ends. The
//! current page is announced as selected. The `Pagination` widget and the
//! view's `Pagination` node both build it ([`PaginationParts`]).
//!
//! ```
//! use viso_ui::pagination::pagination;
//! use viso_ui::{SemanticProjector, BuildCx, BindingTable, Component, NodeStore, StateStore, TextEdits, VirtualLists};
//!
//! let pages = pagination(20).page(7).on_change(|_ev, page| {
//!     let _ = page;
//! });
//!
//! let mut store = NodeStore::new();
//! let mut states = StateStore::new();
//! let mut bindings = BindingTable::new();
//! let mut lists = VirtualLists::new();
//! let mut text_edits = TextEdits::new();
//! let mut projectors = SemanticProjector::new();
//! let mut cx = BuildCx::with_reactive(&mut store, &mut states, &mut bindings, &mut lists, &mut text_edits, &mut projectors);
//! pages.build(&mut cx);
//! ```

use std::cell::RefCell;
use std::rc::Rc;

use crate::cell_number::{held_number, int_like};
use crate::part_writes::PartWrites;
use crate::press::{FlatLook, action, flat_button_keys, line, pressed_key, stack};
use crate::{
    Align, Axis, BuildCx, ColorToken, Component, EventCx, Key, NodeId, Rgba, Role, SemanticState,
    Semantics, StateId, StateValue, StructureCx,
};

type OnChange = Rc<RefCell<Option<Box<dyn FnMut(&mut EventCx<'_>, u32)>>>>;

/// One slot of a [`Pagination`]: a page number or a gap.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Slot {
    /// A page, counted from one.
    Page(u32),
    /// The pages left out between two shown.
    Gap,
    /// Nothing: room kept so the row keeps its width.
    Empty,
}

/// The slots shown for page `current` of `total`, `siblings` either side:
/// always `2 × siblings + 5` of them, the unused ones empty.
pub fn slots(total: u32, current: u32, siblings: u32) -> Vec<Slot> {
    let width = (2 * siblings + 5) as usize;
    let mut out = Vec::with_capacity(width);
    if total as usize <= width {
        out.extend((1..=total).map(Slot::Page));
    } else {
        let current = current.clamp(1, total);
        let left = current.saturating_sub(siblings).max(1);
        let right = (current + siblings).min(total);
        let show_left_gap = left > 3;
        let show_right_gap = right + 2 < total;
        match (show_left_gap, show_right_gap) {
            (false, true) => {
                let n = 3 + 2 * siblings;
                out.extend((1..=n).map(Slot::Page));
                out.push(Slot::Gap);
                out.push(Slot::Page(total));
            }
            (true, false) => {
                let n = 3 + 2 * siblings;
                out.push(Slot::Page(1));
                out.push(Slot::Gap);
                out.extend((total - n + 1..=total).map(Slot::Page));
            }
            _ => {
                out.push(Slot::Page(1));
                out.push(Slot::Gap);
                out.extend((left..=right).map(Slot::Page));
                out.push(Slot::Gap);
                out.push(Slot::Page(total));
            }
        }
    }
    out.resize(width, Slot::Empty);
    out
}

/// The look of a [`Pagination`].
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct PaginationStyle {
    /// The numbers' and arrows' color.
    pub ink: Rgba,
    /// The current page's color.
    pub current: Rgba,
    /// The text size.
    pub font_size: f32,
}

impl Default for PaginationStyle {
    fn default() -> Self {
        PaginationStyle {
            ink: ColorToken::Foreground.rgba(),
            current: ColorToken::Primary.rgba(),
            font_size: 14.0,
        }
    }
}

/// Page numbers between previous and next. See the [module docs](self).
pub struct Pagination {
    total: u32,
    page: u32,
    siblings: u32,
    cell: Option<StateId>,
    style: PaginationStyle,
    on_change: OnChange,
}

/// A pagination over `total` pages, on the first.
pub fn pagination(total: u32) -> Pagination {
    Pagination {
        total: total.max(1),
        page: 1,
        siblings: 1,
        cell: None,
        style: PaginationStyle::default(),
        on_change: Rc::new(RefCell::new(None)),
    }
}

impl Pagination {
    /// Start on `page` (counted from one).
    pub fn page(mut self, page: u32) -> Self {
        self.page = page.clamp(1, self.total);
        self
    }

    /// Show `siblings` pages either side of the current one (defaults to one).
    pub fn siblings(mut self, siblings: u32) -> Self {
        self.siblings = siblings;
        self
    }

    /// Keep the page in int cell `cell` rather than a cell of its own.
    pub fn bind(mut self, cell: StateId) -> Self {
        self.cell = Some(cell);
        self
    }

    /// Call `handler` with the new page each time it changes.
    pub fn on_change(self, handler: impl FnMut(&mut EventCx<'_>, u32) + 'static) -> Self {
        *self.on_change.borrow_mut() = Some(Box::new(handler));
        self
    }

    /// Replace the whole [`PaginationStyle`].
    pub fn style(mut self, style: PaginationStyle) -> Self {
        self.style = style;
        self
    }
}

fn page_of(v: Option<StateValue>) -> u32 {
    held_number(v).map_or(1, |p| p.round().max(1.0) as u32)
}

struct Pager {
    cell: StateId,
    total: u32,
    shown: RefCell<Vec<Slot>>,
    on_change: OnChange,
}

impl Pager {
    fn go(&self, ev: &mut EventCx<'_>, page: u32) {
        let page = page.clamp(1, self.total);
        if page == page_of(ev.get(self.cell)) {
            return;
        }
        ev.set(self.cell, int_like(ev.get(self.cell), i64::from(page)));
        if let Some(f) = self.on_change.borrow_mut().as_mut() {
            f(ev, page);
        }
    }

    fn keys(&self, ev: &mut EventCx<'_>) -> bool {
        let now = page_of(ev.get(self.cell));
        let to = match pressed_key(ev) {
            Some(Key::Left) => now.saturating_sub(1),
            Some(Key::Right) => now + 1,
            Some(Key::Home) => 1,
            Some(Key::End) => self.total,
            _ => return false,
        };
        ev.stop_propagation();
        self.go(ev, to);
        true
    }
}

/// A built pagination's parts: its row and the cell its page lives in.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct PaginationParts {
    root: NodeId,
    cell: StateId,
}

impl PaginationParts {
    /// The row of buttons.
    pub fn root(&self) -> NodeId {
        self.root
    }

    /// The page it shows, counted from one.
    pub fn page(&self, s: &dyn PartWrites) -> u32 {
        page_of(s.get(self.cell))
    }

    /// Show `page`, written from outside: no report.
    pub fn set_page(&self, s: &mut StructureCx<'_>, page: u32) {
        let held = s.states.get(self.cell);
        let value = int_like(held, i64::from(page.max(1)));
        if held != Some(value) {
            s.states.set(self.cell, value);
        }
    }
}

impl Component for Pagination {
    fn build(&self, cx: &mut BuildCx<'_>) {
        self.build_parts(cx);
    }
}

impl Pagination {
    /// Builds the pagination, returning its parts.
    pub fn build_parts(&self, cx: &mut BuildCx<'_>) -> PaginationParts {
        let style = self.style;
        let cell = self
            .cell
            .unwrap_or_else(|| cx.state(StateValue::Int(self.page as i32)));
        let pager = Rc::new(Pager {
            cell,
            total: self.total,
            shown: RefCell::new(Vec::new()),
            on_change: Rc::clone(&self.on_change),
        });
        let mut look = FlatLook::quiet(style.ink);
        look.font_size = style.font_size;
        let width = (2 * self.siblings + 5) as usize;
        let mut buttons: Vec<(NodeId, NodeId)> = Vec::with_capacity(width);
        let mut ends = [None, None];
        let root = cx.flex(stack(Axis::Row, 2.0, Align::Center), |cx| {
            for (end, (caption, name, step)) in
                [("‹", "Previous page", -1i64), ("›", "Next page", 1)]
                    .into_iter()
                    .enumerate()
            {
                if end == 1 {
                    for at in 0..width {
                        let p = Rc::clone(&pager);
                        let k = Rc::clone(&pager);
                        let flat = flat_button_keys(
                            cx,
                            "",
                            look,
                            Role::Button,
                            action(move |ev| {
                                let slot = p.shown.borrow().get(at).copied();
                                if let Some(Slot::Page(n)) = slot {
                                    p.go(ev, n);
                                }
                            }),
                            move |ev| k.keys(ev),
                        );
                        buttons.push((flat.node.id(), flat.text));
                    }
                }
                let p = Rc::clone(&pager);
                let k = Rc::clone(&pager);
                let flat = flat_button_keys(
                    cx,
                    caption,
                    look,
                    Role::Button,
                    action(move |ev| {
                        let now = page_of(ev.get(p.cell)) as i64;
                        p.go(ev, (now + step).max(1) as u32);
                    }),
                    move |ev| k.keys(ev),
                );
                cx.semantics(flat.node, Semantics::role(Role::Button).with_label(name));
                ends[end] = Some(flat.node);
            }
        });
        cx.semantics(
            root,
            Semantics::role(Role::Navigation).with_label("Pagination"),
        );
        let (total, siblings) = (self.total, self.siblings);
        let ends = ends.map(|e| e.expect("built").id());
        cx.structure(|s| {
            let show = move |s: &mut StructureCx<'_>| {
                let page = page_of(s.states.get(cell));
                let shown = slots(total, page, siblings);
                for (&(node, text), slot) in buttons.iter().zip(&shown) {
                    let (caption, ink, hidden) = match *slot {
                        Slot::Page(n) => (
                            n.to_string(),
                            if n == page { style.current } else { style.ink },
                            false,
                        ),
                        Slot::Gap => ("…".to_owned(), style.ink, false),
                        Slot::Empty => (String::new(), style.ink, true),
                    };
                    s.store.set_hidden(node, hidden);
                    s.store.set_focusable(node, matches!(slot, Slot::Page(_)));
                    s.store.set_text(text, line(&caption, style.font_size, ink));
                    let semantics = match *slot {
                        Slot::Page(n) => {
                            Semantics::role(Role::Button).with_label(format!("Page {n}"))
                        }
                        _ => Semantics::role(Role::Label).with_label("More pages"),
                    };
                    s.store.set_semantics(node, semantics);
                    s.store.set_semantic_state(
                        node,
                        SemanticState {
                            selected: matches!(slot, Slot::Page(n) if *n == page).then_some(true),
                            ..SemanticState::default()
                        },
                    );
                }
                s.store.set_enabled(ends[0], page > 1);
                s.store.set_enabled(ends[1], page < total);
                *pager.shown.borrow_mut() = shown;
            };
            show(s);
            s.store
                .add_structure_hook(root.id(), [cell], move |s, _| show(s));
        });
        PaginationParts {
            root: root.id(),
            cell,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::{Slot, slots};
    use Slot::{Empty, Gap, Page};

    #[test]
    fn the_slots_keep_one_width_and_fold_the_far_pages() {
        assert_eq!(
            slots(3, 1, 1),
            vec![Page(1), Page(2), Page(3), Empty, Empty, Empty, Empty]
        );
        assert_eq!(
            slots(20, 1, 1),
            vec![Page(1), Page(2), Page(3), Page(4), Page(5), Gap, Page(20)]
        );
        assert_eq!(
            slots(20, 10, 1),
            vec![Page(1), Gap, Page(9), Page(10), Page(11), Gap, Page(20)]
        );
        assert_eq!(
            slots(20, 20, 1),
            vec![
                Page(1),
                Gap,
                Page(16),
                Page(17),
                Page(18),
                Page(19),
                Page(20)
            ]
        );
        for page in 1..=20 {
            assert_eq!(slots(20, page, 2).len(), 9);
            assert!(slots(20, page, 2).contains(&Page(page)));
        }
    }
}
