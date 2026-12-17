//! The [`SplitButton`]: a button running its main action, joined to a
//! chevron that opens a list of the others.
//!
//! The main half runs its action on a click, Enter or Space; the chevron
//! half runs the one that opens or closes the list. Every key on either half
//! is offered to the split button's key hook first, which is how Down on the
//! main half opens the list too. Both halves are focusable buttons, the
//! chevron named "More actions". The widgets' `SplitButton` opens a popup
//! list of its items from it, and the view's `SplitButton` node the menu its
//! items gather into.
//!
//! ```
//! use viso_ui::split_button::split_button;
//! use viso_ui::{SemanticProjector, BuildCx, BindingTable, NodeStore, StateStore, TextEdits, VirtualLists};
//!
//! let save = split_button("Save").on_click(|_ev| {}).on_more(|_ev| {});
//!
//! let mut store = NodeStore::new();
//! let mut states = StateStore::new();
//! let mut bindings = BindingTable::new();
//! let mut lists = VirtualLists::new();
//! let mut text_edits = TextEdits::new();
//! let mut projectors = SemanticProjector::new();
//! let mut cx = BuildCx::with_reactive(&mut store, &mut states, &mut bindings, &mut lists, &mut text_edits, &mut projectors);
//! let parts = save.build_parts(&mut cx);
//! assert_ne!(parts.main.node, parts.more.node);
//! ```

use std::cell::RefCell;
use std::rc::Rc;

use crate::press::{Action, Flat, FlatLook, action, flat_button_keys, stack};
use crate::{Align, Axis, BuildCx, EventCx, Inset, NodeId, Role, Semantics};

/// What the chevron half is named for assistive technology.
pub const MORE_LABEL: &str = "More actions";

/// A hook offered each key event on either half first: it returns whether
/// it took the event.
pub type Keys = Rc<RefCell<dyn FnMut(&mut EventCx<'_>) -> bool>>;

/// A main action beside a chevron opening the others. See the
/// [module docs](self).
pub struct SplitButton {
    caption: String,
    main: Action,
    more: Action,
    keys: Keys,
}

/// A split button captioned `caption`, its halves running nothing yet.
pub fn split_button(caption: impl Into<String>) -> SplitButton {
    SplitButton {
        caption: caption.into(),
        main: action(|_| {}),
        more: action(|_| {}),
        keys: Rc::new(RefCell::new(|_: &mut EventCx<'_>| false)),
    }
}

/// A built split button: its row and its two halves.
#[derive(Debug, Clone, Copy)]
pub struct SplitParts {
    /// The row holding both halves.
    pub root: NodeId,
    /// The main half.
    pub main: Flat,
    /// The chevron half.
    pub more: Flat,
}

impl SplitButton {
    /// Run `handler` when the main half is pressed.
    pub fn on_click(mut self, handler: impl FnMut(&mut EventCx<'_>) + 'static) -> Self {
        self.main = action(handler);
        self
    }

    /// Run `handler` when the chevron half is pressed.
    pub fn on_more(mut self, handler: impl FnMut(&mut EventCx<'_>) + 'static) -> Self {
        self.more = action(handler);
        self
    }

    /// Offer each key event on either half to `keys` first; it returns
    /// whether it took the event.
    pub fn keys(mut self, keys: impl FnMut(&mut EventCx<'_>) -> bool + 'static) -> Self {
        self.keys = Rc::new(RefCell::new(keys));
        self
    }

    /// Builds both halves in a row, returning them.
    pub fn build_parts(&self, cx: &mut BuildCx<'_>) -> SplitParts {
        let pad = |across: f32| Inset {
            left: across,
            top: 6.0,
            right: across,
            bottom: 6.0,
        };
        let main_look = FlatLook {
            padding: pad(14.0),
            ..FlatLook::primary()
        };
        let more_look = FlatLook {
            padding: pad(8.0),
            ..FlatLook::primary()
        };
        let mut halves = None;
        let root = cx.flex(stack(Axis::Row, 1.0, Align::Stretch), |cx| {
            let keys = Rc::clone(&self.keys);
            let main = flat_button_keys(
                cx,
                &self.caption,
                main_look,
                Role::Button,
                Rc::clone(&self.main),
                move |ev| (keys.borrow_mut())(ev),
            );
            let keys = Rc::clone(&self.keys);
            let more = flat_button_keys(
                cx,
                "▾",
                more_look,
                Role::Button,
                Rc::clone(&self.more),
                move |ev| (keys.borrow_mut())(ev),
            );
            cx.semantics(
                more.node,
                Semantics::role(Role::Button).with_label(MORE_LABEL),
            );
            halves = Some((main, more));
        });
        cx.semantics(root, Semantics::role(Role::Group));
        let (main, more) = halves.expect("built");
        SplitParts {
            root: root.id(),
            main,
            more,
        }
    }
}
