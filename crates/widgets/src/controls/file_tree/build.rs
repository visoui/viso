//! The build walk: the tree's keyed virtual list, one row's body, and the
//! looks a row takes from the selection, the cursor and the pointer.
//!
//! The list is keyed by each row's [`NodeKey`], so an open or a close that
//! shifts every row below it keeps each surviving row's host and body. A row
//! is an indent, the disclosure chevron of a folder (a blank of a file) and
//! the label; its fill shows the selection and the pointer, its border the
//! cursor while the tree holds the focus. A row built anew takes its looks
//! as it is built; the structure hook restyles the rows mounted when they
//! change.

use std::rc::Rc;

use viso_ui::{
    Axis, Border, BoxStyle, BuildCx, CheckMark, CheckShape, Handle, Inset, LeafStyle, Length,
    NodeId, NodeStore, Rgba, Sizing, VirtualListStyle,
};

use viso_ui::Component;

use crate::text::label;

use super::model::Forest;
use super::semantics::{row_state, tree_container, tree_item};
use super::tree::Tree;

/// Build the tree's list into `cx`, named `name` to assistive technology,
/// and return its viewport.
pub(super) fn build_list(cx: &mut BuildCx<'_>, tree: &Rc<Tree>, name: &str) -> Handle {
    let style = tree.style;
    let keys = Rc::clone(tree);
    let rows = Rc::clone(tree);
    let viewport = cx.virtual_list_keyed(
        VirtualListStyle {
            axis: Axis::Column,
            size: style.size,
            overscan: style.overscan,
            estimated_row: style.row_height,
            style: style.background,
            ..Default::default()
        },
        tree.row_count(),
        move |i| keys.item_key(i),
        move |i, cx| {
            if let Some(n) = rows.entry(i) {
                build_row(cx, &rows, n);
            }
        },
    );
    cx.semantics(viewport, tree_container(name))
}

/// Build entry `n`'s row: the indent, the chevron's slot and the label.
pub(super) fn build_row(cx: &mut BuildCx<'_>, tree: &Tree, n: u32) {
    let style = tree.style;
    let forest = tree.forest.borrow();
    let indent = f32::from(forest.depth(n)) * style.indent;
    let text = forest.label(n).to_owned();
    let look = look(tree, &forest, n);
    let is_dir = forest.is_dir(n);
    let open = forest.is_open(n);
    drop(forest);
    let row = cx.flex(
        viso_ui::FlexStyle {
            axis: Axis::Row,
            gap: style.gap,
            padding: Inset::default(),
            align: viso_ui::Align::Center,
            justify: viso_ui::Justify::Start,
            size: Sizing {
                width: Length::fill(),
                height: Length::Fixed(style.row_height),
            },
            style: BoxStyle {
                fill: look.fill,
                radius: style.radius,
                border: look.border,
                ..BoxStyle::NONE
            },
        },
        |cx| {
            cx.leaf(LeafStyle {
                size: Sizing::fixed(indent, style.row_height),
                style: BoxStyle::NONE,
            });
            let slot = label("")
                .size(Sizing::fixed(style.arrow_width, style.row_height))
                .build_node(cx);
            if is_dir {
                cx.check_mark(slot, chevron(open));
            }
            label(text.clone()).build(cx);
        },
    );
    cx.semantics(row, tree_item(&text));
    cx.semantic_state(row, row_state(is_dir, open, look.selected));
}

/// How a row looks.
struct Look {
    fill: Rgba,
    border: Border,
    selected: bool,
}

fn look(tree: &Tree, forest: &Forest, n: u32) -> Look {
    let style = tree.style;
    let selected = forest.is_selected(n);
    let focused = tree.focused.get();
    let fill = if selected {
        if focused {
            style.selection
        } else {
            style.selection_idle
        }
    } else if tree.hovered.get() == Some(n) {
        style.hover
    } else {
        Rgba::TRANSPARENT
    };
    let border = if focused && tree.cursor_entry() == Some(n) {
        Border {
            width: style.cursor_width,
            color: style.cursor,
        }
    } else {
        Border::NONE
    };
    Look {
        fill,
        border,
        selected,
    }
}

/// Bring the row body `row` of entry `n` to the looks it has now.
pub(super) fn restyle_row(
    tree: &Tree,
    forest: &Forest,
    n: u32,
    row: NodeId,
    store: &mut NodeStore,
) {
    let look = look(tree, forest, n);
    store.set_fill(row, look.fill);
    store.set_border(row, look.border);
    let (is_dir, open) = (forest.is_dir(n), forest.is_open(n));
    let state = row_state(is_dir, open, look.selected);
    if store.semantic_state(row) != Some(state) {
        store.set_semantic_state(row, state);
    }
    if is_dir && let Some(slot) = chevron_slot(store, row) {
        let mark = chevron(open);
        if store.check_mark(slot) != Some(mark) {
            store.set_check_mark(slot, Some(mark));
        }
    }
}

/// A folder's chevron: toward the end edge while it is closed, down while
/// it is open.
fn chevron(open: bool) -> CheckMark {
    CheckMark {
        shape: CheckShape::Chevron,
        checked: open,
    }
}

/// The node drawing a row's chevron: its slot after the indent.
fn chevron_slot(store: &NodeStore, row: NodeId) -> Option<NodeId> {
    let arena = store.arena();
    arena.next_sibling(arena.first_child(row)?)
}
