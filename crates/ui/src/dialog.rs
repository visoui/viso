//! Dialogs asked for in a line: an alert, a confirmation, an action sheet.
//!
//! [`alert`], [`confirm`] and [`action_sheet`] build what a dialog shows;
//! awaited, in a task a handler spawns, they ask the window to show it and
//! finish with the answer: nothing for an alert, whether the action was
//! taken for a confirmation, the option picked for an action sheet (`None`
//! when it was cancelled).
//!
//! ```ignore
//! ev.spawn_then(
//!     confirm("Delete the album?").message("Its photos go too.").destructive("Delete"),
//!     move |cx, yes| if yes { cx.set(albums, ..) },
//! );
//! ```
//!
//! The first poll asks: the ask waits here until the window takes it
//! ([`take_asked`]), shows it, and answers it ([`Request::answer`]), which
//! wakes the task. The facade shows one dialog at a time, in the order they
//! were asked. Dropping the future before it is answered withdraws the ask:
//! a dialog not yet shown is never shown, and one showing closes.

use std::cell::{Cell, RefCell};
use std::future::Future;
use std::pin::Pin;
use std::rc::Rc;
use std::task::{Context, Poll, Waker};

/// What an alert shows: a title, a message under it, and one button.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Alert {
    pub title: String,
    /// Empty for none.
    pub message: String,
    /// The button's label; empty for the system's "OK".
    pub action: String,
}

/// What a confirmation asks: a title, a message, its action and a way out.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Confirm {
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

/// What an action sheet offers: its options under an optional title, and a
/// way out.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ActionSheet {
    /// Empty for none.
    pub title: String,
    /// Empty for none.
    pub message: String,
    pub options: Vec<String>,
    /// The option that destroys something, which the system marks.
    pub destructive: Option<usize>,
    /// The way out's label; empty for the system's "Cancel".
    pub cancel: String,
}

/// A dialog asked for.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Ask {
    Alert(Alert),
    Confirm(Confirm),
    ActionSheet(ActionSheet),
}

/// The answer to an ask: the button taken, `None` when it was cancelled.
/// An alert's button is `0`, a confirmation's action `0`, an action
/// sheet's option its index.
pub type Answer = Option<usize>;

/// Where an ask's answer goes, shared by its future and its request.
#[derive(Default)]
struct Reply {
    answer: Cell<Option<Answer>>,
    waker: RefCell<Option<Waker>>,
}

/// An ask waiting for its answer, as the window takes it.
pub struct Request {
    ask: Ask,
    reply: Rc<Reply>,
}

impl Request {
    /// What to show.
    pub fn ask(&self) -> &Ask {
        &self.ask
    }

    /// Whether the future that asked is gone, so nothing hears the answer.
    pub fn is_withdrawn(&self) -> bool {
        Rc::strong_count(&self.reply) == 1
    }

    /// Answers the ask, waking the task that awaits it.
    pub fn answer(self, answer: Answer) {
        self.reply.answer.set(Some(answer));
        if let Some(waker) = self.reply.waker.borrow_mut().take() {
            waker.wake();
        }
    }
}

impl std::fmt::Debug for Request {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Request")
            .field("ask", &self.ask)
            .field("withdrawn", &self.is_withdrawn())
            .finish()
    }
}

thread_local! {
    static ASKED: RefCell<Vec<Request>> = const { RefCell::new(Vec::new()) };
    /// Whether an ask went unanswered with its future since the last look.
    static WITHDRAWN: Cell<bool> = const { Cell::new(false) };
}

/// Asks for `ask` and finishes with its answer: what the `.vs` dialog
/// natives await. [`alert`], [`confirm`] and [`action_sheet`] are the typed
/// forms.
pub fn ask(ask: Ask) -> Asking {
    Asking {
        ask: Some(ask),
        reply: None,
    }
}

/// Moves the asks made since the last call into `out`, in the order they
/// were made.
pub fn take_asked(out: &mut Vec<Request>) {
    ASKED.with(|asked| out.append(&mut asked.borrow_mut()));
}

/// Whether an ask waits to be taken.
pub fn is_asked() -> bool {
    ASKED.with(|asked| !asked.borrow().is_empty())
}

/// Whether a future dropped its ask unanswered since the last call, so the
/// window looks again at the dialog it shows.
pub fn take_withdrawn() -> bool {
    WITHDRAWN.with(Cell::take)
}

/// Drops every ask not yet taken, as a run ends.
pub fn end_run() {
    ASKED.with(|asked| asked.borrow_mut().clear());
    WITHDRAWN.with(|w| w.set(false));
}

/// An ask's future: it asks on its first poll and finishes with the answer.
#[must_use = "a dialog shows only once awaited"]
pub struct Asking {
    ask: Option<Ask>,
    reply: Option<Rc<Reply>>,
}

impl Drop for Asking {
    fn drop(&mut self) {
        if let Some(reply) = &self.reply
            && self.ask.is_none()
            && Rc::strong_count(reply) > 1
        {
            WITHDRAWN.with(|w| w.set(true));
        }
    }
}

impl Future for Asking {
    type Output = Answer;

    fn poll(self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<Answer> {
        let this = self.get_mut();
        let reply = this.reply.get_or_insert_with(Rc::default);
        if let Some(ask) = this.ask.take() {
            let reply = Rc::clone(reply);
            ASKED.with(|asked| asked.borrow_mut().push(Request { ask, reply }));
        }
        match reply.answer.take() {
            Some(answer) => Poll::Ready(answer),
            None => {
                *reply.waker.borrow_mut() = Some(cx.waker().clone());
                Poll::Pending
            }
        }
    }
}

/// An alert titled `title`: awaited, it shows and finishes when its button
/// is pressed (or Escape dismisses it).
pub fn alert(title: impl Into<String>) -> AlertDialog {
    AlertDialog {
        alert: Alert {
            title: title.into(),
            ..Alert::default()
        },
        asking: None,
    }
}

/// A confirmation titled `title`: awaited, it finishes with whether its
/// action was taken.
pub fn confirm(title: impl Into<String>) -> ConfirmDialog {
    ConfirmDialog {
        confirm: Confirm {
            title: title.into(),
            ..Confirm::default()
        },
        asking: None,
    }
}

/// An action sheet of `options`: awaited, it finishes with the index of the
/// option picked, `None` when it was cancelled.
pub fn action_sheet<S: Into<String>>(options: impl IntoIterator<Item = S>) -> ActionSheetDialog {
    ActionSheetDialog {
        sheet: ActionSheet {
            options: options.into_iter().map(Into::into).collect(),
            ..ActionSheet::default()
        },
        asking: None,
    }
}

/// [`alert`]'s future.
#[must_use = "a dialog shows only once awaited"]
pub struct AlertDialog {
    alert: Alert,
    asking: Option<Asking>,
}

impl AlertDialog {
    /// The message under the title.
    pub fn message(mut self, message: impl Into<String>) -> Self {
        self.alert.message = message.into();
        self
    }

    /// The button's label, in place of "OK".
    pub fn action(mut self, action: impl Into<String>) -> Self {
        self.alert.action = action.into();
        self
    }
}

impl Future for AlertDialog {
    type Output = ();

    fn poll(self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<()> {
        let this = self.get_mut();
        let asking = this
            .asking
            .get_or_insert_with(|| ask(Ask::Alert(std::mem::take(&mut this.alert))));
        Pin::new(asking).poll(cx).map(|_| ())
    }
}

/// [`confirm`]'s future.
#[must_use = "a dialog shows only once awaited"]
pub struct ConfirmDialog {
    confirm: Confirm,
    asking: Option<Asking>,
}

impl ConfirmDialog {
    /// The message under the title.
    pub fn message(mut self, message: impl Into<String>) -> Self {
        self.confirm.message = message.into();
        self
    }

    /// The action's label, in place of "OK".
    pub fn action(mut self, action: impl Into<String>) -> Self {
        self.confirm.action = action.into();
        self
    }

    /// The action labelled `action`, marked as destroying something.
    pub fn destructive(mut self, action: impl Into<String>) -> Self {
        self.confirm.action = action.into();
        self.confirm.destructive = true;
        self
    }

    /// The way out's label, in place of "Cancel".
    pub fn cancel(mut self, cancel: impl Into<String>) -> Self {
        self.confirm.cancel = cancel.into();
        self
    }
}

impl Future for ConfirmDialog {
    type Output = bool;

    fn poll(self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<bool> {
        let this = self.get_mut();
        let asking = this
            .asking
            .get_or_insert_with(|| ask(Ask::Confirm(std::mem::take(&mut this.confirm))));
        Pin::new(asking).poll(cx).map(|answer| answer == Some(0))
    }
}

/// [`action_sheet`]'s future.
#[must_use = "a dialog shows only once awaited"]
pub struct ActionSheetDialog {
    sheet: ActionSheet,
    asking: Option<Asking>,
}

impl ActionSheetDialog {
    /// The title over the options.
    pub fn title(mut self, title: impl Into<String>) -> Self {
        self.sheet.title = title.into();
        self
    }

    /// The message under the title.
    pub fn message(mut self, message: impl Into<String>) -> Self {
        self.sheet.message = message.into();
        self
    }

    /// Marks option `index` as destroying something.
    pub fn destructive(mut self, index: usize) -> Self {
        self.sheet.destructive = Some(index);
        self
    }

    /// The way out's label, in place of "Cancel".
    pub fn cancel(mut self, cancel: impl Into<String>) -> Self {
        self.sheet.cancel = cancel.into();
        self
    }
}

impl Future for ActionSheetDialog {
    type Output = Option<usize>;

    fn poll(self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<Option<usize>> {
        let this = self.get_mut();
        let asking = this
            .asking
            .get_or_insert_with(|| ask(Ask::ActionSheet(std::mem::take(&mut this.sheet))));
        Pin::new(asking).poll(cx)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::Arc;
    use std::task::Wake;

    struct Flag(std::sync::atomic::AtomicBool);

    impl Wake for Flag {
        fn wake(self: Arc<Self>) {
            self.0.store(true, std::sync::atomic::Ordering::SeqCst);
        }
    }

    fn poll<F: Future + Unpin>(future: &mut F, flag: &Arc<Flag>) -> Poll<F::Output> {
        let waker = Waker::from(Arc::clone(flag));
        Pin::new(future).poll(&mut Context::from_waker(&waker))
    }

    #[test]
    fn a_confirmation_asks_on_its_first_poll_and_finishes_with_the_answer() {
        let flag = Arc::new(Flag(false.into()));
        let mut asked = Vec::new();
        let mut future = confirm("Delete the album?").destructive("Delete");
        take_asked(&mut asked);
        assert!(asked.is_empty(), "nothing asks before it is awaited");

        assert!(poll(&mut future, &flag).is_pending());
        take_asked(&mut asked);
        let [request] = &asked[..] else {
            panic!("one ask: {asked:?}");
        };
        let Ask::Confirm(c) = request.ask() else {
            panic!("a confirmation: {request:?}");
        };
        assert_eq!(
            (c.title.as_str(), c.action.as_str(), c.destructive),
            ("Delete the album?", "Delete", true)
        );
        assert!(poll(&mut future, &flag).is_pending());
        assert!(!is_asked(), "it asks once");

        asked.pop().unwrap().answer(Some(0));
        assert!(
            flag.0.load(std::sync::atomic::Ordering::SeqCst),
            "the answer wakes it"
        );
        assert_eq!(poll(&mut future, &flag), Poll::Ready(true));
    }

    #[test]
    fn a_cancelled_sheet_finishes_with_none_and_a_dropped_future_withdraws() {
        let flag = Arc::new(Flag(false.into()));
        let mut asked = Vec::new();
        let mut sheet = action_sheet(["Take photo", "Delete"]).destructive(1);
        assert!(poll(&mut sheet, &flag).is_pending());
        let mut dropped = alert("Saved").message("In the cloud");
        assert!(poll(&mut dropped, &flag).is_pending());
        take_asked(&mut asked);
        assert_eq!(asked.len(), 2, "in the order asked: {asked:?}");
        assert!(matches!(asked[0].ask(), Ask::ActionSheet(s) if s.destructive == Some(1)));
        assert!(!asked[1].is_withdrawn());
        drop(dropped);
        assert!(asked[1].is_withdrawn(), "nothing hears it now");

        asked.remove(0).answer(None);
        assert_eq!(poll(&mut sheet, &flag), Poll::Ready(None));
    }
}
