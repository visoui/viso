//! `viso::dialog`: an alert, a confirmation and an action sheet, awaited in
//! a line. Each takes a prelude record whose fields past the first default:
//!
//! ```viso
//! await alert({ title: "Saved" })
//! if await confirm({ title: "Delete the album?", action: "Delete", destructive: true }) { .. }
//! let picked = await action_sheet({ options: ["Take Photo", "Choose Photo"] })
//! ```
//!
//! `confirm` finishes with whether the action was taken, `action_sheet`
//! with the index of the option picked (none when cancelled). The host
//! shows one dialog at a time, in the order asked, drawn the platform's
//! way; a task that goes while its dialog shows takes it with it.

use alloc::boxed::Box;
use alloc::string::String;
use alloc::vec::Vec;
use core::future::Future;
use core::pin::Pin;

use crate::native::{NativeLibrary, NativeValue, SchemaTy};
use crate::value::{Agg, Fields, Value};

/// What `alert` shows: a title, a message under it and its button.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct AlertDialog {
    pub title: String,
    /// Empty for none.
    pub message: String,
    /// The button's label; empty for the system's "OK".
    pub action: String,
}

/// What `confirm` asks: a title, a message, its action and a way out.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ConfirmDialog {
    pub title: String,
    /// Empty for none.
    pub message: String,
    /// The action's label; empty for the system's "OK".
    pub action: String,
    /// The way out's label; empty for the system's "Cancel".
    pub cancel: String,
    /// Whether the action destroys something, which the system marks.
    pub destructive: bool,
}

/// What `action_sheet` offers: its options under an optional title, and a
/// way out.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ActionSheet {
    pub options: Vec<String>,
    /// Empty for none.
    pub title: String,
    /// Empty for none.
    pub message: String,
    /// The option that destroys something, which the system marks.
    pub destructive: Option<usize>,
    /// The way out's label; empty for the system's "Cancel".
    pub cancel: String,
}

/// A dialog a view asked for.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum DialogAsk {
    Alert(AlertDialog),
    Confirm(ConfirmDialog),
    ActionSheet(ActionSheet),
}

/// The host service the dialog natives reach, installed on a
/// [`Vm`](crate::Vm) as a `Box<dyn Dialogs>`.
pub trait Dialogs {
    /// Shows `ask` once those asked before it are answered, and finishes
    /// with the button taken: an alert's is `0`, a confirmation's action
    /// `0`, an action sheet's option its index; `None` when cancelled.
    /// Dropping the future withdraws the ask.
    fn ask(&mut self, ask: DialogAsk) -> Pin<Box<dyn Future<Output = Option<usize>>>>;
}

fn text(value: &Value) -> Option<String> {
    String::from_value(value)
}

fn str_value(s: String) -> Value {
    s.into_value()
}

impl NativeValue for AlertDialog {
    const TY: SchemaTy = SchemaTy::Prelude("AlertDialog");

    fn from_value(value: &Value) -> Option<AlertDialog> {
        let Value::Agg(agg) = value else {
            return None;
        };
        let [title, message, action] = &agg.fields[..] else {
            return None;
        };
        Some(AlertDialog {
            title: text(title)?,
            message: text(message)?,
            action: text(action)?,
        })
    }

    fn into_value(self) -> Value {
        Value::Agg(Agg::new(
            0,
            Fields::from([
                str_value(self.title),
                str_value(self.message),
                str_value(self.action),
            ]),
        ))
    }
}

impl NativeValue for ConfirmDialog {
    const TY: SchemaTy = SchemaTy::Prelude("ConfirmDialog");

    fn from_value(value: &Value) -> Option<ConfirmDialog> {
        let Value::Agg(agg) = value else {
            return None;
        };
        let [title, message, action, cancel, destructive] = &agg.fields[..] else {
            return None;
        };
        Some(ConfirmDialog {
            title: text(title)?,
            message: text(message)?,
            action: text(action)?,
            cancel: text(cancel)?,
            destructive: bool::from_value(destructive)?,
        })
    }

    fn into_value(self) -> Value {
        Value::Agg(Agg::new(
            0,
            Fields::from([
                str_value(self.title),
                str_value(self.message),
                str_value(self.action),
                str_value(self.cancel),
                self.destructive.into_value(),
            ]),
        ))
    }
}

impl NativeValue for ActionSheet {
    const TY: SchemaTy = SchemaTy::Prelude("ActionSheet");

    fn from_value(value: &Value) -> Option<ActionSheet> {
        let Value::Agg(agg) = value else {
            return None;
        };
        let [options, title, message, destructive, cancel] = &agg.fields[..] else {
            return None;
        };
        let destructive = Option::<i64>::from_value(destructive)?;
        Some(ActionSheet {
            options: Vec::from_value(options)?,
            title: text(title)?,
            message: text(message)?,
            // An index past the options marks none.
            destructive: destructive.and_then(|i| usize::try_from(i).ok()),
            cancel: text(cancel)?,
        })
    }

    fn into_value(self) -> Value {
        Value::Agg(Agg::new(
            0,
            Fields::from([
                self.options.into_value(),
                str_value(self.title),
                str_value(self.message),
                self.destructive.map(|i| i as i64).into_value(),
                str_value(self.cancel),
            ]),
        ))
    }
}

/// The dialog natives.
pub static DIALOG: NativeLibrary = NativeLibrary {
    path: "viso::dialog",
    version: 1,
    functions: &[
        crate::native!(task "alert" async |cx, alert: AlertDialog| -> () {
            let asked = cx.service::<Box<dyn Dialogs>>()?.ask(DialogAsk::Alert(alert));
            Ok(async move {
                asked.await;
                Ok(())
            })
        }),
        crate::native!(task "confirm" async |cx, confirm: ConfirmDialog| -> bool {
            let asked = cx.service::<Box<dyn Dialogs>>()?.ask(DialogAsk::Confirm(confirm));
            Ok(async move { Ok(asked.await == Some(0)) })
        }),
        crate::native!(task "action_sheet" async |cx, sheet: ActionSheet| -> Option<i64> {
            let asked = cx.service::<Box<dyn Dialogs>>()?.ask(DialogAsk::ActionSheet(sheet));
            Ok(async move { Ok(asked.await.map(|i| i as i64)) })
        }),
    ],
    types: &[],
    traits: &[],
    derives: &[],
    widgets: &[],
    session: None,
};

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_records_round_trip_through_values() {
        let sheet = ActionSheet {
            options: alloc::vec!["Take".into(), "Delete".into()],
            title: "Photo".into(),
            destructive: Some(1),
            ..ActionSheet::default()
        };
        assert_eq!(
            ActionSheet::from_value(&sheet.clone().into_value()),
            Some(sheet)
        );
        let confirm = ConfirmDialog {
            title: "Delete?".into(),
            destructive: true,
            ..ConfirmDialog::default()
        };
        assert_eq!(
            ConfirmDialog::from_value(&confirm.clone().into_value()),
            Some(confirm)
        );
    }
}
