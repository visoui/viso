//! The [`SplitButton`] control — a button running its main action, joined
//! to a chevron that opens a menu of the others.
//!
//! The main half runs `on_click`; the chevron half opens a popup list of the
//! other actions, each a menu item that runs and closes it. Both halves are
//! focusable buttons, the chevron announced as expanded while its list is
//! open; Down on the main half opens the list too.
//!
//! ```
//! use viso_widgets::split_button;
//! use viso_ui::{SemanticProjector, BuildCx, BindingTable, Component, NodeStore, StateStore, TextEdits, VirtualLists};
//!
//! let save = split_button("Save")
//!     .on_click(|_ev| {})
//!     .item("Save as…", |_ev| {})
//!     .item("Save all", |_ev| {});
//!
//! let mut store = NodeStore::new();
//! let mut states = StateStore::new();
//! let mut bindings = BindingTable::new();
//! let mut lists = VirtualLists::new();
//! let mut text_edits = TextEdits::new();
//! let mut projectors = SemanticProjector::new();
//! let mut cx = BuildCx::with_reactive(&mut store, &mut states, &mut bindings, &mut lists, &mut text_edits, &mut projectors);
//! save.build(&mut cx);
//! ```

use std::rc::Rc;

use viso_ui::{
    Align, Axis, BoxStyle, BuildCx, ColorToken, Component, EventCx, Key, Role, Semantics,
};

use super::popup::{PopupHandle, popup};
use super::pressable::{
    Action, FlatLook, action, flat_button, flat_button_keys, pressed_key, stack,
};

/// A main action beside a menu of others. See the [module docs](self).
pub struct SplitButton {
    caption: String,
    on_click: Action,
    items: Vec<(String, Action)>,
}

/// A split button captioned `caption`.
pub fn split_button(caption: impl Into<String>) -> SplitButton {
    SplitButton {
        caption: caption.into(),
        on_click: action(|_| {}),
        items: Vec::new(),
    }
}

impl SplitButton {
    /// Run `handler` when the main half is pressed.
    pub fn on_click(mut self, handler: impl FnMut(&mut EventCx<'_>) + 'static) -> Self {
        self.on_click = action(handler);
        self
    }

    /// Add `caption` to the menu, running `run` when chosen.
    pub fn item(
        mut self,
        caption: impl Into<String>,
        run: impl FnMut(&mut EventCx<'_>) + 'static,
    ) -> Self {
        self.items.push((caption.into(), action(run)));
        self
    }
}

impl Component for SplitButton {
    fn build(&self, cx: &mut BuildCx<'_>) {
        let handle: PopupHandle = cx.handle();
        let (main, chevron) = (FlatLook::primary(), FlatLook::primary());
        let caption = self.caption.clone();
        let on_click = Rc::clone(&self.on_click);
        let items: Rc<[(String, Action)]> = self.items.clone().into();
        popup()
            .handle(handle)
            .anchor(move |cx| {
                let on_click = Rc::clone(&on_click);
                cx.flex(stack(Axis::Row, 1.0, Align::Stretch), |cx| {
                    flat_button_keys(cx, &caption, main, Role::Button, on_click, move |ev| {
                        if pressed_key(ev) == Some(Key::Down) {
                            ev.stop_propagation();
                            handle.open(ev);
                            return true;
                        }
                        false
                    });
                    let flat = flat_button(
                        cx,
                        "▾",
                        chevron,
                        Role::Button,
                        action(move |ev| handle.toggle(ev)),
                    );
                    cx.semantics(
                        flat.node,
                        Semantics::role(Role::Button).with_label("More actions"),
                    );
                });
            })
            .content(move |cx| {
                let menu = cx.flex(stack(Axis::Column, 0.0, Align::Stretch), |cx| {
                    for (caption, run) in items.iter() {
                        let run = Rc::clone(run);
                        let mut look = FlatLook::quiet(ColorToken::Foreground.rgba());
                        look.size.width = viso_ui::Length::fill();
                        look.resting = BoxStyle::NONE;
                        flat_button(
                            cx,
                            caption,
                            look,
                            Role::MenuItem,
                            action(move |ev| {
                                handle.close(ev);
                                (run.borrow_mut())(ev);
                            }),
                        );
                    }
                });
                cx.semantics(menu, Semantics::role(Role::Menu));
            })
            .build(cx);
    }
}
