//! Turning the tree into nodes: building the structure again after the tree
//! changed shape, showing the tabs as the tree selects and titles them, and
//! laying the drop hint over where a dragged tab would land.
//!
//! Each runs from a structure hook on the dock's node, in the frame the cell
//! it reads changed: [`rebuild`] from the cell a structural edit bumps,
//! [`show`] from the one a selection or a title bumps, [`show_hint`] from the
//! one a tab drag writes as the pointer moves.

use crate::press::line;
use crate::structure::StructureCx;
use crate::{
    AbsoluteInsets, BuildCx, ColorToken, DirtyClass, NodeId, NodeStore, Placement, Role,
    SemanticState, Semantics, Sizing, Span, StateValue,
};

use super::build::{TAB_TEXT, selected};
use super::command::{DockParts, DockState, part_of};
use super::semantics;
use super::tree::DropPart;

/// Builds the dock's structure again from its tree: parks every panel's
/// host on the shelf, frees what the last build made, and builds the splits,
/// the tab groups and the floating panels anew, each group taking its
/// panels' hosts back.
pub(super) fn rebuild(s: &mut StructureCx<'_>, parts: &DockParts) {
    let frame = parts.frame;
    let mut scratch = Vec::new();
    let retired = {
        let mut state = parts.state.borrow_mut();
        // A panel given no title takes its node's name, as at the build.
        let DockState { hosts, titles, .. } = &mut *state;
        for &(key, host) in hosts.iter() {
            if !titles.contains_key(&key)
                && let Some(label) = s.store.semantics(host).and_then(|s| s.label.clone())
            {
                titles.insert(key, label);
            }
        }
        std::mem::take(&mut state.retired)
    };
    for host in retired {
        s.store.free_tree(host, &mut *s.effects, &mut scratch);
    }
    let state = parts.state.borrow();
    for &(_, host) in &state.hosts {
        if !s.store.arena().is_live(host) {
            continue;
        }
        let parent = s.store.parent(host);
        if parent != Some(frame.shelf) {
            if let Some(parent) = parent {
                s.store.arena_detach(host);
                s.store.mark_dirty(
                    parent,
                    DirtyClass::MEASURE | DirtyClass::LAYOUT | DirtyClass::PAINT,
                );
            }
            s.store.arena_insert_before(frame.shelf, host, None);
        }
    }
    let old: Vec<NodeId> = s
        .store
        .arena()
        .children(frame.body)
        .chain(
            s.store
                .arena()
                .children(frame.layer)
                .filter(|&n| n != frame.hint),
        )
        .collect();
    for node in old {
        s.store.free_tree(node, &mut *s.effects, &mut scratch);
    }
    let mut skeleton = {
        let mut cx =
            BuildCx::with_parent(s.store, s.states, s.bindings, frame.body).with_lists(s.lists);
        cx.owned(|cx| super::build::skeleton(cx, &state, parts.me))
    };
    {
        let mut cx =
            BuildCx::with_parent(s.store, s.states, s.bindings, frame.layer).with_lists(s.lists);
        cx.owned(|cx| super::build::floats(cx, &state, parts.me, &mut skeleton));
    }
    drop(state);
    parts.state.borrow_mut().skeleton = skeleton;
    s.store.set_hidden(frame.hint, true);
    show(s.store, &parts.state.borrow());
}

/// Shows each tab group's selected panel, its tab lit, the others hidden,
/// every tab titled as the dock's titles say.
pub(super) fn show(store: &mut NodeStore, state: &DockState) {
    for (&key, tab) in &state.skeleton.tabs {
        let on = selected(&state.tree, key);
        let title = semantics::panel_label(&state.titles, key);
        let ink = if on {
            ColorToken::Foreground
        } else {
            ColorToken::Muted
        };
        store.set_text(tab.text, line(&title, TAB_TEXT, ink.rgba()));
        store.set_hidden(tab.lit, !on);
        store.set_hidden(tab.unlit, on);
        store.set_semantics(tab.tab, semantics::tab(&state.titles, key));
        store.set_semantic_state(
            tab.tab,
            SemanticState {
                selected: Some(on),
                ..SemanticState::default()
            },
        );
    }
    for zone in &state.skeleton.zones {
        for &key in &zone.panels {
            if let Some(host) = state.host(key) {
                store.set_hidden(host, !selected(&state.tree, key));
            }
        }
    }
    for &(key, host) in &state.hosts {
        if let Some(mut semantics) = store.semantics(host).cloned() {
            let title = semantics::panel_label(&state.titles, key);
            if semantics.label.as_deref() != Some(title.as_str()) {
                semantics.label = Some(title);
                store.set_semantics(host, semantics);
            }
        }
    }
}

/// Lays the drop hint over the part of the group the dragged tab would land
/// in, or hides it.
pub(super) fn show_hint(s: &mut StructureCx<'_>, parts: &DockParts) {
    let hint = parts.frame.hint;
    let at = match s.states.get(parts.hint_at) {
        Some(StateValue::Int(at)) => at,
        _ => -1,
    };
    let state = parts.state.borrow();
    let zone = usize::try_from(at / 8)
        .ok()
        .filter(|_| at >= 0)
        .and_then(|i| state.skeleton.zones.get(i));
    let Some(zone) = zone else {
        s.store.set_hidden(hint, true);
        return;
    };
    let (z, layer) = (s.store.world(zone.node), s.store.world(parts.frame.layer));
    let (x, y, w, h) = (z.x - layer.x, z.y - layer.y, z.w, z.h);
    let (x, y, w, h) = match part_of(at % 8) {
        DropPart::Left => (x, y, w / 2.0, h),
        DropPart::Right => (x + w / 2.0, y, w / 2.0, h),
        DropPart::Top => (x, y, w, h / 2.0),
        DropPart::Bottom => (x, y + h / 2.0, w, h / 2.0),
        DropPart::Center | DropPart::TabBar => (x, y, w, h),
    };
    s.store.set_placement(
        hint,
        Placement::Absolute(AbsoluteInsets {
            top: Some(Span::dp(y)),
            start: Some(Span::dp(x)),
            ..AbsoluteInsets::NONE
        }),
    );
    s.store.set_fixed_size(hint, Sizing::fixed(w, h));
    s.store.set_hidden(hint, false);
}

/// Titles `title` the panel whose host is `panel`, in the dock it is a panel
/// of: its tab shows the title and the panel is named by it. A node no dock
/// holds yet keeps the title as its accessible label, which a dock adopting
/// it takes.
pub fn retitle(store: &mut NodeStore, panel: NodeId, title: &str) {
    let mut at = store.parent(panel);
    while let Some(node) = at {
        if let Some(parts) = store.control_parts::<DockParts>(node) {
            let key = parts
                .state
                .borrow()
                .hosts
                .iter()
                .find(|&&(_, host)| host == panel)
                .map(|&(key, _)| key);
            if let Some(key) = key {
                let mut state = parts.state.borrow_mut();
                if state.titles.get(&key).map(String::as_str) != Some(title) {
                    state.titles.insert(key, title.to_owned());
                    drop(state);
                    show(store, &parts.state.borrow());
                }
            }
            return;
        }
        at = store.parent(node);
    }
    let semantics = store
        .semantics(panel)
        .cloned()
        .unwrap_or_else(|| Semantics::role(Role::Group));
    store.set_semantics(panel, semantics.with_label(title));
}
