//! The parts of a store a phase's systems share: each column, resource and
//! event queue sits in a cell, so the systems of one batch hold the same
//! `&Store` and each writes what its access set grants.

use core::cell::UnsafeCell;

/// A part of the store a batch shares, written in place through `&self` by
/// the one system whose access grants it.
pub(crate) struct WriteCell<T>(UnsafeCell<T>);

// SAFETY: shared, the cell is read through `get` and written only through
// `write`, whose callers guarantee the writer is alone (no other `get` or
// `write` of the cell while it writes), so it is as `Sync` as its `T`.
unsafe impl<T: Send + Sync> Sync for WriteCell<T> {}

impl<T> WriteCell<T> {
    pub(crate) const fn new(value: T) -> WriteCell<T> {
        WriteCell(UnsafeCell::new(value))
    }

    pub(crate) fn get(&self) -> &T {
        // SAFETY: a writer through `write` is alone, so no `&mut` to the
        // value lives while this reference does.
        unsafe { &*self.0.get() }
    }

    pub(crate) fn get_mut(&mut self) -> &mut T {
        self.0.get_mut()
    }

    /// The value for a write through a shared store.
    ///
    /// # Safety
    ///
    /// Until the returned reference is dropped, nothing else reads or
    /// writes this cell: the scheduler grants a cell to one system of a
    /// batch, and to no reader in it.
    #[allow(clippy::mut_from_ref)]
    pub(crate) unsafe fn write(&self) -> &mut T {
        // SAFETY: the caller's.
        unsafe { &mut *self.0.get() }
    }
}

impl<T: Clone> Clone for WriteCell<T> {
    fn clone(&self) -> WriteCell<T> {
        WriteCell::new(self.get().clone())
    }

    fn clone_from(&mut self, other: &WriteCell<T>) {
        self.get_mut().clone_from(other.get());
    }
}

impl<T: Default> Default for WriteCell<T> {
    fn default() -> WriteCell<T> {
        WriteCell::new(T::default())
    }
}
