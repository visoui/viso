//! Alerts, confirmations and action sheets in a line.
//!
//! [`alert`], [`confirm`] and [`action_sheet`] build a dialog; awaited in a
//! task, they show it over the window and finish with its answer. Each
//! system draws its own ([`viso::widgets::DialogStyle::native`]): iOS's
//! cards and rising sheet, macOS's compact alert, Material 3's dialog and
//! bottom sheet.
//!
//! ```no_run
//! use viso::prelude::*;
//! use viso::dialog::{action_sheet, confirm};
//!
//! fn delete(ev: &mut EventCx<'_>) {
//!     ev.spawn_then(
//!         confirm("Delete the album?")
//!             .message("Its 24 photos go with it.")
//!             .destructive("Delete"),
//!         |_cx, yes| if yes { /* delete it */ },
//!     );
//! }
//!
//! fn photo(ev: &mut EventCx<'_>) {
//!     ev.spawn_then(
//!         action_sheet(["Take Photo", "Choose from Library", "Remove Photo"])
//!             .destructive(2),
//!         |_cx, picked| match picked {
//!             Some(0) => { /* the camera */ }
//!             Some(1) => { /* the library */ }
//!             Some(_) => { /* remove it */ }
//!             None => {}
//!         },
//!     );
//! }
//! ```
//!
//! A window shows one dialog at a time, in the order they were asked; the
//! ones asked meanwhile wait. Escape cancels any (an alert's is its OK), and
//! a cancelled confirmation finishes `false`, an action sheet `None`.
//! Dropping the task withdraws its dialog. `.vs` asks the same through
//! `viso::dialog`'s `alert`, `confirm` and `action_sheet`.

pub use viso_ui::dialog::{
    ActionSheetDialog, AlertDialog, ConfirmDialog, action_sheet, alert, confirm,
};

use std::collections::VecDeque;

use viso_ui::dialog::{Request, take_asked};
use viso_ui::{BindingTable, BuildCx, DirtyClass, EffectStore, NodeId, NodeStore, StateStore};
use viso_widgets::{DialogRoom, DialogStyle, ShownDialog};

thread_local! {
    /// The look the windows of this thread draw dialogs in, in place of the
    /// system's: a test's.
    pub(crate) static STYLE: std::cell::Cell<Option<DialogStyle>> =
        const { std::cell::Cell::new(None) };
}

/// The look this thread's windows draw dialogs in.
pub(crate) fn style() -> DialogStyle {
    STYLE.get().unwrap_or_else(DialogStyle::native)
}

/// The dialogs a window shows: the one showing and those waiting their
/// turn.
#[derive(Default)]
pub(crate) struct Dialogs {
    waiting: VecDeque<Request>,
    shown: Option<ShownDialog>,
}

impl Dialogs {
    /// Takes the asks the window's tasks made as they ran; returns whether
    /// there were any, so the window draws a frame to show them.
    pub(crate) fn take_asked(&mut self) -> bool {
        let mut asked = Vec::new();
        take_asked(&mut asked);
        let any = !asked.is_empty();
        self.waiting.extend(asked);
        any
    }

    /// Whether one shows or waits.
    pub(crate) fn is_busy(&self) -> bool {
        self.shown.is_some() || !self.waiting.is_empty()
    }

    /// Whether the window must draw another frame for them: one is on its
    /// way out, its root to be let go of and the next shown.
    pub(crate) fn wants_frame(&self) -> bool {
        self.shown.as_ref().is_some_and(ShownDialog::is_closing)
    }

    /// Answers and lets go of the dialog showing once it is done, and shows
    /// the next waiting one under `root`, drawn as `style` in `room`.
    #[allow(clippy::too_many_arguments)]
    pub(crate) fn update(
        &mut self,
        store: &mut NodeStore,
        states: &mut StateStore,
        bindings: &mut BindingTable,
        effects: &mut EffectStore,
        root: NodeId,
        style: DialogStyle,
        room: DialogRoom,
    ) {
        if let Some(shown) = &mut self.shown
            && shown.update(store)
        {
            store.free_tree(shown.root(), effects, &mut Vec::new());
            // The window's semantics lose the dialog.
            store.mark_dirty(root, DirtyClass::SEMANTICS);
            self.shown = None;
        }
        if self.shown.is_some() {
            return;
        }
        // A dialog whose task is gone is never shown.
        self.waiting.retain(|r| !r.is_withdrawn());
        let Some(request) = self.waiting.pop_front() else {
            return;
        };
        let shown = {
            let mut cx = BuildCx::with_parent(store, states, bindings, root);
            ShownDialog::build(&mut cx, request, style, room)
        };
        shown.present(store);
        self.shown = Some(shown);
    }
}
