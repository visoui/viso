//! A tab's input: a click, Enter or Space shows its panel, Left and Right
//! the panel beside it; a drag carries the panel to another group, a hint
//! over where it would land.
//!
//! The pointer is hit against the tab groups the last build left, where
//! they are on screen: over a group's strip the panel joins the group, over
//! its middle too, and near one of its edges it splits the group, the panel on
//! that side. A drop edits the tree and has the structure built again; the
//! hint follows the pointer through a cell a structure hook reads.

use std::cell::Cell;
use std::rc::Rc;

use crate::{
    BuildCx, ControlHandle, Controls, EventCx, Handle, Key, PointerButtons, PointerPhase, Rect,
    StateValue,
};

use super::DockHandle;
use super::command::{DockParts, part_index};
use super::tree::{DropPart, PanelKey};

/// How far the pointer goes from its press before a press becomes a drag.
const SLOP: f32 = 4.0;

/// The share of a group's shorter side, in from each edge, that splits it.
const EDGE_BAND: f32 = 0.25;

/// Wires the tab `tab` of panel `key`.
pub(super) fn wire_tab(cx: &mut BuildCx<'_>, tab: Handle, key: PanelKey, me: DockHandle) {
    let id = tab.id();
    // Where the primary press went down, and whether it has become a drag.
    let press: Rc<Cell<Option<(f32, f32)>>> = Rc::default();
    let dragging: Rc<Cell<bool>> = Rc::default();
    cx.on_pointer(tab, move |ev| {
        let Some(&p) = ev.pointer() else { return };
        match p.phase {
            PointerPhase::Down if p.buttons.contains(PointerButtons::PRIMARY) => {
                press.set(Some((p.x, p.y)));
                dragging.set(false);
                ev.capture_pointer(id);
                ev.request_focus(id);
                ev.stop_propagation();
            }
            PointerPhase::Move if p.buttons.contains(PointerButtons::PRIMARY) => {
                let Some((x0, y0)) = press.get() else { return };
                if !dragging.get() {
                    if (p.x - x0).hypot(p.y - y0) < SLOP {
                        return;
                    }
                    dragging.set(true);
                }
                let Some(parts) = ev.control::<DockParts>(me.id()) else {
                    return;
                };
                let at = landing(ev, &parts, key, p.x, p.y)
                    .map_or(-1, |(zone, part, _)| zone as i32 * 8 + part_index(part));
                if ev.get(parts.hint_at) != Some(StateValue::Int(at)) {
                    ev.set(parts.hint_at, StateValue::Int(at));
                }
            }
            PointerPhase::Up if p.released(PointerButtons::PRIMARY) => {
                if press.take().is_none() {
                    return;
                }
                ev.release_pointer();
                let Some(parts) = ev.control::<DockParts>(me.id()) else {
                    return;
                };
                if dragging.replace(false) {
                    ev.set(parts.hint_at, StateValue::Int(-1));
                    if let Some((_, part, target)) = landing(ev, &parts, key, p.x, p.y)
                        && parts.edit(ev, |tree| tree.dock(key, target, part))
                    {
                        parts.report(ev);
                    }
                } else if parts.select(ev, key) {
                    parts.report(ev);
                }
            }
            _ => {}
        }
    });
    cx.on_key(tab, move |ev| {
        let Some(&k) = ev.key() else { return };
        if !k.pressed {
            return;
        }
        let Some(parts) = ev.control::<DockParts>(me.id()) else {
            return;
        };
        let to = match k.key {
            Key::Enter | Key::Space => Some(key),
            Key::Left | Key::Right => {
                let state = parts.state.borrow();
                super::build::group_of(&state.tree.root, key).and_then(|(panels, _)| {
                    let at = panels.iter().position(|&p| p == key)?;
                    let next = if k.key == Key::Right {
                        at + 1
                    } else {
                        at.checked_sub(1)?
                    };
                    panels.get(next).copied()
                })
            }
            _ => None,
        };
        let Some(to) = to else { return };
        ev.stop_propagation();
        if to != key
            && let Some(tab) = parts.state.borrow().skeleton.tabs.get(&to)
        {
            ev.request_focus(tab.tab);
        }
        if parts.select(ev, to) {
            parts.report(ev);
        }
    });
}

/// Where a panel `key` dropped at `(x, y)` lands: the group, the part of it,
/// and a panel of it other than `key` to dock beside. `None` over no group,
/// over the panel's own group when it is alone there, and over the strip or
/// the middle of its own group, where it would stay as it is.
fn landing(
    ev: &EventCx<'_>,
    parts: &DockParts,
    key: PanelKey,
    x: f32,
    y: f32,
) -> Option<(usize, DropPart, PanelKey)> {
    let state = parts.state.borrow();
    for (i, zone) in state.skeleton.zones.iter().enumerate() {
        let Some(rect) = ev.rect_of(zone.node) else {
            continue;
        };
        if !inside(rect, x, y) {
            continue;
        }
        let target = zone.panels.iter().copied().find(|&p| p != key)?;
        let on_strip = zone
            .strip
            .and_then(|strip| ev.rect_of(strip))
            .is_some_and(|r| inside(r, x, y));
        let part = if on_strip {
            DropPart::TabBar
        } else {
            part_at(rect, x, y)
        };
        let own = zone.panels.contains(&key);
        if own && matches!(part, DropPart::Center | DropPart::TabBar) {
            return None;
        }
        return Some((i, part, target));
    }
    None
}

fn inside(r: Rect, x: f32, y: f32) -> bool {
    x >= r.x && x < r.x + r.w && y >= r.y && y < r.y + r.h
}

/// The part of `rect` `(x, y)`, inside it, is over: the edge band it is
/// deepest into, or the middle.
pub(super) fn part_at(rect: Rect, x: f32, y: f32) -> DropPart {
    let band = EDGE_BAND * rect.w.min(rect.h);
    let depths = [
        (x - rect.x, DropPart::Left),
        (rect.x + rect.w - x, DropPart::Right),
        (y - rect.y, DropPart::Top),
        (rect.y + rect.h - y, DropPart::Bottom),
    ];
    depths
        .into_iter()
        .filter(|&(depth, _)| depth < band)
        .min_by(|a, b| a.0.total_cmp(&b.0))
        .map_or(DropPart::Center, |(_, part)| part)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn rect() -> Rect {
        Rect {
            x: 0.0,
            y: 0.0,
            w: 400.0,
            h: 200.0,
        }
    }

    #[test]
    fn the_edge_bands_split_and_the_middle_joins() {
        assert_eq!(part_at(rect(), 10.0, 100.0), DropPart::Left);
        assert_eq!(part_at(rect(), 395.0, 100.0), DropPart::Right);
        assert_eq!(part_at(rect(), 200.0, 5.0), DropPart::Top);
        assert_eq!(part_at(rect(), 200.0, 190.0), DropPart::Bottom);
        assert_eq!(part_at(rect(), 200.0, 100.0), DropPart::Center);
        // The band is a share of the shorter side, the same on both axes.
        assert_eq!(part_at(rect(), 60.0, 100.0), DropPart::Center);
        assert_eq!(part_at(rect(), 40.0, 100.0), DropPart::Left);
    }

    #[test]
    fn a_corner_goes_to_the_edge_it_is_deepest_past() {
        assert_eq!(part_at(rect(), 5.0, 30.0), DropPart::Left);
        assert_eq!(part_at(rect(), 30.0, 5.0), DropPart::Top);
    }
}
