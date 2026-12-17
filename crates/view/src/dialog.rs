//! The dialogs the `viso::dialog` natives ask for: each goes to the window
//! whose task polled it, as a Rust task's `confirm` does.

use std::future::Future;
use std::pin::Pin;

use viso_behavior::dialog::{DialogAsk, Dialogs};
use viso_ui::dialog::{self, ActionSheet, Alert, Ask, Confirm};

/// The dialog service every view host gets.
pub(crate) fn service() -> Box<dyn Dialogs> {
    Box::new(Asker)
}

struct Asker;

impl Dialogs for Asker {
    fn ask(&mut self, ask: DialogAsk) -> Pin<Box<dyn Future<Output = Option<usize>>>> {
        let ask = match ask {
            DialogAsk::Alert(a) => Ask::Alert(Alert {
                title: a.title,
                message: a.message,
                action: a.action,
            }),
            DialogAsk::Confirm(c) => Ask::Confirm(Confirm {
                title: c.title,
                message: c.message,
                action: c.action,
                cancel: c.cancel,
                destructive: c.destructive,
            }),
            DialogAsk::ActionSheet(s) => Ask::ActionSheet(ActionSheet {
                title: s.title,
                message: s.message,
                options: s.options,
                destructive: s.destructive,
                cancel: s.cancel,
            }),
        };
        Box::pin(dialog::ask(ask))
    }
}
