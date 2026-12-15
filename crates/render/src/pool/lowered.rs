//! A family's draw-order instance array and the device buffer it draws
//! from.
//!
//! Where the backend hands out a buffer's bytes to write in place
//! ([`GpuBackend::mapped_buffer`]), the renderer lowers the array straight
//! into one of a ring of such buffers: nothing is uploaded and no shadow is
//! kept. The device draws from the buffer the last frame finished; a frame
//! that lowers anything lowers into another, one no frame in flight reads,
//! and brings over from the last the slots newer frames changed that it does
//! not rewrite itself. Elsewhere the array lives in memory of its own, which
//! is also what the device buffer holds: a frame lowers over it, noting the
//! slots whose bytes it changes, and an [`InstancePool`] uploads those.

use core::ops::{Deref, DerefMut};
use core::ptr::NonNull;

use viso_gpu::{BufferDesc, BufferId, BufferUsage, GpuBackend};

use super::InstancePool;
use super::coalescer::GAP_THRESHOLD;

/// The most slot ranges a buffer notes as behind before it counts as behind
/// everywhere.
const BEHIND_RANGES: usize = 32;

/// The buffers a ring keeps once none of the rest is busy.
const RING_KEPT: usize = 3;

/// The fewest slots a ring's buffer is made with.
const MIN_SLOTS: usize = 256;

/// Slots compared at once when a whole lowering is told from the last.
const DIFF_BLOCK: usize = 64;

/// A family's draw-order instance array, written by the renderer as it
/// lowers: in memory of its own, or in place in the device buffer its
/// [`FamilyPool`] lends it between [`begin`](FamilyPool::begin) and the
/// frame's finish.
pub struct LoweredArray<T: Copy> {
    store: Store<T>,
}

enum Store<T> {
    Heap(Vec<T>),
    /// In memory of its own that is also what the device buffer holds, as
    /// an [`InstancePool`] that uploads keeps it.
    Kept(Box<Kept<T>>),
    /// The first `len` of the `cap` slots of a buffer's mapped bytes;
    /// written only while `writable`, which only a pool's `begin` sets.
    Mapped {
        ptr: NonNull<T>,
        len: usize,
        cap: usize,
        writable: bool,
    },
}

/// An array that is what the device buffer holds: a frame's writes over it
/// note the slots whose bytes they change, for its pool to upload.
pub(crate) struct Kept<T> {
    /// What the device buffer holds, then this frame's writes past it.
    pub(crate) slots: Vec<T>,
    /// The slots of this frame's array.
    pub(crate) len: usize,
    /// How many of `slots` the device holds as they are.
    pub(crate) synced: usize,
    /// The slot ranges `[start, end)` written with other bytes since the
    /// device was told, by ascending start but for writes back over them.
    pub(crate) changed: Vec<(usize, usize)>,
    /// Written to through a slice, so any slot may have changed.
    pub(crate) all: bool,
}

impl<T: Copy + 'static> Kept<T> {
    /// Write `value` to slot `at`, below the length or at it, noting it
    /// when that changes the slot.
    #[inline]
    fn put(&mut self, at: usize, value: T) {
        if at < self.slots.len() {
            if at < self.synced && same(&self.slots[at], &value) {
                return;
            }
            self.slots[at] = value;
        } else {
            self.slots.push(value);
        }
        // A few clean slots between two written ones go up with them, as
        // the coalescer bridges them.
        match self.changed.last_mut() {
            Some(last) if at >= last.0 && at <= last.1 + GAP_THRESHOLD => {
                last.1 = last.1.max(at + 1);
            }
            _ => self.changed.push((at, at + 1)),
        }
    }
}

/// Whether two elements hold the same bytes.
#[inline(always)]
fn same<T: Copy + 'static>(a: &T, b: &T) -> bool {
    bytes(core::slice::from_ref(a)) == bytes(core::slice::from_ref(b))
}

// SAFETY: a mapped array's bytes are a device buffer's that only this array
// writes, and the pool that lent it, owned together with it by one renderer,
// changes them only through it.
unsafe impl<T: Copy + Send> Send for LoweredArray<T> {}
// SAFETY: as above; `&LoweredArray` only reads.
unsafe impl<T: Copy + Sync> Sync for LoweredArray<T> {}

impl<T: Copy + 'static> Default for LoweredArray<T> {
    fn default() -> Self {
        Self::with_capacity(0)
    }
}

impl<T: Copy + 'static> LoweredArray<T> {
    /// An empty array in memory of its own, with room for `cap` slots.
    pub fn with_capacity(cap: usize) -> Self {
        Self {
            store: Store::Heap(Vec::with_capacity(cap)),
        }
    }

    /// The array in memory of its own, a copy where it lies in a buffer
    /// that may not be written now: what a write without a
    /// [`begin`](FamilyPool::begin) gets, so none reaches a buffer the
    /// device may be reading.
    #[cold]
    fn spill(&mut self, more: usize) -> &mut Vec<T> {
        if let Store::Mapped { ptr, len, cap, .. } = self.store {
            // SAFETY: the first `len` slots are initialized and lie in the
            // buffer's mapped bytes.
            let held = unsafe { core::slice::from_raw_parts(ptr.as_ptr(), len) };
            let mut heap = Vec::with_capacity((len + more).max(cap * 2).max(MIN_SLOTS));
            heap.extend_from_slice(held);
            self.store = Store::Heap(heap);
        }
        match &mut self.store {
            Store::Heap(heap) => heap,
            Store::Mapped { .. } | Store::Kept(_) => unreachable!("spilled to the heap"),
        }
    }

    /// The array, to change: what a frame's writes go to.
    #[inline]
    fn room(&mut self, more: usize) -> Option<(NonNull<T>, &mut usize)> {
        match &mut self.store {
            Store::Mapped {
                ptr,
                len,
                cap,
                writable: true,
            } if *len + more <= *cap => Some((*ptr, len)),
            _ => None,
        }
    }

    #[inline]
    pub fn push(&mut self, value: T) {
        if let Some((ptr, len)) = self.room(1) {
            // SAFETY: `len < cap`, so the slot lies in the buffer's mapped
            // bytes, which the device does not read while the array is
            // writable.
            unsafe { ptr.as_ptr().add(*len).write(value) };
            *len += 1;
            return;
        }
        match &mut self.store {
            Store::Heap(heap) => heap.push(value),
            Store::Kept(kept) => {
                kept.put(kept.len, value);
                kept.len += 1;
            }
            Store::Mapped { .. } => self.spill(1).push(value),
        }
    }

    /// Write `values` over the slots from `at`, all below the length; `None`,
    /// writing nothing, where they reach past it.
    pub fn write(&mut self, at: usize, values: impl ExactSizeIterator<Item = T>) -> Option<usize> {
        let n = values.len();
        if at + n > self.len() {
            return None;
        }
        if let Store::Kept(kept) = &mut self.store {
            for (i, value) in values.enumerate() {
                kept.put(at + i, value);
            }
        } else {
            for (slot, value) in self[at..at + n].iter_mut().zip(values) {
                *slot = value;
            }
        }
        Some(n)
    }

    pub fn extend(&mut self, values: impl IntoIterator<Item = T>) {
        for value in values {
            self.push(value);
        }
    }

    pub fn extend_from_slice(&mut self, values: &[T]) {
        if let Some((ptr, len)) = self.room(values.len()) {
            // SAFETY: the slots lie in the buffer's mapped bytes (`len +
            // values.len() <= cap`), which `values`, borrowed, does not
            // overlap, and the device does not read while the array is
            // writable.
            unsafe {
                core::ptr::copy_nonoverlapping(
                    values.as_ptr(),
                    ptr.as_ptr().add(*len),
                    values.len(),
                );
            }
            *len += values.len();
            return;
        }
        match &mut self.store {
            Store::Heap(heap) => heap.extend_from_slice(values),
            Store::Kept(_) => {
                for &value in values {
                    self.push(value);
                }
            }
            Store::Mapped { .. } => self.spill(values.len()).extend_from_slice(values),
        }
    }

    pub fn clear(&mut self) {
        self.truncate(0);
    }

    /// Grow to `len` slots, the new ones holding `value`.
    pub fn grow_to(&mut self, len: usize, value: T) {
        let more = len.saturating_sub(self.len());
        if more == 0 {
            return;
        }
        if let Some((ptr, held)) = self.room(more) {
            for i in 0..more {
                // SAFETY: `held + more <= cap`, so the slot lies in the
                // buffer's mapped bytes, which the device does not read
                // while the array is writable.
                unsafe { ptr.as_ptr().add(*held + i).write(value) };
            }
            *held += more;
            return;
        }
        match &mut self.store {
            Store::Heap(heap) => heap.resize(len, value),
            Store::Kept(_) => {
                for _ in 0..more {
                    self.push(value);
                }
            }
            Store::Mapped { .. } => self.spill(more).resize(len, value),
        }
    }

    pub fn truncate(&mut self, at: usize) {
        match &mut self.store {
            Store::Heap(heap) => heap.truncate(at),
            Store::Kept(kept) => kept.len = kept.len.min(at),
            Store::Mapped { len, writable, .. } => {
                if *writable {
                    *len = (*len).min(at);
                } else if at < *len {
                    self.spill(0).truncate(at);
                }
            }
        }
    }

    /// The array as what the device buffer holds, made so from memory of its
    /// own, every slot of it then to go up.
    pub(crate) fn kept(&mut self) -> &mut Kept<T> {
        if matches!(self.store, Store::Mapped { .. }) {
            self.spill(0);
        }
        if let Store::Heap(heap) = &mut self.store {
            let slots = core::mem::take(heap);
            let len = slots.len();
            self.store = Store::Kept(Box::new(Kept {
                slots,
                len,
                synced: 0,
                changed: Vec::new(),
                all: true,
            }));
        }
        match &mut self.store {
            Store::Kept(kept) => kept,
            _ => unreachable!("kept above"),
        }
    }

    /// Whether the array lies in buffer bytes mapped at `ptr`.
    fn lies_at(&self, at: NonNull<u8>) -> bool {
        matches!(self.store, Store::Mapped { ptr, .. } if ptr.cast() == at)
    }
}

impl<T: Copy> Deref for LoweredArray<T> {
    type Target = [T];

    #[inline]
    fn deref(&self) -> &[T] {
        match &self.store {
            Store::Heap(heap) => heap,
            Store::Kept(kept) => &kept.slots[..kept.len],
            // SAFETY: the first `len` slots are initialized and lie in the
            // buffer's mapped bytes, which stay mapped while the array
            // points at them.
            Store::Mapped { ptr, len, .. } => unsafe {
                core::slice::from_raw_parts(ptr.as_ptr(), *len)
            },
        }
    }
}

impl<T: Copy + 'static> DerefMut for LoweredArray<T> {
    #[inline]
    fn deref_mut(&mut self) -> &mut [T] {
        if matches!(self.store, Store::Kept(_)) {
            let Store::Kept(kept) = &mut self.store else {
                unreachable!("kept")
            };
            // What is written through the slice is not seen: the whole array
            // goes up.
            debug_assert!(false, "a kept array is written with `write`");
            kept.all = true;
            return &mut kept.slots[..kept.len];
        }
        if let Store::Mapped {
            ptr,
            len,
            writable: true,
            ..
        } = self.store
        {
            // SAFETY: as in `deref`; the device does not read the bytes
            // while the array is writable, and `&mut self` is the one way
            // to them.
            return unsafe { core::slice::from_raw_parts_mut(ptr.as_ptr(), len) };
        }
        if matches!(self.store, Store::Mapped { .. }) {
            return self.spill(0);
        }
        match &mut self.store {
            Store::Heap(heap) => heap,
            Store::Mapped { .. } | Store::Kept(_) => unreachable!("spilled to the heap"),
        }
    }
}

impl<T: Copy + PartialEq> PartialEq for LoweredArray<T> {
    fn eq(&self, other: &Self) -> bool {
        **self == **other
    }
}

impl<T: Copy + core::fmt::Debug> core::fmt::Debug for LoweredArray<T> {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        f.debug_list().entries(self.iter()).finish()
    }
}

/// What a frame did to a family's array, for its pool to finish.
#[derive(Clone, Copy)]
enum Change<'a> {
    /// It was lowered whole.
    Whole,
    /// These `(start, len)` slot ranges were lowered again, by ascending
    /// start.
    Ranges(&'a [(usize, usize)]),
    /// Slots were appended past its length at `begin`.
    Appended,
}

/// How a pool keeps its family's device buffer.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Mode {
    /// Not known yet: no frame has lowered.
    Untried,
    /// Lowered in place into mapped buffers, a ring of them.
    Mapped,
    /// Uploaded from the array's own memory.
    Upload,
}

/// One of a ring's buffers, mapped for its whole life.
struct Ringed {
    id: BufferId,
    ptr: NonNull<u8>,
    /// Slots it holds room for.
    cap: usize,
    /// Slots it holds.
    len: usize,
    /// The slots newer arrays changed that it holds as they were.
    behind: Behind,
}

/// Slot ranges `[start, end)`, by ascending start and apart, or every slot.
#[derive(Default)]
struct Behind {
    ranges: Vec<(usize, usize)>,
    all: bool,
    /// The ranges a merge builds, kept for its capacity.
    merged: Vec<(usize, usize)>,
}

impl Behind {
    fn clear(&mut self) {
        self.ranges.clear();
        self.all = false;
    }

    /// Note `changed`, `[start, end)` ranges by ascending start, as behind.
    fn add(&mut self, changed: &[(usize, usize)]) {
        if self.all || changed.is_empty() {
            return;
        }
        let mut merged = core::mem::take(&mut self.merged);
        merged.clear();
        let (mut a, mut b) = (self.ranges.iter().peekable(), changed.iter().peekable());
        loop {
            let next = match (a.peek(), b.peek()) {
                (Some(&&x), Some(&&y)) if x.0 <= y.0 => {
                    a.next();
                    x
                }
                (_, Some(&&y)) => {
                    b.next();
                    y
                }
                (Some(&&x), None) => {
                    a.next();
                    x
                }
                (None, None) => break,
            };
            match merged.last_mut() {
                Some(last @ &mut (_, end)) if next.0 <= end => last.1 = end.max(next.1),
                _ => merged.push(next),
            }
        }
        if merged.len() > BEHIND_RANGES {
            self.all = true;
            self.ranges.clear();
            self.merged = merged;
        } else {
            self.merged = core::mem::replace(&mut self.ranges, merged);
        }
    }

    /// Forget what lies at or past slot `at`.
    fn cut(&mut self, at: usize) {
        if self.all {
            self.all = false;
            self.ranges.clear();
            self.ranges.push((0, at));
            return;
        }
        self.ranges.retain_mut(|r| {
            r.1 = r.1.min(at);
            r.0 < r.1
        });
    }
}

/// The device side of a family's [`LoweredArray`]: a ring of buffers it is
/// lowered into in place where the backend maps buffers, else a pool it is
/// uploaded to.
pub struct FamilyPool<T: Copy + 'static> {
    mode: Mode,
    upload: InstancePool<T>,
    ring: Vec<Ringed>,
    /// The buffer the device draws from.
    shown: Option<usize>,
    /// The buffer this frame lowers into, once begun.
    writing: Option<usize>,
    /// The array's length when the frame began lowering.
    begun_len: usize,
    /// This frame's changed slot ranges, `[start, end)`, kept for the next.
    changes: Vec<(usize, usize)>,
    /// The ranges a frame said it lowered again, kept for the next.
    asked: Vec<(usize, usize)>,
    usage: BufferUsage,
    label: &'static str,
}

// SAFETY: a ring buffer's mapped bytes are reached only through the pool
// and the array it lends them to, owned together by one renderer.
unsafe impl<T: Copy + Send> Send for FamilyPool<T> {}
// SAFETY: as above; `&FamilyPool` only reads.
unsafe impl<T: Copy + Sync> Sync for FamilyPool<T> {}

impl<T: Copy + 'static> FamilyPool<T> {
    const STRIDE: usize = size_of::<T>();

    /// A pool for a family used as `usage`, with no buffer until a frame
    /// lowers into it.
    pub fn new(usage: BufferUsage, label: &'static str) -> Self {
        Self {
            mode: Mode::Untried,
            upload: InstancePool::new(usage, label),
            ring: Vec::new(),
            shown: None,
            writing: None,
            begun_len: 0,
            changes: Vec::new(),
            asked: Vec::new(),
            usage: usage | BufferUsage::CPU_WRITE,
            label,
        }
    }

    /// The device buffer the family draws from, if one holds it.
    pub fn buffer(&self) -> Option<BufferId> {
        match self.mode {
            Mode::Mapped => self.shown.map(|s| self.ring[s].id),
            _ => self.upload.buffer(),
        }
    }

    /// The device bytes the family's buffers hold.
    pub fn bytes(&self) -> u64 {
        match self.mode {
            Mode::Mapped => self
                .ring
                .iter()
                .map(|r| (r.cap * Self::STRIDE) as u64)
                .sum(),
            _ => self.upload.bytes(),
        }
    }

    /// Bytes the last frame's finish uploaded: none where the family is
    /// lowered in place.
    pub fn last_upload_bytes(&self) -> usize {
        match self.mode {
            Mode::Mapped => 0,
            _ => self.upload.last_upload_bytes(),
        }
    }

    /// What the device buffer holds, slot by slot.
    #[cfg(test)]
    pub(crate) fn shadow(&self) -> &[T] {
        match self.mode {
            Mode::Mapped => self.shown_slots(),
            _ => self.upload.shadow(),
        }
    }

    /// Whether the family is lowered in place.
    pub(crate) fn maps(&self) -> bool {
        self.mode == Mode::Mapped
    }

    /// Ready `array` to be lowered into this frame: in place, a buffer of
    /// the ring no frame in flight reads, holding what the device draws
    /// from now but the slots newer frames changed, which the finish brings
    /// over unless the frame rewrites them; `whole` when the frame lowers
    /// the array whole, which needs none of it. A pool that uploads, or
    /// already began, does nothing.
    pub fn begin<B: GpuBackend>(
        &mut self,
        backend: &mut B,
        array: &mut LoweredArray<T>,
        whole: bool,
    ) {
        if self.writing.is_some() || self.mode == Mode::Upload {
            return;
        }
        if self.mode == Mode::Untried && self.upload.buffer().is_some() {
            // Uploaded before any begin: keep uploading.
            self.mode = Mode::Upload;
            return;
        }
        let need = if whole { 0 } else { self.shown_len() };
        let n = self.ring.len();
        let start = self.shown.unwrap_or(0);
        let free = (1..=n)
            .map(|d| (start + d) % n)
            .find(|&k| Some(k) != self.shown && !backend.buffer_busy(self.ring[k].id));
        let k = match free {
            Some(k) => k,
            None => {
                let Some(made) = self.make(backend, need) else {
                    return;
                };
                self.ring.push(made);
                self.ring.len() - 1
            }
        };
        if self.ring[k].cap < need {
            // No frame reads it, so it goes now; what it held comes over
            // whole below.
            let Some(made) = self.make(backend, need) else {
                return;
            };
            backend.destroy_buffer(self.ring[k].id);
            self.ring[k] = made;
        }
        let held = self.ring[k].len;
        if held < need {
            let from = self.ring[self.shown.expect("a shown array that long")]
                .ptr
                .cast::<T>();
            let to = self.ring[k].ptr.cast::<T>();
            // SAFETY: both buffers are mapped for `need` slots at least and
            // are two, `k` not being the shown one; the shown one's first
            // `need` slots are initialized, and no frame in flight reads
            // `k`'s.
            unsafe {
                core::ptr::copy_nonoverlapping(
                    from.as_ptr().add(held),
                    to.as_ptr().add(held),
                    need - held,
                );
            }
            self.ring[k].behind.cut(held);
        }
        let ring = &mut self.ring[k];
        ring.len = need;
        array.store = Store::Mapped {
            ptr: ring.ptr.cast(),
            len: need,
            cap: ring.cap,
            writable: true,
        };
        self.writing = Some(k);
        self.begun_len = need;
    }

    /// A buffer of the ring for `need` slots at least, mapped; `None`, with
    /// the pool uploading from now on, where the backend maps none.
    fn make<B: GpuBackend>(&mut self, backend: &mut B, need: usize) -> Option<Ringed> {
        let cap = need.max(MIN_SLOTS).next_power_of_two();
        let id = backend.create_buffer(&BufferDesc {
            size: cap * Self::STRIDE,
            usage: self.usage,
            label: self.label,
        });
        match backend.mapped_buffer(id) {
            Some(ptr) => {
                self.mode = Mode::Mapped;
                Some(Ringed {
                    id,
                    ptr,
                    cap,
                    len: 0,
                    behind: Behind {
                        all: true,
                        ..Behind::default()
                    },
                })
            }
            None => {
                backend.destroy_buffer(id);
                if self.mode == Mode::Untried {
                    self.mode = Mode::Upload;
                }
                None
            }
        }
    }

    fn shown_len(&self) -> usize {
        self.shown.map_or(0, |s| self.ring[s].len)
    }

    /// The shown buffer's slots.
    fn shown_slots(&self) -> &[T] {
        match self.shown {
            // SAFETY: the shown buffer's first `len` slots are initialized
            // and mapped; nothing writes them while it is shown.
            Some(s) => unsafe {
                core::slice::from_raw_parts(self.ring[s].ptr.cast::<T>().as_ptr(), self.ring[s].len)
            },
            None => &[],
        }
    }

    /// Finish a frame that lowered `array` whole. Returns the uploads it
    /// issued.
    pub fn sync<B: GpuBackend>(&mut self, backend: &mut B, array: &mut LoweredArray<T>) -> usize {
        match self.mode {
            Mode::Mapped => self.finish(backend, array, Change::Whole),
            _ => self.upload.sync_kept(backend, array.kept()),
        }
    }

    /// Finish a frame that lowered `ranges` of `array` again, `(start, len)`
    /// by ascending start. Returns the uploads it issued.
    pub fn write_slots<B: GpuBackend>(
        &mut self,
        backend: &mut B,
        array: &mut LoweredArray<T>,
        ranges: impl Iterator<Item = (usize, usize)>,
    ) -> usize {
        match self.mode {
            Mode::Mapped => {
                let mut asked = core::mem::take(&mut self.asked);
                asked.clear();
                asked.extend(ranges);
                let writes = self.finish(backend, array, Change::Ranges(&asked));
                self.asked = asked;
                writes
            }
            // The array noted the slots the frame changed; the ranges are
            // walked for what their caller sees of them.
            _ => {
                ranges.for_each(drop);
                self.upload.sync_kept(backend, array.kept())
            }
        }
    }

    /// Finish a frame that only appended to `array`. Returns the uploads it
    /// issued.
    pub fn append<B: GpuBackend>(&mut self, backend: &mut B, array: &mut LoweredArray<T>) -> usize {
        match self.mode {
            Mode::Mapped => self.finish(backend, array, Change::Appended),
            _ => self.upload.sync_kept(backend, array.kept()),
        }
    }

    /// Finish a frame that began lowering into `array` and lowered nothing:
    /// the device keeps drawing what it drew.
    pub fn finish_unchanged(&mut self, array: &mut LoweredArray<T>) {
        if self.mode != Mode::Mapped || self.writing.take().is_none() {
            return;
        }
        self.show(array);
    }

    /// Point `array` at the shown buffer, not to be written.
    fn show(&self, array: &mut LoweredArray<T>) {
        if let Some(s) = self.shown {
            let ring = &self.ring[s];
            array.store = Store::Mapped {
                ptr: ring.ptr.cast(),
                len: ring.len,
                cap: ring.cap,
                writable: false,
            };
        }
    }

    /// Make the buffer `array` was lowered into the one the device draws
    /// from: bring over the slots it is behind on that `change` did not
    /// rewrite, and note what changed as behind in every other buffer.
    fn finish<B: GpuBackend>(
        &mut self,
        backend: &mut B,
        array: &mut LoweredArray<T>,
        change: Change<'_>,
    ) -> usize {
        let k = match self.writing.take() {
            Some(k) => k,
            None => {
                // Written without a begin, the array spilled to memory of its
                // own: lower it into a buffer as a frame does.
                if !matches!(array.store, Store::Heap(_)) {
                    return 0;
                }
                debug_assert!(false, "{}: lowered without a begin", self.label);
                let heap = core::mem::take(array);
                self.begin(backend, array, true);
                if self.writing.is_none() {
                    *array = heap;
                    return 0;
                }
                array.extend_from_slice(&heap);
                return self.finish(backend, array, Change::Whole);
            }
        };
        // Spilled out of the buffer's room: into one with room.
        if let Store::Heap(heap) = &array.store {
            let need = heap.len();
            if self.ring[k].cap < need {
                let Some(made) = self.make(backend, need) else {
                    unreachable!("a backend that mapped a buffer maps the next");
                };
                backend.destroy_buffer(self.ring[k].id);
                let behind = core::mem::take(&mut self.ring[k].behind);
                self.ring[k] = Ringed { behind, ..made };
            }
            let ring = &mut self.ring[k];
            // SAFETY: the buffer is mapped for `need` slots at least and no
            // frame in flight reads it; `heap` is memory of its own.
            unsafe {
                core::ptr::copy_nonoverlapping(heap.as_ptr(), ring.ptr.cast::<T>().as_ptr(), need);
            }
            ring.len = need;
            array.store = Store::Mapped {
                ptr: ring.ptr.cast(),
                len: need,
                cap: ring.cap,
                writable: true,
            };
        }
        debug_assert!(
            array.lies_at(self.ring[k].ptr),
            "the array lies in the buffer begun"
        );
        let len = array.len();
        let mut changes = core::mem::take(&mut self.changes);
        changes.clear();
        let shown = self.shown_slots();
        let kept = len.min(shown.len());
        match change {
            Change::Whole => {
                let mut at = 0;
                while at < kept {
                    let end = (at + DIFF_BLOCK).min(kept);
                    if bytes(&array[at..end]) != bytes(&shown[at..end]) {
                        match changes.last_mut() {
                            Some(last) if last.1 == at => last.1 = end,
                            _ => changes.push((at, end)),
                        }
                    }
                    at = end;
                }
                if len > kept {
                    changes.push((kept, len));
                }
            }
            Change::Ranges(ranges) => {
                for &(start, n) in ranges {
                    let (start, end) = (start.min(len), (start + n).min(len));
                    if start >= end {
                        continue;
                    }
                    match changes.last_mut() {
                        Some(last) if start <= last.1 => last.1 = last.1.max(end),
                        _ => changes.push((start, end)),
                    }
                }
            }
            Change::Appended => {
                if len > self.begun_len {
                    changes.push((self.begun_len, len));
                }
            }
        }
        // Bring over what it is behind on and was not rewritten.
        if !matches!(change, Change::Whole) {
            let behind = &self.ring[k].behind;
            let all = [(0, kept)];
            let stale: &[(usize, usize)] = if behind.all { &all } else { &behind.ranges };
            let mut c = 0;
            for &(from, to) in stale {
                let (mut at, to) = (from.min(kept), to.min(kept));
                while at < to {
                    while c < changes.len() && changes[c].1 <= at {
                        c += 1;
                    }
                    match changes.get(c) {
                        Some(&(start, end)) if start <= at => at = end,
                        next => {
                            let end = next.map_or(to, |&(start, _)| start.min(to));
                            array[at..end].copy_from_slice(&shown[at..end]);
                            at = end;
                        }
                    }
                }
            }
        }
        for (i, ring) in self.ring.iter_mut().enumerate() {
            if i != k {
                ring.behind.add(&changes);
            }
        }
        let ring = &mut self.ring[k];
        ring.behind.clear();
        ring.len = len;
        self.shown = Some(k);
        self.changes = changes;
        if let Store::Mapped { writable, .. } = &mut array.store {
            *writable = false;
        }
        self.trim(backend);
        0
    }

    /// Let go of the ring's buffers past [`RING_KEPT`] none reads.
    fn trim<B: GpuBackend>(&mut self, backend: &mut B) {
        let mut i = self.ring.len();
        while self.ring.len() > RING_KEPT && i > 0 {
            i -= 1;
            if Some(i) == self.shown || backend.buffer_busy(self.ring[i].id) {
                continue;
            }
            backend.destroy_buffer(self.ring.swap_remove(i).id);
            if self.shown == Some(self.ring.len()) {
                self.shown = Some(i);
            }
        }
    }
}

/// View a slice of POD elements as its bytes.
fn bytes<T: Copy + 'static>(elems: &[T]) -> &[u8] {
    // SAFETY: every `T` a pool holds is a plain-old-data instance (a
    // `#[derive(GpuPod)]` struct, no padding) whose bytes are initialized;
    // the view reads them for as long as `elems` is borrowed.
    unsafe { core::slice::from_raw_parts(elems.as_ptr().cast::<u8>(), size_of_val(elems)) }
}
