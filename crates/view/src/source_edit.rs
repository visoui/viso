//! Edits a running app asks the development session to write into its
//! sources: a tool in the app (a game's editor) hands over how to rewrite
//! a `.vs` file, the dev runtime asks the host for the mounted sources that
//! spell what it looks for, applies the rewrite to each and sends back the
//! ones it changed, which the host writes where it read them unless they
//! changed meanwhile, and its watcher hot-reloads as any edit. Outside a
//! development session nothing is asked or kept.

use std::cell::{Cell, RefCell};

/// A rewrite of a source's text: `None` for a source it leaves as it is.
pub type Rewrite = Box<dyn Fn(&str) -> Option<String>>;

/// How to rewrite a source: the text it looks for, and the rewrite.
pub struct SourceEdit {
    /// A source the rewrite may change spells this.
    pub containing: String,
    pub rewrite: Rewrite,
}

impl core::fmt::Debug for SourceEdit {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        f.debug_struct("SourceEdit")
            .field("containing", &self.containing)
            .finish_non_exhaustive()
    }
}

thread_local! {
    static OPEN: Cell<bool> = const { Cell::new(false) };
    static ASKED: RefCell<Vec<SourceEdit>> = const { RefCell::new(Vec::new()) };
}

/// Hands `edit` to the development session; `false`, and nothing kept,
/// outside one.
pub fn request(edit: SourceEdit) -> bool {
    if !OPEN.get() {
        return false;
    }
    ASKED.with_borrow_mut(|asked| asked.push(edit));
    true
}

/// Whether a development session takes edits on this thread.
pub fn is_open() -> bool {
    OPEN.get()
}

/// Opens or closes this thread's edits to a development session; closing
/// drops those not taken.
#[doc(hidden)]
pub fn open(open: bool) {
    OPEN.set(open);
    if !open {
        ASKED.with_borrow_mut(Vec::clear);
    }
}

/// Takes the edits asked since the last take, in order.
#[doc(hidden)]
pub fn take() -> Vec<SourceEdit> {
    ASKED.with_borrow_mut(core::mem::take)
}
