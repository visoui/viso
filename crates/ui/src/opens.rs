//! What a tree hears of the links and files the app is asked to open, and
//! of the shortcuts beside its icon: a view whose nodes handle `open_url`,
//! `open_files` or `app_shortcut` registers a hook,
//! which the app's driver runs with the launch window's context after the
//! app's own handler; a hook that answers `false` (its view is gone) is
//! dropped.

use std::path::PathBuf;

use crate::component::{BuildCx, NodeStore};
use crate::context::EventCx;

/// What the app was asked to open.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Opened<'a> {
    /// A link of a scheme or host the app declares.
    Url(&'a str),
    /// Files of a document type it declares, by absolute path.
    Files(&'a [PathBuf]),
    /// A shortcut beside its icon, by its id.
    Shortcut(&'a str),
}

/// One registered hook.
type Hook = Box<dyn FnMut(Opened<'_>, &mut EventCx<'_>) -> bool>;

/// The open hooks of a store. Cold: empty in a tree no view of which hears
/// a link, and run only when the app is asked to open one.
#[derive(Default)]
pub struct OpenHooks {
    hooks: Vec<Hook>,
}

impl OpenHooks {
    /// Runs every hook with `opened` and `cx`, in the order they were
    /// registered, dropping those whose view is gone.
    pub fn run(&mut self, opened: Opened<'_>, cx: &mut EventCx<'_>) {
        self.hooks.retain_mut(|hook| hook(opened, cx));
    }

    /// Whether no view hears what the app opens.
    pub fn is_empty(&self) -> bool {
        self.hooks.is_empty()
    }

    pub(crate) fn clear(&mut self) {
        self.hooks.clear();
    }
}

impl NodeStore {
    /// Registers `hook` to hear each link and file the app is asked to open,
    /// for as long as it answers `true`.
    #[doc(hidden)]
    pub fn __on_open(&mut self, hook: impl FnMut(Opened<'_>, &mut EventCx<'_>) -> bool + 'static) {
        self.open_hooks_mut().hooks.push(Box::new(hook));
    }

    /// Takes the open hooks, to run them with a context that borrows the
    /// store; [`restore_open_hooks`](Self::restore_open_hooks) puts them
    /// back.
    pub fn take_open_hooks(&mut self) -> OpenHooks {
        std::mem::take(self.open_hooks_mut())
    }

    /// Puts back the hooks [`take_open_hooks`](Self::take_open_hooks) took,
    /// ahead of any registered while they were out.
    pub fn restore_open_hooks(&mut self, mut hooks: OpenHooks) {
        let added = std::mem::take(&mut self.open_hooks_mut().hooks);
        hooks.hooks.extend(added);
        *self.open_hooks_mut() = hooks;
    }
}

impl BuildCx<'_> {
    /// Registers `hook` with the tree being built, as
    /// [`NodeStore::__on_open`] does.
    #[doc(hidden)]
    pub fn __on_open(&mut self, hook: impl FnMut(Opened<'_>, &mut EventCx<'_>) -> bool + 'static) {
        self.store.__on_open(hook);
    }
}
