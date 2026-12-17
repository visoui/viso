//! The menu bar: a row of titles, each opening its menu below it.

use std::cell::OnceCell;
use std::rc::Rc;

use viso_ui::menu::{BarState, MenuBarStyle, Start, Title, announce_expanded, title as title_look};
use viso_ui::{
    Align, Axis, BuildCx, Component, Controls, EventCx, FlexStyle, Justify, Length, Role,
    Semantics, Sizing,
};

use super::{MenuItem, build};

/// A row of menus, each under its title. Construct one with [`menu_bar`].
pub struct MenuBar {
    menus: Vec<MenuItem>,
    style: MenuBarStyle,
    /// The handle `build` binds, when the app minted one up front.
    handle: Option<MenuBarHandle>,
}

/// A menu bar with no menus yet.
pub fn menu_bar() -> MenuBar {
    MenuBar {
        menus: Vec::new(),
        style: MenuBarStyle::default(),
        handle: None,
    }
}

impl MenuBar {
    /// Add a menu: `menu`'s label is its title and its items the menu's.
    pub fn menu(mut self, menu: MenuItem) -> Self {
        self.menus.push(menu);
        self
    }

    /// Add `menus`.
    pub fn menus(mut self, menus: impl IntoIterator<Item = MenuItem>) -> Self {
        self.menus.extend(menus);
        self
    }

    /// Replace the whole [`MenuBarStyle`].
    pub fn style(mut self, style: MenuBarStyle) -> Self {
        self.style = style;
        self
    }

    /// Bind `handle`, minted with [`BuildCx::handle`](viso_ui::BuildCx::handle)
    /// before the control is built, so closures declared earlier can drive it.
    pub fn handle(mut self, handle: MenuBarHandle) -> Self {
        self.handle = Some(handle);
        self
    }

    /// Build the control into `cx` and return its handle.
    pub fn build(mut self, cx: &mut BuildCx<'_>) -> MenuBarHandle {
        let handle = *self.handle.get_or_insert_with(|| cx.handle());
        Component::build(&self, cx);
        handle
    }
}

impl Component for MenuBar {
    fn build(&self, cx: &mut BuildCx<'_>) {
        let state = build_bar(cx, self);
        if let Some(bound) = self.handle {
            let row = state.row();
            cx.bind_control(bound.0, row, Rc::new(MenuBarParts(state)));
        }
    }
}

viso_ui::control_handle! {
    /// A handle an application captures to work a built menu bar from its own
    /// handlers.
    ///
    /// `Copy`, an id alone: `build` returns it, or mint one first with
    /// [`BuildCx::handle`](viso_ui::BuildCx::handle) for closures declared
    /// before the control. Once the control is gone, every call is a no-op.
    pub struct MenuBarHandle;
}

impl MenuBarHandle {
    /// Open menu `index`, its first item highlighted, as the keyboard does.
    pub fn open(self, ev: &mut EventCx<'_>, index: usize) {
        if let Some(parts) = ev.control::<MenuBarParts>(self.0) {
            parts.open(ev, index);
        }
    }

    /// Take the keyboard to the bar, as Alt alone or F10 does.
    pub fn focus(self, ev: &mut EventCx<'_>) {
        if let Some(parts) = ev.control::<MenuBarParts>(self.0) {
            parts.focus(ev);
        }
    }

    /// Close its menu and give the focus back.
    pub fn close(self, ev: &mut EventCx<'_>) {
        if let Some(parts) = ev.control::<MenuBarParts>(self.0) {
            parts.close(ev);
        }
    }

    /// The menu that shows.
    pub fn open_menu(self, cx: &impl Controls) -> Option<usize> {
        match cx.control::<MenuBarParts>(self.0) {
            Some(parts) => parts.open_menu(),
            None => None,
        }
    }
}

/// What a built control's handlers and its [`MenuBarHandle`] share.
#[derive(Clone)]
struct MenuBarParts(Rc<BarState>);

impl MenuBarParts {
    /// Open menu `index`, its first item highlighted, as the keyboard does.
    pub fn open(&self, ev: &mut EventCx<'_>, index: usize) {
        if index < self.0.titles().len() {
            self.0.open(ev, index, Some(Start::First), None, true);
        }
    }

    /// Take the keyboard to the bar, as Alt alone or F10 does.
    pub fn focus(&self, ev: &mut EventCx<'_>) {
        self.0.activate(ev);
    }

    /// Close its menu and give the focus back.
    pub fn close(&self, ev: &mut EventCx<'_>) {
        self.0.leave(ev);
    }

    /// The menu that shows.
    pub fn open_menu(&self) -> Option<usize> {
        self.0.open_menu()
    }
}

type Shared = Rc<OnceCell<Rc<BarState>>>;

fn with(shared: &Shared, f: impl FnOnce(&Rc<BarState>)) {
    if let Some(state) = shared.get() {
        f(state);
    }
}

fn build_bar(cx: &mut BuildCx<'_>, bar: &MenuBar) -> Rc<BarState> {
    let style = &bar.style;
    let shared: Shared = Rc::new(OnceCell::new());
    let mut titles = Vec::new();
    let row = cx.flex(
        FlexStyle {
            axis: Axis::Row,
            gap: style.gap,
            padding: style.padding,
            align: Align::Center,
            justify: Justify::Start,
            size: Sizing {
                width: Length::Fill { weight: 1.0 },
                height: Length::Fit,
            },
            style: style.bar,
        },
        |cx| {
            for (index, item) in bar.menus.iter().enumerate() {
                titles.push(title(cx, item, index, style, &shared));
            }
        },
    );
    cx.semantics(row, Semantics::role(Role::MenuBar));
    cx.menu_bar(row);
    let s = Rc::clone(&shared);
    cx.on_key(row, move |ev| with(&s, |state| state.bar_key(ev)));
    let state = BarState::new(row.id(), titles);
    let _ = shared.set(Rc::clone(&state));
    state
}

/// The title of `item`, and its menu below it.
fn title(
    cx: &mut BuildCx<'_>,
    item: &MenuItem,
    index: usize,
    style: &MenuBarStyle,
    shared: &Shared,
) -> Title {
    let look = title_look(cx, &item.label, item.enabled, style);
    let node = look.node;
    let menu = build::bar_menu(
        cx,
        &item.entries,
        node,
        style.menu.placement,
        &style.menu,
        None,
    );
    announce_expanded(cx, node.id(), menu.levels[0].open);
    let s = Rc::clone(shared);
    cx.on_pointer(node, move |ev| {
        with(&s, |state| state.title_pointer(ev, index))
    });
    let s = Rc::clone(shared);
    cx.on_key(node, move |ev| with(&s, |state| state.title_key(ev, index)));
    look.with_menu(menu)
}
