//! PORT EXTENSION: a fixed-capacity list on the stack whose unused slots stay
//! unwritten, for the narrow phase's per-query scratch (C leaves these arrays
//! uninitialized; zeroing them was a memset on every query).

use core::mem::MaybeUninit;

pub(crate) struct StackVec<T: Copy, const N: usize> {
    len: usize,
    slots: [MaybeUninit<T>; N],
}

impl<T: Copy, const N: usize> StackVec<T, N> {
    #[inline]
    pub(crate) fn new() -> Self {
        Self { len: 0, slots: [const { MaybeUninit::uninit() }; N] }
    }

    /// Appends `value`; panics when full, as indexing past a C array's end would be a bug.
    #[inline]
    pub(crate) fn push(&mut self, value: T) {
        self.slots[self.len].write(value);
        self.len += 1;
    }

    #[inline]
    pub(crate) fn clear(&mut self) {
        self.len = 0;
    }

    #[inline]
    pub(crate) fn len(&self) -> usize {
        self.len
    }

    #[inline]
    pub(crate) fn as_slice(&self) -> &[T] {
        // SAFETY: slots `..len` were written by `push`, and `MaybeUninit<T>` has `T`'s layout.
        unsafe { core::slice::from_raw_parts(self.slots.as_ptr().cast::<T>(), self.len) }
    }

    #[inline]
    pub(crate) fn as_mut_slice(&mut self) -> &mut [T] {
        // SAFETY: slots `..len` were written by `push`, and `MaybeUninit<T>` has `T`'s layout.
        unsafe { core::slice::from_raw_parts_mut(self.slots.as_mut_ptr().cast::<T>(), self.len) }
    }
}

#[cfg(test)]
mod tests {
    use super::StackVec;

    #[test]
    fn keeps_order_and_clears() {
        let mut list = StackVec::<u32, 3>::new();
        assert!(list.as_slice().is_empty());
        list.push(7);
        list.push(8);
        list.as_mut_slice()[0] = 9;
        assert_eq!(list.as_slice(), &[9, 8]);
        assert_eq!(list.len(), 2);
        list.clear();
        list.push(1);
        assert_eq!(list.as_slice(), &[1]);
    }

    #[test]
    #[should_panic]
    fn push_past_capacity_panics() {
        let mut list = StackVec::<u32, 1>::new();
        list.push(1);
        list.push(2);
    }
}
