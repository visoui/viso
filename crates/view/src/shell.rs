//! The badge and the shortcuts the `viso::shell` natives ask the app to
//! show beside its icon.
//!
//! The app installs a [`HostShell`]; every view host built after gets a
//! shell service forwarding into it. An ask waits there until the app hands
//! it to the platform.

use std::cell::{Cell, RefCell};
use std::rc::Rc;

use viso_behavior::shell::{AppShortcut, Badge, Shell};

thread_local! {
    static INSTALLED: RefCell<Option<Rc<HostShell>>> = const { RefCell::new(None) };
}

/// Installs `shell` as the one the views of this thread built from now on
/// ask; `None` leaves them none, so their badge and shortcut natives fail.
pub fn install_shell(shell: Option<Rc<HostShell>>) {
    INSTALLED.with(|installed| *installed.borrow_mut() = shell);
}

/// The shell service of a view host built now, when one is installed.
pub(crate) fn service() -> Option<Box<dyn Shell>> {
    INSTALLED.with(|installed| {
        let shell = installed.borrow().clone()?;
        Some(Box::new(Shared(shell)) as Box<dyn Shell>)
    })
}

/// The badge and the shortcuts views asked for since the app last looked,
/// and what the platform shows.
#[derive(Default)]
pub struct HostShell {
    badge: RefCell<Option<Option<Badge>>>,
    shortcuts: RefCell<Option<Vec<AppShortcut>>>,
    badge_supported: Cell<bool>,
    shortcuts_supported: Cell<bool>,
    /// What the app runs once a view asks.
    asked: RefCell<Option<Box<dyn Fn()>>>,
}

impl std::fmt::Debug for HostShell {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("HostShell")
            .field("badge", &self.badge)
            .field("shortcuts", &self.shortcuts)
            .field("badge_supported", &self.badge_supported)
            .field("shortcuts_supported", &self.shortcuts_supported)
            .finish_non_exhaustive()
    }
}

impl HostShell {
    /// Tells the views whether the platform shows a badge and offers the
    /// shortcuts, and has `asked` run each time one asks for either.
    pub fn offer(&self, badge: bool, shortcuts: bool, asked: impl Fn() + 'static) {
        self.badge_supported.set(badge);
        self.shortcuts_supported.set(shortcuts);
        *self.asked.borrow_mut() = Some(Box::new(asked));
    }

    /// The badge asked since the last call, the last ask winning:
    /// `Some(None)` to clear it.
    pub fn take_badge(&self) -> Option<Option<Badge>> {
        self.badge.borrow_mut().take()
    }

    /// The shortcuts asked since the last call, the last ask winning.
    pub fn take_app_shortcuts(&self) -> Option<Vec<AppShortcut>> {
        self.shortcuts.borrow_mut().take()
    }

    fn kick(&self) {
        if let Some(asked) = &*self.asked.borrow() {
            asked();
        }
    }
}

/// A view host's shell service.
struct Shared(Rc<HostShell>);

impl Shell for Shared {
    fn set_badge(&mut self, badge: Option<Badge>) {
        *self.0.badge.borrow_mut() = Some(badge);
        self.0.kick();
    }

    fn set_app_shortcuts(&mut self, shortcuts: Vec<AppShortcut>) {
        *self.0.shortcuts.borrow_mut() = Some(shortcuts);
        self.0.kick();
    }

    fn badge_supported(&self) -> bool {
        self.0.badge_supported.get()
    }

    fn app_shortcuts_supported(&self) -> bool {
        self.0.shortcuts_supported.get()
    }
}
