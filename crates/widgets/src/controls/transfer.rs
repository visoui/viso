//! The [`Transfer`] control — two lists side by side, items moved between
//! them.
//!
//! Each list is a column of selectable rows under its title; a press, Enter
//! or Space marks or clears a row. Between the lists, one button moves the
//! marked rows across to the right and one back to the left. Each move fires
//! `on_change` with which items are on the right, in their original order;
//! the lists are rebuilt through a structure hook on a revision cell.
//!
//! ```
//! use viso_widgets::transfer;
//! use viso_ui::{SemanticProjector, BuildCx, BindingTable, Component, NodeStore, StateStore, TextEdits, VirtualLists};
//!
//! let members = transfer(["Ada", "Grace", "Linus"])
//!     .titles("People", "Team")
//!     .right([1])
//!     .on_change(|_ev, right| {
//!         let _ = right;
//!     });
//!
//! let mut store = NodeStore::new();
//! let mut states = StateStore::new();
//! let mut bindings = BindingTable::new();
//! let mut lists = VirtualLists::new();
//! let mut text_edits = TextEdits::new();
//! let mut projectors = SemanticProjector::new();
//! let mut cx = BuildCx::with_reactive(&mut store, &mut states, &mut bindings, &mut lists, &mut text_edits, &mut projectors);
//! members.build(&mut cx);
//! ```

use std::cell::RefCell;
use std::rc::Rc;

use viso_ui::{
    Align, Axis, BoxStyle, BuildCx, ColorToken, Component, EventCx, FlexStyle, Inset, Justify,
    Length, NodeId, Role, SemanticState, Semantics, Sizing, StateId, StateValue,
};

use super::pressable::{FlatLook, action, flat_button, outlined, stack};
use crate::text::label;

type OnChange = Rc<RefCell<Option<Box<dyn FnMut(&mut EventCx<'_>, &[usize])>>>>;

/// Two lists with items moved between them. See the [module docs](self).
pub struct Transfer {
    items: Rc<[String]>,
    right: Vec<bool>,
    titles: (String, String),
    on_change: OnChange,
}

/// A transfer of `items`, all on the left.
pub fn transfer<S: Into<String>>(items: impl IntoIterator<Item = S>) -> Transfer {
    let items: Rc<[String]> = items.into_iter().map(Into::into).collect();
    Transfer {
        right: vec![false; items.len()],
        items,
        titles: ("Available".into(), "Chosen".into()),
        on_change: Rc::new(RefCell::new(None)),
    }
}

/// Moves the `marked` items to the side `to_right` says; whether any moved.
pub(crate) fn shift(right: &mut [bool], marked: &mut [bool], to_right: bool) -> bool {
    let mut moved = false;
    for (r, m) in right.iter_mut().zip(marked.iter_mut()) {
        if *m && *r != to_right {
            *r = to_right;
            moved = true;
        }
        if *m && *r == to_right {
            *m = false;
        }
    }
    moved
}

impl Transfer {
    /// Start with the items at `indices` on the right.
    pub fn right(mut self, indices: impl IntoIterator<Item = usize>) -> Self {
        for i in indices {
            if let Some(r) = self.right.get_mut(i) {
                *r = true;
            }
        }
        self
    }

    /// Title the left and right lists.
    pub fn titles(mut self, left: impl Into<String>, right: impl Into<String>) -> Self {
        self.titles = (left.into(), right.into());
        self
    }

    /// Call `handler` with the indices on the right after each move.
    pub fn on_change(self, handler: impl FnMut(&mut EventCx<'_>, &[usize]) + 'static) -> Self {
        *self.on_change.borrow_mut() = Some(Box::new(handler));
        self
    }
}

struct Sides {
    items: Rc<[String]>,
    right: RefCell<Vec<bool>>,
    marked: RefCell<Vec<bool>>,
    rows: RefCell<Vec<Option<NodeId>>>,
    /// The side each built row sits on, and the mark its look shows.
    sits: RefCell<Vec<bool>>,
    looks: RefCell<Vec<bool>>,
    revision: StateId,
    marks: StateId,
    on_change: OnChange,
}

impl Sides {
    fn bump(&self, ev: &mut EventCx<'_>) {
        let rev = match ev.get(self.revision) {
            Some(StateValue::Int(n)) => n,
            _ => 0,
        };
        ev.set(self.revision, StateValue::Int(rev.wrapping_add(1)));
    }

    fn mark(&self, ev: &mut EventCx<'_>, at: usize) {
        {
            let mut marked = self.marked.borrow_mut();
            marked[at] = !marked[at];
        }
        let rev = match ev.get(self.marks) {
            Some(StateValue::Int(n)) => n,
            _ => 0,
        };
        ev.set(self.marks, StateValue::Int(rev.wrapping_add(1)));
    }

    fn shift(&self, ev: &mut EventCx<'_>, to_right: bool) {
        let moved = shift(
            &mut self.right.borrow_mut(),
            &mut self.marked.borrow_mut(),
            to_right,
        );
        if !moved {
            return;
        }
        self.bump(ev);
        let right: Vec<usize> = self
            .right
            .borrow()
            .iter()
            .enumerate()
            .filter(|(_, r)| **r)
            .map(|(i, _)| i)
            .collect();
        if let Some(f) = self.on_change.borrow_mut().as_mut() {
            f(ev, &right);
        }
    }

    /// Puts each item's row in the list of its side, in item order: builds
    /// the rows not built yet and takes across only those that moved, then
    /// shows the marks that changed.
    fn place(&self, s: &mut viso_ui::StructureCx<'_>, sides: &Rc<Sides>, hosts: [NodeId; 2]) {
        let right = self.right.borrow().clone();
        let mut moved = false;
        for (i, &to_right) in right.iter().enumerate() {
            let host = hosts[usize::from(to_right)];
            let row = self.rows.borrow()[i];
            let Some(row) = row else {
                let marked = self.marked.borrow()[i];
                let node = {
                    let mut b = BuildCx::with_parent(s.store, s.states, s.bindings, host);
                    self.row(&mut b, sides, i, marked)
                };
                self.rows.borrow_mut()[i] = Some(node);
                self.sits.borrow_mut()[i] = to_right;
                self.looks.borrow_mut()[i] = marked;
                moved = true;
                continue;
            };
            if self.sits.borrow()[i] == to_right {
                continue;
            }
            // Before the next item on that side, which keeps the item order.
            let next = {
                let (rows, sits) = (self.rows.borrow(), self.sits.borrow());
                (i + 1..rows.len()).find_map(|j| rows[j].filter(|_| sits[j] == to_right))
            };
            s.store.arena_detach(row);
            s.store.arena_insert_before(host, row, next);
            self.sits.borrow_mut()[i] = to_right;
            moved = true;
        }
        if moved {
            for host in hosts {
                s.store.mark_dirty(
                    host,
                    viso_ui::DirtyClass::STRUCTURE
                        | viso_ui::DirtyClass::MEASURE
                        | viso_ui::DirtyClass::LAYOUT
                        | viso_ui::DirtyClass::PAINT
                        | viso_ui::DirtyClass::SEMANTICS,
                );
            }
        }
        self.show_marks(s);
    }

    /// Item `i`'s row, marked or not.
    fn row(&self, b: &mut BuildCx<'_>, sides: &Rc<Sides>, i: usize, marked: bool) -> NodeId {
        let mut look = FlatLook::quiet(ColorToken::Foreground.rgba());
        look.size = Sizing {
            width: Length::fill(),
            height: Length::Fit,
        };
        look.resting = resting(marked);
        let p = Rc::clone(sides);
        b.owned(|b| {
            let flat = flat_button(
                b,
                &self.items[i],
                look,
                Role::ListItem,
                action(move |ev| p.mark(ev, i)),
            );
            b.semantic_state(
                flat.node,
                SemanticState {
                    selected: Some(marked),
                    ..SemanticState::default()
                },
            );
            flat.node.id()
        })
    }

    /// Restyles the rows whose mark changed since their look last showed it.
    fn show_marks(&self, s: &mut viso_ui::StructureCx<'_>) {
        let marked = self.marked.borrow();
        let mut looks = self.looks.borrow_mut();
        for (i, row) in self.rows.borrow().iter().enumerate() {
            let Some(row) = *row else { continue };
            if looks[i] == marked[i] {
                continue;
            }
            looks[i] = marked[i];
            if let Some(mut style) = s.store.interaction_style(row) {
                style.resting = resting(marked[i]);
                s.store.set_interaction_style(row, style);
            }
            s.store.set_semantic_state(
                row,
                SemanticState {
                    selected: Some(marked[i]),
                    ..SemanticState::default()
                },
            );
        }
    }
}

/// A row's box at rest, tinted while marked.
fn resting(marked: bool) -> BoxStyle {
    if marked {
        BoxStyle::solid(ColorToken::Primary.alpha(0.18)).with_radius(6.0)
    } else {
        BoxStyle::NONE.with_radius(6.0)
    }
}

impl Component for Transfer {
    fn build(&self, cx: &mut BuildCx<'_>) {
        let revision = cx.state(StateValue::Int(0));
        let marks = cx.state(StateValue::Int(0));
        let sides = Rc::new(Sides {
            items: Rc::clone(&self.items),
            right: RefCell::new(self.right.clone()),
            marked: RefCell::new(vec![false; self.items.len()]),
            rows: RefCell::new(vec![None; self.items.len()]),
            sits: RefCell::new(vec![false; self.items.len()]),
            looks: RefCell::new(vec![false; self.items.len()]),
            revision,
            marks,
            on_change: Rc::clone(&self.on_change),
        });
        let list = |cx: &mut BuildCx<'_>, title: &str| {
            let mut host = None;
            cx.flex(
                FlexStyle {
                    axis: Axis::Column,
                    gap: 6.0,
                    padding: Inset::all(8.0),
                    align: Align::Stretch,
                    justify: Justify::Start,
                    size: Sizing {
                        width: Length::Fixed(200.0),
                        height: Length::Fixed(240.0),
                    },
                    style: outlined(
                        ColorToken::Background.rgba(),
                        8.0,
                        1.0,
                        ColorToken::Foreground.alpha(0.2),
                    ),
                },
                |cx| {
                    label(title).font_size(13.0).build(cx);
                    let h = cx.flex(stack(Axis::Column, 2.0, Align::Stretch), |_| {});
                    cx.semantics(h, Semantics::role(Role::List).with_label(title));
                    host = Some(h.id());
                },
            );
            host.expect("built")
        };
        let mut hosts = (None, None);
        cx.flex(stack(Axis::Row, 12.0, Align::Center), |cx| {
            hosts.0 = Some(list(cx, &self.titles.0));
            cx.flex(stack(Axis::Column, 8.0, Align::Center), |cx| {
                for (caption, name, to_right) in [
                    ("›", "Move to the right", true),
                    ("‹", "Move to the left", false),
                ] {
                    let p = Rc::clone(&sides);
                    let flat = flat_button(
                        cx,
                        caption,
                        FlatLook::primary(),
                        Role::Button,
                        action(move |ev| p.shift(ev, to_right)),
                    );
                    cx.semantics(flat.node, Semantics::role(Role::Button).with_label(name));
                }
            });
            hosts.1 = Some(list(cx, &self.titles.1));
        });
        let (left, right) = (hosts.0.expect("built"), hosts.1.expect("built"));
        let marking = Rc::clone(&sides);
        cx.structure(|s| {
            let hosts = [left, right];
            sides.place(s, &sides, hosts);
            s.store.add_structure_hook(left, [revision], move |s, _| {
                sides.place(s, &sides, hosts);
            });
            s.store
                .add_structure_hook(left, [marks], move |s, _| marking.show_marks(s));
        });
    }
}

#[cfg(test)]
mod tests {
    use super::shift;

    #[test]
    fn the_marked_items_cross_and_are_cleared() {
        let mut right = [false, true, false];
        let mut marked = [true, true, false];
        assert!(shift(&mut right, &mut marked, true));
        assert_eq!(right, [true, true, false]);
        assert_eq!(marked, [false, false, false]);
        assert!(!shift(&mut right, &mut marked, false), "nothing marked");
    }
}
