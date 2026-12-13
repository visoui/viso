//! The file tree's pointer and keys, both on its viewport.
//!
//! A press on a folder's chevron opens or closes it; a press elsewhere on a
//! row puts the cursor there and selects it (Shift for a range, the primary
//! modifier to add or take one away, in a multiple selection); a second
//! press opens a folder or activates a file. A touch acts on its tap.
//!
//! Up and Down move the cursor and the selection with it (Shift grows a
//! range, the primary modifier moves the cursor alone); Right opens a folder
//! or steps into it, Left closes one or steps out to the parent; Home, End,
//! Page Up and Page Down go further; Space selects, Enter opens or
//! activates, the primary modifier with A selects everything, and a letter
//! goes to the next row whose name starts with it.

use viso_ui::{
    DispatchPhase, EventCx, FocusChange, Key, KeyEvent, Modifiers, PointerButtons, PointerEvent,
    PointerPhase, primary_is_logo,
};

use super::model::SelectOp;
use super::tree::{Pending, Tree};

fn primary(m: Modifiers) -> bool {
    if primary_is_logo() { m.logo } else { m.control }
}

/// Where a pointer is over the rows: the row, and whether on its chevron.
struct Spot {
    row: usize,
    chevron: bool,
}

fn locate(tree: &Tree, ev: &EventCx<'_>, p: &PointerEvent) -> Option<Spot> {
    let built = tree.built.get()?;
    let viewport = ev.rect_of(built.viewport)?;
    let canvas = ev.rect_of(built.canvas)?;
    if p.y < viewport.y || p.y >= viewport.y + viewport.h {
        return None;
    }
    let style = tree.style;
    let row = ((p.y - canvas.y) / style.row_height).floor();
    if row < 0.0 || row as usize >= tree.row_count() {
        return None;
    }
    let row = row as usize;
    let distance = if ev.reads_rtl() {
        canvas.x + canvas.w - p.x
    } else {
        p.x - canvas.x
    };
    let n = tree.entry(row)?;
    let forest = tree.forest.borrow();
    let start = f32::from(forest.depth(n)) * style.indent + style.gap;
    let chevron = forest.is_dir(n) && (start..start + style.arrow_width).contains(&distance);
    Some(Spot { row, chevron })
}

pub(super) fn pointer(tree: &Tree, ev: &mut EventCx<'_>) {
    if ev.phase() == DispatchPhase::Capture {
        return;
    }
    let Some(p) = ev.pointer().copied() else {
        return;
    };
    match p.phase {
        PointerPhase::Down if p.buttons.contains(PointerButtons::PRIMARY) && !ev.direct() => {
            if let Some(built) = tree.built.get() {
                ev.request_focus(built.viewport);
            }
            if let Some(spot) = locate(tree, ev, &p) {
                press(tree, ev, &spot, p.modifiers);
            }
        }
        PointerPhase::Up if ev.direct() && ev.clicked() && ev.still() => {
            if let Some(spot) = locate(tree, ev, &p) {
                press(tree, ev, &spot, p.modifiers);
            }
        }
        PointerPhase::Move if !ev.direct() => {
            let over = locate(tree, ev, &p).and_then(|s| tree.entry(s.row));
            hover(tree, ev, over);
        }
        PointerPhase::Leave => hover(tree, ev, None),
        _ => {}
    }
}

fn hover(tree: &Tree, ev: &mut EventCx<'_>, over: Option<u32>) {
    if tree.hovered.get() != over {
        tree.hovered.set(over);
        tree.ask(ev, Pending::LOOKS);
    }
}

fn press(tree: &Tree, ev: &mut EventCx<'_>, spot: &Spot, m: Modifiers) {
    let Some(n) = tree.entry(spot.row) else {
        return;
    };
    let (is_dir, open) = {
        let forest = tree.forest.borrow();
        (forest.is_dir(n), forest.is_open(n))
    };
    if spot.chevron {
        tree.go(ev, spot.row, None);
        tree.set_open_row(ev, spot.row, !open);
        return;
    }
    if ev.clicks() >= 2 && !m.shift && !primary(m) {
        tree.go(ev, spot.row, Some(SelectOp::Replace));
        if is_dir {
            tree.set_open_row(ev, spot.row, !open);
        } else {
            tree.activate(ev, spot.row);
        }
        return;
    }
    let op = if m.shift {
        SelectOp::Range
    } else if primary(m) {
        SelectOp::Toggle
    } else {
        SelectOp::Replace
    };
    tree.go(ev, spot.row, Some(op));
}

pub(super) fn key(tree: &Tree, ev: &mut EventCx<'_>) {
    if let Some(change) = ev.focus_change() {
        let focused = change == FocusChange::Gained;
        if tree.focused.get() != focused {
            tree.focused.set(focused);
            tree.ask(ev, Pending::LOOKS);
        }
        return;
    }
    if ev.phase() == DispatchPhase::Capture {
        return;
    }
    let Some(k) = ev.key().copied().filter(|k| k.pressed) else {
        return;
    };
    if press_key(tree, ev, k) {
        ev.stop_propagation();
    }
}

/// Take key `k`; whether it was the tree's.
fn press_key(tree: &Tree, ev: &mut EventCx<'_>, k: KeyEvent) -> bool {
    let count = tree.row_count();
    if count == 0 {
        return false;
    }
    let m = k.modifiers;
    let primary = primary(m);
    // An arrow moves the selection with the cursor; Shift grows a range from
    // the anchor, the primary modifier leaves the selection be.
    let op = if m.shift {
        Some(SelectOp::Range)
    } else if primary {
        None
    } else {
        Some(SelectOp::Replace)
    };
    let here = tree.cursor_row().filter(|&r| r < count);
    let last = count - 1;
    match k.shortcut_key() {
        Key::Up => {
            let to = here.map_or(last, |r| r.saturating_sub(1));
            tree.go(ev, to, op);
        }
        Key::Down => {
            let to = here.map_or(0, |r| (r + 1).min(last));
            tree.go(ev, to, op);
        }
        Key::Home => tree.go(ev, 0, op),
        Key::End => tree.go(ev, last, op),
        Key::PageUp | Key::PageDown => {
            let shown = tree
                .built
                .get()
                .and_then(|b| ev.rect_of(b.viewport))
                .map_or(0.0, |r| r.h);
            let page = ((shown / tree.style.row_height).floor() as usize).max(2) - 1;
            let r = here.unwrap_or(0);
            let to = if k.key == Key::PageDown {
                (r + page).min(last)
            } else {
                r.saturating_sub(page)
            };
            tree.go(ev, to, op);
        }
        Key::Right | Key::Left => {
            // Right goes in, Left out, mirrored when the tree reads right to
            // left.
            let inward = (k.key == Key::Right) != ev.reads_rtl();
            let Some(r) = here else {
                tree.go(ev, 0, op);
                return true;
            };
            let Some(n) = tree.entry(r) else {
                return true;
            };
            let (is_dir, open, parent) = {
                let forest = tree.forest.borrow();
                (forest.is_dir(n), forest.is_open(n), forest.parent(n))
            };
            if inward {
                if is_dir && !open {
                    tree.set_open_row(ev, r, true);
                } else if is_dir
                    && r < last
                    && tree
                        .entry(r + 1)
                        .is_some_and(|c| tree.forest.borrow().parent(c) == Some(n))
                {
                    tree.go(ev, r + 1, op);
                }
            } else if is_dir && open {
                tree.set_open_row(ev, r, false);
            } else if let Some(parent) = parent {
                // The parent's row is the nearest above at a lower depth.
                let depth = tree.forest.borrow().depth(n);
                let rows = tree.rows.borrow();
                let forest = tree.forest.borrow();
                let up = rows[..r]
                    .iter()
                    .rposition(|&m| forest.depth(m) < depth)
                    .filter(|&i| rows[i] == parent);
                drop((rows, forest));
                if let Some(up) = up {
                    tree.go(ev, up, op);
                }
            }
        }
        Key::Space if !k.repeat => {
            if let Some(r) = here {
                let op = if primary || tree.mode == super::SelectMode::Multi {
                    SelectOp::Toggle
                } else {
                    SelectOp::Replace
                };
                tree.select_row(ev, r, op);
            }
        }
        Key::Enter if !k.repeat => {
            if let Some(r) = here {
                let (is_dir, open) = tree.entry(r).map_or((false, false), |n| {
                    let forest = tree.forest.borrow();
                    (forest.is_dir(n), forest.is_open(n))
                });
                if is_dir {
                    tree.set_open_row(ev, r, !open);
                } else {
                    tree.activate(ev, r);
                }
            }
        }
        Key::A if primary => tree.select_all(ev),
        _ => {
            let Some(c) = k.logical.filter(|c| !c.is_control() && !primary && !m.alt) else {
                return false;
            };
            if let Some(to) = next_starting_with(tree, here, c) {
                tree.go(ev, to, Some(SelectOp::Replace));
            }
        }
    }
    true
}

/// The next row after `from` (wrapping) whose label starts with `c`, case
/// aside.
fn next_starting_with(tree: &Tree, from: Option<usize>, c: char) -> Option<usize> {
    let rows = tree.rows.borrow();
    let forest = tree.forest.borrow();
    let count = rows.len();
    let start = from.map_or(0, |r| r + 1);
    (0..count).map(|k| (start + k) % count).find(|&i| {
        forest
            .label(rows[i])
            .chars()
            .next()
            .is_some_and(|first| first.to_lowercase().eq(c.to_lowercase()))
    })
}
