//! A growable array of plain values in whole pages of their own, which a
//! device reads where they lie ([`GpuBackend::import_host_buffer`]).
//!
//! [`GpuBackend::import_host_buffer`]: viso_gpu::GpuBackend::import_host_buffer

use core::alloc::Layout;
use core::fmt;
use core::ptr::NonNull;
use core::sync::atomic::{AtomicU64, Ordering};
use std::alloc::{alloc, dealloc, handle_alloc_error};

use viso_gpu::HOST_PAGE;

/// Each allocation's number, never reused: a device's view of one is never
/// taken for another's that happens to lie at the same address.
static ALLOCATIONS: AtomicU64 = AtomicU64::new(1);

/// Values of `T` end to end in an allocation of whole, page-aligned pages.
pub(crate) struct Pages<T: Copy> {
    ptr: NonNull<T>,
    len: usize,
    /// How many values the allocation holds.
    cap: usize,
    /// The allocation's bytes, a multiple of [`HOST_PAGE`]; 0 for none.
    bytes: usize,
    /// The allocation's number, 0 for none.
    id: u64,
}

// SAFETY: `Pages` owns its values as a `Vec` does; nothing is shared between
// clones.
unsafe impl<T: Copy + Send> Send for Pages<T> {}
// SAFETY: as above; `&Pages` only reads.
unsafe impl<T: Copy + Sync> Sync for Pages<T> {}

impl<T: Copy> Pages<T> {
    const SIZE: usize = size_of::<T>();

    pub(crate) const fn new() -> Self {
        Pages {
            ptr: NonNull::dangling(),
            len: 0,
            cap: 0,
            bytes: 0,
            id: 0,
        }
    }

    #[cfg(test)]
    pub(crate) fn len(&self) -> usize {
        self.len
    }

    pub(crate) fn as_slice(&self) -> &[T] {
        // SAFETY: the first `len` values are initialized, and `ptr` is
        // aligned and non-null even when nothing is allocated.
        unsafe { core::slice::from_raw_parts(self.ptr.as_ptr(), self.len) }
    }

    pub(crate) fn clear(&mut self) {
        self.len = 0;
    }

    #[inline]
    pub(crate) fn push(&mut self, value: T) {
        if self.len == self.cap {
            self.grow(self.len + 1);
        }
        // SAFETY: `len < cap`, so the slot lies in the allocation.
        unsafe { self.ptr.as_ptr().add(self.len).write(value) };
        self.len += 1;
    }

    pub(crate) fn extend_from_slice(&mut self, values: &[T]) {
        let need = self.len + values.len();
        if need > self.cap {
            self.grow(need);
        }
        // SAFETY: `need <= cap`, so the slots lie in the allocation, which
        // `values` (borrowed, so not ours) does not overlap.
        unsafe {
            core::ptr::copy_nonoverlapping(
                values.as_ptr(),
                self.ptr.as_ptr().add(self.len),
                values.len(),
            );
        }
        self.len = need;
    }

    /// The allocation: its number, where it starts and its bytes, whole
    /// pages; `None` before anything is pushed.
    pub(crate) fn region(&self) -> Option<(u64, NonNull<u8>, usize)> {
        (self.bytes > 0).then(|| (self.id, self.ptr.cast(), self.bytes))
    }

    /// Room for at least `need` values, at least twice what it held.
    #[cold]
    fn grow(&mut self, need: usize) {
        assert!(Self::SIZE > 0, "pages of zero-sized values");
        let want = need.max(self.cap * 2).max(1);
        let bytes = want
            .checked_mul(Self::SIZE)
            .and_then(|b| b.checked_next_multiple_of(HOST_PAGE))
            .expect("pages overflow");
        let layout = Layout::from_size_align(bytes, HOST_PAGE.max(align_of::<T>()))
            .expect("a page-aligned layout");
        // SAFETY: `layout` has a non-zero size.
        let raw = unsafe { alloc(layout) };
        let Some(ptr) = NonNull::new(raw.cast::<T>()) else {
            handle_alloc_error(layout);
        };
        // SAFETY: both allocations hold `len` values, and are distinct.
        unsafe { core::ptr::copy_nonoverlapping(self.ptr.as_ptr(), ptr.as_ptr(), self.len) };
        self.free();
        self.ptr = ptr;
        self.cap = bytes / Self::SIZE;
        self.bytes = bytes;
        self.id = ALLOCATIONS.fetch_add(1, Ordering::Relaxed);
    }

    fn free(&mut self) {
        if self.bytes == 0 {
            return;
        }
        let layout = Layout::from_size_align(self.bytes, HOST_PAGE.max(align_of::<T>()))
            .expect("the layout it was allocated with");
        // SAFETY: `ptr` was allocated with this layout by `grow`.
        unsafe { dealloc(self.ptr.as_ptr().cast(), layout) };
        self.bytes = 0;
    }
}

impl<T: Copy> Drop for Pages<T> {
    fn drop(&mut self) {
        self.free();
    }
}

impl<T: Copy> Default for Pages<T> {
    fn default() -> Self {
        Pages::new()
    }
}

impl<T: Copy> Clone for Pages<T> {
    fn clone(&self) -> Self {
        let mut pages = Pages::new();
        pages.extend_from_slice(self.as_slice());
        pages
    }
}

impl<T: Copy + PartialEq> PartialEq for Pages<T> {
    fn eq(&self, other: &Self) -> bool {
        self.as_slice() == other.as_slice()
    }
}

impl<T: Copy + fmt::Debug> fmt::Debug for Pages<T> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_list().entries(self.as_slice()).finish()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn values_lie_in_whole_pages_and_keep_their_order() {
        let mut pages = Pages::<[f32; 20]>::new();
        assert!(pages.region().is_none());
        for i in 0..1000 {
            pages.push([i as f32; 20]);
        }
        pages.extend_from_slice(&[[-1.0; 20]; 3]);
        assert_eq!(pages.len(), 1003);
        assert_eq!(pages.as_slice()[999], [999.0; 20]);
        assert_eq!(pages.as_slice()[1002], [-1.0; 20]);
        let (id, at, bytes) = pages.region().unwrap();
        assert_eq!(at.as_ptr() as usize % HOST_PAGE, 0);
        assert_eq!(bytes % HOST_PAGE, 0);
        assert!(bytes >= 1003 * 80);
        let copy = pages.clone();
        assert_eq!(copy, pages);
        assert_ne!(
            copy.region().unwrap().0,
            id,
            "a clone is its own allocation"
        );
        pages.clear();
        assert_eq!(pages.len(), 0);
        assert_eq!(
            pages.region().unwrap().0,
            id,
            "a clear keeps the allocation"
        );
    }
}
