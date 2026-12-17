//! Building a menu: its anchor, its panels and their rows, once.

use std::cell::OnceCell;
use std::rc::Rc;

use viso_ui::menu::{
    Columns, Level, MenuState, MenuStyle, RowSpec, announce_expanded, beside, hang_panel,
    panel_look, panel_strut, row, rule,
};
use viso_ui::{
    Align, AnchorAlign, Anchoring, Axis, BuildCx, Component, FlexStyle, Handle, Length, Side,
    Sizing, StateValue,
};

use super::{Close, MenuEntry};

/// The menu state the handlers built before it reach.
type Shared = Rc<OnceCell<Rc<MenuState>>>;

/// Run `f` with the menu state, once it exists.
fn with(shared: &Shared, f: impl FnOnce(&MenuState)) {
    if let Some(state) = shared.get() {
        f(state);
    }
}

/// Build a menu hanging off `anchor`: a press on it, or Enter, Space, Up or
/// Down while it has the focus, opens it.
pub(super) fn menu_button(
    cx: &mut BuildCx<'_>,
    entries: &[MenuEntry],
    anchor: Option<&dyn Fn(&mut BuildCx<'_>)>,
    style: &MenuStyle,
    on_close: Option<Close>,
) -> Rc<MenuState> {
    let shared: Shared = Rc::new(OnceCell::new());
    let mut levels = Vec::new();
    let mut button = None;
    cx.flex(
        FlexStyle {
            axis: Axis::Column,
            align: Align::Stretch,
            size: FIT,
            ..FlexStyle::default()
        },
        |cx| {
            let held = cx.flex(
                FlexStyle {
                    size: FIT,
                    ..FlexStyle::default()
                },
                |cx| {
                    if let Some(anchor) = anchor {
                        anchor(cx);
                    }
                },
            );
            level(
                cx,
                entries,
                None,
                held,
                style.placement,
                style,
                &shared,
                &mut levels,
            );
            button = Some(held);
        },
    );
    let button = button.expect("the anchor is built");
    let levels: Vec<Level> = levels.into_iter().map(|l| l.expect("built")).collect();
    let open = levels[0].open;
    cx.focusable(button, true);
    cx.semantics(button, viso_ui::Semantics::role(viso_ui::Role::Button));
    announce_expanded(cx, button.id(), open);
    let s = Rc::clone(&shared);
    cx.on_pointer(button, move |ev| with(&s, |state| state.anchor_pointer(ev)));
    let s = Rc::clone(&shared);
    cx.on_key(button, move |ev| with(&s, |state| state.anchor_key(ev)));
    finish(shared, levels, on_close)
}

/// Build `content` opening a menu at a press that asks for one.
pub(super) fn context_region(
    cx: &mut BuildCx<'_>,
    entries: &[MenuEntry],
    content: Option<&dyn Fn(&mut BuildCx<'_>)>,
    size: Sizing,
    style: &MenuStyle,
    on_close: Option<Close>,
) -> Rc<MenuState> {
    let shared: Shared = Rc::new(OnceCell::new());
    let mut levels = Vec::new();
    let how = Anchoring {
        side: Side::End,
        align: AnchorAlign::Start,
        gap: 0.0,
        ..style.placement
    };
    let held = cx.flex(
        FlexStyle {
            axis: Axis::Column,
            align: Align::Stretch,
            size,
            ..FlexStyle::default()
        },
        |cx| {
            // The content, in a box as big as the region the menu opens on.
            let body = cx.flex(
                FlexStyle {
                    axis: Axis::Column,
                    align: Align::Stretch,
                    size: Sizing::fill(),
                    ..FlexStyle::default()
                },
                |cx| {
                    if let Some(content) = content {
                        content(cx);
                    }
                },
            );
            level(cx, entries, None, body, how, style, &shared, &mut levels);
        },
    );
    let levels: Vec<Level> = levels.into_iter().map(|l| l.expect("built")).collect();
    cx.long_pressable(held, true);
    let s = Rc::clone(&shared);
    cx.on_pointer(held, move |ev| with(&s, |state| state.context_pointer(ev)));
    let s = Rc::clone(&shared);
    cx.on_key(held, move |ev| with(&s, |state| state.context_key(ev)));
    finish(shared, levels, on_close)
}

/// Build the menu of `entries` hanging off `title`, a menu bar's, the way
/// `how` says; the bar opens and closes it.
pub(super) fn bar_menu(
    cx: &mut BuildCx<'_>,
    entries: &[MenuEntry],
    title: Handle,
    how: Anchoring,
    style: &MenuStyle,
    on_close: Option<Close>,
) -> Rc<MenuState> {
    let shared: Shared = Rc::new(OnceCell::new());
    let mut levels = Vec::new();
    level(cx, entries, None, title, how, style, &shared, &mut levels);
    let levels: Vec<Level> = levels.into_iter().map(|l| l.expect("built")).collect();
    finish(shared, levels, on_close)
}

fn finish(shared: Shared, levels: Vec<Level>, on_close: Option<Close>) -> Rc<MenuState> {
    let state = Rc::new(MenuState::new(levels, on_close));
    let _ = shared.set(Rc::clone(&state));
    state
}

const FIT: Sizing = Sizing {
    width: Length::Fit,
    height: Length::Fit,
};

/// Build the panel of `entries` against `anchor` the way `how` says, its
/// submenus inside it, and note it and them in `levels`; returns its level.
#[allow(clippy::too_many_arguments)]
fn level(
    cx: &mut BuildCx<'_>,
    entries: &[MenuEntry],
    parent: Option<(usize, usize)>,
    anchor: Handle,
    how: Anchoring,
    style: &MenuStyle,
    shared: &Shared,
    levels: &mut Vec<Option<Level>>,
) -> usize {
    let index = levels.len();
    levels.push(None);
    let open = cx.state(StateValue::Bool(false));
    let items = || {
        entries.iter().filter_map(|e| match e {
            MenuEntry::Item(item) => Some(item),
            MenuEntry::Separator => None,
        })
    };
    let columns = Columns {
        mark: items().any(|i| i.mark.is_some()),
        icon: items().any(|i| i.icon.is_some()),
    };
    let mut rows = Vec::new();
    let panel = cx.flex(panel_look(style), |cx| {
        panel_strut(cx, style);
        let mut section = 0;
        let mut subs = Vec::new();
        for entry in entries {
            match entry {
                MenuEntry::Separator => {
                    rule(cx, style);
                    section += 1;
                }
                MenuEntry::Item(item) => {
                    let at = rows.len();
                    let icon = item.icon.as_ref().map(|icon| {
                        move |cx: &mut BuildCx<'_>| {
                            icon.build(cx);
                        }
                    });
                    let spec = RowSpec {
                        label: &item.label,
                        shortcut: item.shortcut.as_deref(),
                        mark: item.mark,
                        enabled: item.enabled,
                        icon: icon.as_ref().map(|f| f as &dyn Fn(&mut BuildCx<'_>)),
                        pick: item.pick.clone(),
                        submenu: !item.entries.is_empty(),
                    };
                    let (row, node) = row(cx, &spec, style, columns, section);
                    let s = Rc::clone(shared);
                    cx.on_pointer(node, move |ev| {
                        with(&s, |state| state.row_pointer(ev, index, at));
                    });
                    rows.push(row);
                    if !item.entries.is_empty() {
                        subs.push((at, node, item));
                    }
                }
            }
        }
        for (at, node, item) in subs {
            let sub = level(
                cx,
                &item.entries,
                Some((index, at)),
                node,
                beside(style),
                style,
                shared,
                levels,
            );
            rows[at].sub = Some(sub);
            let sub_open = match &levels[sub] {
                Some(l) => l.open,
                None => unreachable!("a level is noted when built"),
            };
            announce_expanded(cx, node.id(), sub_open);
        }
    });
    hang_panel(cx, panel, anchor, how, style, parent.is_none());
    let s = Rc::clone(shared);
    cx.on_key(panel, move |ev| {
        with(&s, |state| state.panel_key(ev, index))
    });
    if parent.is_none() {
        let s = Rc::clone(shared);
        cx.on_pointer(panel, move |ev| with(&s, |state| state.panel_pointer(ev)));
    }
    levels[index] = Some(Level {
        panel: panel.id(),
        rows,
        parent,
        open,
    });
    index
}
