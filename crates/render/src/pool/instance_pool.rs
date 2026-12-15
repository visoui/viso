//! A persistent device buffer with per-slot dirty upload.
//!
//! One pool backs one instance family that shares a pipeline and stride (the
//! quad / image / glyph instance streams, and the mesh vertex / index streams).
//! The buffer is created once and lives for the renderer's lifetime; it grows
//! only when a frame's instance count first exceeds every previous frame's, and
//! growth retires the old buffer through the backend's deferred-destruction path rather
//! than leaking it. It gives memory back only after a long quiet spell: a
//! buffer above [`SHRINK_FLOOR`] bytes that [`SHRINK_AFTER`] syncs in a row
//! filled less than a quarter of is traded for one twice their peak.
//!
//! # Why a shadow diff
//!
//! The renderer lowers the retained scene into a dense per-family array in draw
//! order every frame. Between two frames where nothing moved, that array is
//! byte-identical; a hover that repaints one primitive changes exactly one
//! element. The pool keeps a CPU shadow of what currently sits in the device
//! buffer and, on [`sync`](InstancePool::sync), compares the freshly lowered
//! array against it element by element. Only the runs that differ are uploaded,
//! each as one contiguous [`write_buffer`]:
//!
//! - an unchanged frame issues **zero** uploads,
//! - a one-slot change issues **one** minimal upload of that slot's bytes,
//! - a full re-fill (first frame, or after a grow) issues one upload of the lot.
//!
//! This is the pool's contract: a local paint change costs a local upload, never
//! a full-scene re-upload. The changed slots are handed to the dirty-range
//! [`coalescer`](super::coalescer), which merges runs separated by a
//! short gap of clean slots into one upload range — trading a few redundantly
//! shipped clean slots for far fewer `write_buffer` calls — and splits on a
//! wide gap. Each coalesced range is emitted as one contiguous upload.
//!
//! # Draw-order slots
//!
//! Slot `i` is element `i` of the lowered array — its draw-order position within
//! the family. Because the sole primitive producer re-emits the whole tree in
//! stable order every frame, an unchanged primitive keeps the same slot frame to
//! frame, so its shadow entry matches and it is never re-uploaded. The pool owns
//! *where each element's bytes live persistently*; the renderer's segments still
//! govern draw sequencing, and a segment's contiguous instance range maps
//! directly to a contiguous slot range in this buffer.
//!
//! [`write_buffer`]: viso_gpu::GpuBackend::write_buffer

use std::mem::size_of;

use viso_gpu::{BufferDesc, BufferId, BufferUsage, GpuBackend};

use super::coalescer::{Range, Runs};

/// Syncs in a row a buffer must stay under a quarter full before it shrinks.
pub const SHRINK_AFTER: u32 = 600;

/// How many slots [`InstancePool::sync`] compares with the shadow at once
/// before it looks slot by slot.
const DIFF_BLOCK: usize = 64;

/// Buffers this size or smaller never shrink: the churn would cost more than
/// the bytes.
pub const SHRINK_FLOOR: usize = 256 << 10;

/// A long-lived device buffer for one instance family, uploaded per changed
/// slot against a CPU shadow.
///
/// `T` is the family's element type: a `#[derive(GpuPod)]` instance struct (the
/// quad / image / glyph streams and the mesh vertex stream), or `u32` for the
/// mesh index stream. The bound is `Copy + 'static` POD — see
/// [`gpu_pod_bytes`]'s `SAFETY` — whose bytes are compared to detect the slots
/// that changed since last frame.
pub struct InstancePool<T> {
    /// The device buffer backing this family, or `None` until the first element
    /// is uploaded (a renderer that never draws this family touches no GPU
    /// memory). Recreated — and the old one retired — only when the buffer must
    /// grow.
    buffer: Option<BufferId>,
    /// Capacity of `buffer` in elements (its high-water mark). Zero when
    /// `buffer` is `None`.
    capacity: usize,
    /// A CPU mirror of the device buffer's live prefix: `shadow[i]` is the value
    /// currently stored in device slot `i`. Its length is the number of slots
    /// uploaded last frame. Retained across frames so a steady frame allocates
    /// nothing.
    shadow: Vec<T>,
    /// How this family's buffer is used (`INSTANCE`, `VERTEX`, or `INDEX`), OR-ed
    /// with `CPU_WRITE`. Fixed at construction.
    usage: BufferUsage,
    /// A debug label for the device buffer (GPU tooling; ignored by headless).
    label: &'static str,
    /// Bytes handed to [`write_buffer`](viso_gpu::GpuBackend::write_buffer) by
    /// the last [`sync`](Self::sync): the summed size of the slots uploaded this
    /// frame (`changed slots × stride`). Zero on an unchanged frame. A plain
    /// counter read by [`last_upload_bytes`](Self::last_upload_bytes) into
    /// `FrameStats::gpu_upload_bytes`; it never allocates.
    last_upload_bytes: usize,
    /// Syncs in a row that filled less than a quarter of the buffer.
    quiet: u32,
    /// The most slots any of those syncs used.
    quiet_peak: usize,
    /// The last sync's diff found every slot changed: the array is rewritten
    /// whole each frame, so the next one that differs at both ends uploads
    /// whole too, without a slot-by-slot diff.
    churned: bool,
}

impl<T: Copy + 'static> InstancePool<T> {
    /// Byte size of one element.
    const STRIDE: usize = size_of::<T>();

    /// A new, empty pool for a family used as `usage` (the base usage such as
    /// [`BufferUsage::INSTANCE`]; `CPU_WRITE` is added automatically). No device
    /// buffer is created until the first non-empty [`sync`](Self::sync).
    pub fn new(usage: BufferUsage, label: &'static str) -> Self {
        Self {
            buffer: None,
            capacity: 0,
            shadow: Vec::new(),
            usage: usage | BufferUsage::CPU_WRITE,
            label,
            last_upload_bytes: 0,
            quiet: 0,
            quiet_peak: 0,
            churned: false,
        }
    }

    /// The device buffer backing this family, if one has been created.
    ///
    /// `None` before the first non-empty [`sync`](Self::sync). Callers encode
    /// draws against this handle; slot `i` sits at byte offset `i * stride`.
    pub fn buffer(&self) -> Option<BufferId> {
        self.buffer
    }

    /// The device bytes its buffer holds: its capacity at its stride, 0
    /// before its first upload.
    pub fn bytes(&self) -> u64 {
        if self.buffer().is_some() {
            (self.capacity() * Self::STRIDE) as u64
        } else {
            0
        }
    }

    /// Capacity of the device buffer in elements (its high-water mark).
    pub fn capacity(&self) -> usize {
        self.capacity
    }

    /// Number of slots currently live in the device buffer (last frame's count).
    pub fn len(&self) -> usize {
        self.shadow.len()
    }

    /// Whether the pool holds no live slots.
    pub fn is_empty(&self) -> bool {
        self.shadow.is_empty()
    }

    /// What the device buffer holds, slot by slot.
    #[cfg(test)]
    pub(crate) fn shadow(&self) -> &[T] {
        &self.shadow
    }

    /// Bytes uploaded by the most recent [`sync`](Self::sync): the changed slots
    /// (or the whole array on a grow) times the element stride. Zero after an
    /// unchanged frame. The renderer sums this across its pools into
    /// `FrameStats::gpu_upload_bytes`.
    pub fn last_upload_bytes(&self) -> usize {
        self.last_upload_bytes
    }

    /// Reconcile the device buffer with `instances`, the family's freshly
    /// lowered draw-order array, uploading only the slots that changed.
    ///
    /// Returns the number of `write_buffer` calls issued this frame (0 when the
    /// array is byte-identical to last frame) — used by counters and the
    /// steady-state test to prove a local change stays a local upload.
    ///
    /// The buffer grows (cold path, one buffer create + one retire of the old
    /// buffer) when `instances.len()` first exceeds the capacity; a grow forces
    /// a single full upload of the new contents. Otherwise the array is diffed
    /// against the shadow, the changed slots are handed to the dirty-range
    /// [`coalescer`](super::coalescer), and each coalesced range is uploaded as
    /// one contiguous [`write_buffer`](viso_gpu::GpuBackend::write_buffer) —
    /// runs separated by a short clean gap merge into one, wider gaps split.
    pub fn sync<B: GpuBackend>(&mut self, backend: &mut B, instances: &[T]) -> usize {
        let writes = self.upload_changes(backend, instances);
        // The shadow now mirrors exactly `instances`.
        self.shadow.clear();
        self.shadow.extend_from_slice(instances);
        writes
    }

    /// [`sync`](Self::sync), taking `instances` as the shadow rather than
    /// copying them: `instances` is left holding the previous shadow, for a
    /// caller that clears and refills it before its next sync.
    pub fn sync_taking<B: GpuBackend>(&mut self, backend: &mut B, instances: &mut Vec<T>) -> usize {
        let writes = self.upload_changes(backend, instances);
        core::mem::swap(&mut self.shadow, instances);
        writes
    }

    /// Upload the slots `kept` noted as changed since it was last synced,
    /// the array being what the device buffer holds once it has: the pool
    /// keeps no shadow of it. Coalesces and counts like [`sync`](Self::sync);
    /// returns the number of `write_buffer` calls.
    pub(crate) fn sync_kept<B: GpuBackend>(
        &mut self,
        backend: &mut B,
        kept: &mut super::lowered::Kept<T>,
    ) -> usize {
        let len = kept.len;
        if self.quiet_for(len) {
            // The buffer it trades for holds nothing yet.
            self.shrink(backend);
            kept.synced = 0;
        }
        // What lies past the array is not drawn: it goes, and comes back as
        // written anew.
        kept.slots.truncate(len);
        kept.synced = kept.synced.min(len);
        let changed = core::mem::take(&mut kept.changed);
        let whole = core::mem::take(&mut kept.all);
        self.churned = false;
        let mut writes = 0;
        let mut uploaded_slots = 0;
        if len > 0 && len > self.capacity {
            self.grow(backend, len);
            kept.synced = 0;
        }
        if len == 0 {
        } else if whole || kept.synced == 0 {
            self.upload_run(backend, 0, &kept.slots[..len]);
            writes = 1;
            uploaded_slots = len;
        } else {
            let mut changed = changed;
            // Writes back over the array come after the ones in order.
            if changed.windows(2).any(|w| w[1].0 < w[0].0) {
                changed.sort_unstable();
            }
            let mut runs = Runs::default();
            for &(start, end) in &changed {
                let end = end.min(len);
                if start >= end {
                    continue;
                }
                if let Some(Range { start, len: n }) = runs.push_run(start, end - start) {
                    self.upload_run(backend, start, &kept.slots[start..start + n]);
                    writes += 1;
                    uploaded_slots += n;
                }
            }
            if let Some(Range { start, len: n }) = runs.finish() {
                self.upload_run(backend, start, &kept.slots[start..start + n]);
                writes += 1;
                uploaded_slots += n;
            }
            kept.changed = changed;
        }
        kept.changed.clear();
        kept.synced = len;
        self.last_upload_bytes = uploaded_slots * Self::STRIDE;
        #[cfg(test)]
        {
            self.shadow.clear();
            self.shadow.extend_from_slice(&kept.slots[..len]);
        }
        writes
    }

    /// Upload the slots of `instances` that differ from the shadow, leaving
    /// the shadow as it was.
    fn upload_changes<B: GpuBackend>(&mut self, backend: &mut B, instances: &[T]) -> usize {
        if self.quiet_for(instances.len()) {
            self.shrink(backend);
        }
        if instances.is_empty() {
            // Nothing to draw this frame. The device buffer is retained (no
            // shrink); the renderer simply draws no slots. The shadow empties
            // with the array, so a later frame that re-adds slots diffs
            // against an empty prefix and uploads them.
            self.last_upload_bytes = 0;
            self.churned = false;
            return 0;
        }

        if instances.len() > self.capacity {
            self.grow(backend, instances.len());
            self.upload_run(backend, 0, instances);
            self.last_upload_bytes = instances.len() * Self::STRIDE;
            self.churned = false;
            return 1;
        }

        let kept = self.shadow.len().min(instances.len());
        if self.churned && kept > 2 * DIFF_BLOCK {
            let head = ..kept.min(DIFF_BLOCK);
            let tail = kept.saturating_sub(DIFF_BLOCK)..kept;
            let differs = |r: &[T], s: &[T]| gpu_pod_bytes(r) != gpu_pod_bytes(s);
            if differs(&self.shadow[head], &instances[head])
                && differs(&self.shadow[tail.clone()], &instances[tail])
            {
                self.upload_run(backend, 0, instances);
                self.last_upload_bytes = instances.len() * Self::STRIDE;
                return 1;
            }
        }

        // Within capacity: diff element by element against the shadow,
        // coalescing the changed slots into a few ranges (bridging short clean
        // gaps) and uploading each as one contiguous write as it closes. Slots
        // beyond the shadow's current length are new this frame and always
        // count as changed. An unchanged frame closes no range and issues zero
        // uploads.
        let mut runs = Runs::default();
        let mut writes = 0;
        let mut uploaded_slots = 0;
        let mut close = |pool: &mut Self, closed: Option<Range>| {
            if let Some(Range { start, len }) = closed {
                pool.upload_run(backend, start, &instances[start..start + len]);
                writes += 1;
                uploaded_slots += len;
            }
        };
        // A block the shadow holds alike is passed over at once; in any
        // other, each run of changed slots is folded in whole.
        let mut at = 0;
        while at < kept {
            let end = (at + DIFF_BLOCK).min(kept);
            if gpu_pod_bytes(&self.shadow[at..end]) != gpu_pod_bytes(&instances[at..end]) {
                let mut i = at;
                while i < end {
                    if same(&self.shadow[i], &instances[i]) {
                        i += 1;
                        continue;
                    }
                    let from = i;
                    while i < end && !same(&self.shadow[i], &instances[i]) {
                        i += 1;
                    }
                    let closed = runs.push_run(from, i - from);
                    close(self, closed);
                }
            }
            at = end;
        }
        if kept < instances.len() {
            let closed = runs.push_run(kept, instances.len() - kept);
            close(self, closed);
        }
        close(self, runs.finish());
        self.last_upload_bytes = uploaded_slots * Self::STRIDE;
        self.churned = uploaded_slots == instances.len();
        writes
    }

    /// Upload the slots of `ranges` (each `(start, len)`, by ascending
    /// start; a slot two of them hold, once) that differ from the device
    /// buffer, after a frame rewrote only those slots of the array the last
    /// [`sync`](Self::sync) uploaded. Coalesces and counts like `sync`;
    /// returns the number of `write_buffer` calls.
    pub fn write_slots<B: GpuBackend>(
        &mut self,
        backend: &mut B,
        instances: &[T],
        ranges: impl Iterator<Item = (usize, usize)>,
    ) -> usize {
        debug_assert_eq!(instances.len(), self.shadow.len(), "same array as synced");
        let mut runs = Runs::default();
        let mut writes = 0;
        let mut uploaded_slots = 0;
        let mut upload = |pool: &mut Self, backend: &mut B, run: Range| {
            let slots = run.start..run.start + run.len;
            pool.upload_run(backend, run.start, &instances[slots.clone()]);
            pool.shadow[slots.clone()].copy_from_slice(&instances[slots]);
            writes += 1;
            uploaded_slots += run.len;
        };
        let differs = |r: &[T], s: &[T]| gpu_pod_bytes(r) != gpu_pod_bytes(s);
        let mut next = 0;
        for (start, len) in ranges {
            let from = start.max(next);
            let end = start + len;
            next = next.max(end);
            if from >= end {
                continue;
            }
            // A long range that differs at both ends was most likely
            // rewritten whole (a batch that moved): it goes up without a
            // look at each slot.
            let whole = end - from > 2 * DIFF_BLOCK && {
                let head = from..from + DIFF_BLOCK;
                let tail = end - DIFF_BLOCK..end;
                differs(&self.shadow[head.clone()], &instances[head])
                    && differs(&self.shadow[tail.clone()], &instances[tail])
            };
            if whole {
                if let Some(run) = runs.push_run(from, end - from) {
                    upload(self, backend, run);
                }
                continue;
            }
            // A block the shadow holds alike is passed over at once.
            let mut at = from;
            while at < end {
                let block = (at + DIFF_BLOCK).min(end);
                if differs(&self.shadow[at..block], &instances[at..block]) {
                    let mut i = at;
                    while i < block {
                        if same(&self.shadow[i], &instances[i]) {
                            i += 1;
                            continue;
                        }
                        let changed = i;
                        while i < block && !same(&self.shadow[i], &instances[i]) {
                            i += 1;
                        }
                        if let Some(run) = runs.push_run(changed, i - changed) {
                            upload(self, backend, run);
                        }
                    }
                }
                at = block;
            }
        }
        if let Some(run) = runs.finish() {
            upload(self, backend, run);
        }
        self.last_upload_bytes = uploaded_slots * Self::STRIDE;
        self.churned = false;
        writes
    }

    /// The slots the device buffer holds, for a caller that rewrites them in
    /// place and then [`flush`](Self::flush)es what it rewrote: the array is
    /// kept here alone, with no copy of its own to diff against.
    pub fn resident_mut(&mut self) -> &mut Vec<T> {
        &mut self.shadow
    }

    /// Upload the slots of `ranges` (each `(start, len)`, sorted by start
    /// here) of the array [`resident_mut`](Self::resident_mut) holds, after
    /// a frame rewrote those alone; a buffer the array outgrew grows and takes
    /// it whole. Runs closer than the coalescer's gap go up as one. Returns
    /// the number of `write_buffer` calls.
    pub fn flush<B: GpuBackend>(
        &mut self,
        backend: &mut B,
        ranges: &mut [(usize, usize)],
    ) -> usize {
        self.churned = false;
        let len = self.shadow.len();
        if len > self.capacity {
            let held = core::mem::take(&mut self.shadow);
            self.grow(backend, len);
            self.shadow = held;
            self.upload_run(backend, 0, &self.shadow);
            self.last_upload_bytes = len * Self::STRIDE;
            return 1;
        }
        ranges.sort_unstable_by_key(|&(start, _)| start);
        let mut runs = Runs::default();
        let (mut writes, mut slots) = (0, 0);
        let mut next = 0;
        for &(start, n) in ranges.iter() {
            let from = start.max(next);
            let end = (start + n).min(len);
            next = next.max(end);
            if from >= end {
                continue;
            }
            if let Some(run) = runs.push_run(from, end - from) {
                self.upload_run(
                    backend,
                    run.start,
                    &self.shadow[run.start..run.start + run.len],
                );
                writes += 1;
                slots += run.len;
            }
        }
        if let Some(run) = runs.finish() {
            self.upload_run(
                backend,
                run.start,
                &self.shadow[run.start..run.start + run.len],
            );
            writes += 1;
            slots += run.len;
        }
        self.last_upload_bytes = slots * Self::STRIDE;
        writes
    }

    /// Upload the slots `instances` holds past the array the last upload left,
    /// after a frame only appended to it; a buffer too small grows and takes
    /// the whole array. Returns the number of `write_buffer` calls.
    pub fn append<B: GpuBackend>(&mut self, backend: &mut B, instances: &[T]) -> usize {
        let from = self.shadow.len();
        debug_assert!(instances.len() >= from, "an appended array");
        self.churned = false;
        if instances.len() == from {
            self.last_upload_bytes = 0;
            return 0;
        }
        if instances.len() > self.capacity {
            return self.sync(backend, instances);
        }
        self.upload_run(backend, from, &instances[from..]);
        self.shadow.extend_from_slice(&instances[from..]);
        self.last_upload_bytes = (instances.len() - from) * Self::STRIDE;
        1
    }

    /// Counts a sync of `len` slots towards a shrink; whether the buffer has
    /// now stayed under a quarter full for [`SHRINK_AFTER`] syncs.
    #[inline]
    fn quiet_for(&mut self, len: usize) -> bool {
        if len * 4 >= self.capacity || self.capacity * Self::STRIDE <= SHRINK_FLOOR {
            self.quiet = 0;
            self.quiet_peak = 0;
            return false;
        }
        self.quiet += 1;
        self.quiet_peak = self.quiet_peak.max(len);
        self.quiet >= SHRINK_AFTER
    }

    /// Trades the buffer for one twice the quiet spell's peak, or none when
    /// the spell drew nothing. The next upload fills it whole.
    #[cold]
    fn shrink<B: GpuBackend>(&mut self, backend: &mut B) {
        let peak = self.quiet_peak;
        self.quiet = 0;
        self.quiet_peak = 0;
        if peak == 0 {
            self.release(backend);
            self.shadow = Vec::new();
            return;
        }
        self.grow(backend, peak * 2);
        self.shadow.shrink_to(self.capacity);
    }

    /// Destroy the device buffer through the backend's deferred-destruction
    /// path and forget every slot, leaving the pool as [`new`](Self::new) made
    /// it.
    pub fn release<B: GpuBackend>(&mut self, backend: &mut B) {
        if let Some(buffer) = self.buffer.take() {
            backend.destroy_buffer(buffer);
        }
        self.capacity = 0;
        self.shadow.clear();
        self.last_upload_bytes = 0;
        self.churned = false;
        self.quiet = 0;
        self.quiet_peak = 0;
    }

    /// Replace the device buffer with one of at least `needed` elements,
    /// retiring the old buffer through the backend's deferred-destruction path.
    ///
    /// Cold path only (a frame whose instance count first exceeds the high-water
    /// mark, or a shrink). Capacity rounds up to a power of two so growth is
    /// amortized.
    #[cold]
    fn grow<B: GpuBackend>(&mut self, backend: &mut B, needed: usize) {
        let new_cap = needed.next_power_of_two();
        if let Some(old) = self.buffer.take() {
            // Deferred/epoch-reclaimed: the old buffer may still be read by an
            // in-flight frame, so the backend retires it and frees it once its
            // epoch passes — never leaked, never freed early.
            backend.destroy_buffer(old);
        }
        self.buffer = Some(backend.create_buffer(&BufferDesc {
            size: new_cap * Self::STRIDE,
            usage: self.usage,
            label: self.label,
        }));
        self.capacity = new_cap;
        // The freshly created buffer holds no valid slots; force the caller's
        // full re-upload by dropping the shadow.
        self.shadow.clear();
    }

    /// Upload `run` (a contiguous slice of elements) starting at slot `start`.
    fn upload_run<B: GpuBackend>(&self, backend: &mut B, start: usize, run: &[T]) {
        let buffer = self.buffer.expect("buffer created before upload");
        backend.write_buffer(buffer, start * Self::STRIDE, gpu_pod_bytes(run));
    }
}

/// Whether two elements hold the same bytes: one integer compare per word,
/// where a float compare would treat an unchanged NaN as changed.
#[inline(always)]
fn same<T: Copy + 'static>(a: &T, b: &T) -> bool {
    gpu_pod_bytes(core::slice::from_ref(a)) == gpu_pod_bytes(core::slice::from_ref(b))
}

/// View a slice of POD elements as the raw bytes to upload.
fn gpu_pod_bytes<T: Copy + 'static>(elems: &[T]) -> &[u8] {
    // SAFETY: every `T` a pool is instantiated with is a plain-old-data element
    // whose in-memory bytes are exactly its device-buffer representation — the
    // four instance structs are `#[derive(GpuPod)]` (`#[repr(C)]`, POD scalars,
    // no padding surprises) and the index stream is `u32`. Reinterpreting the
    // element slice as bytes reads initialized memory only; the returned view
    // lives as long as the borrow of `elems` and is read-only.
    unsafe {
        core::slice::from_raw_parts(elems.as_ptr() as *const u8, core::mem::size_of_val(elems))
    }
}
