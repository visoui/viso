//! Persistent instance pool invariants: a local change costs a
//! local upload, never a full-scene re-upload.
//!
//! [`InstancePool`] keeps a CPU shadow of what currently sits in its device
//! buffer and, on [`sync`](InstancePool::sync), diffs the freshly lowered
//! draw-order array against that shadow, uploading only the maximal runs of
//! changed slots. These tests drive `sync` against a real [`CpuRaster`]
//! and assert that contract through its observable surface — the write
//! count `sync` returns, `buffer()`/`capacity()`/`len()`, and the backend's
//! `buffer_count()` (create/retire accounting) — to prove:
//!
//! - a first non-empty frame creates the buffer and uploads once;
//! - an unchanged frame issues **zero** uploads;
//! - a one-slot repaint issues **one** minimal upload, and a stable slot keeps
//!   its place across frames (never re-uploaded);
//! - two separated changed slots issue two runs, adjacent ones coalesce to one;
//! - emptying the frame draws nothing and leaves no live slots;
//! - exceeding capacity grows once (buffer_count +1, a new buffer identity,
//!   the old buffer retired) and forces a single full upload;
//! - a large buffer left under a quarter full for long enough shrinks to twice
//!   its use, and a small one never does.

use viso_gpu::{BufferUsage, CpuRaster};
use viso_render::QuadInstance;
use viso_render::pool::{InstancePool, SHRINK_AFTER, SHRINK_FLOOR};

/// A quad instance whose bytes are fully determined by `tag`, so two instances
/// with different tags always compare unequal (a repaint) and equal tags never
/// do (a stable slot).
fn quad(tag: f32) -> QuadInstance {
    QuadInstance {
        rect_pos: [tag, tag],
        rect_size: [10.0, 10.0],
        color: [tag, 0.0, 0.0, 1.0],
        radius: 0.0,
        border_width: 0.0,
        border_color: [0.0, 0.0, 0.0, 0.0],
    }
}

/// A new empty pool never touches the GPU.
#[test]
fn empty_pool_has_no_buffer() {
    let gpu = CpuRaster::new();
    let pool: InstancePool<QuadInstance> = InstancePool::new(BufferUsage::INSTANCE, "test-quads");
    assert_eq!(pool.buffer(), None);
    assert_eq!(pool.capacity(), 0);
    assert_eq!(pool.len(), 0);
    assert!(pool.is_empty());
    assert_eq!(gpu.buffer_count(), 0);
}

/// First non-empty sync creates one buffer and uploads the whole array once;
/// re-syncing the identical array uploads nothing.
#[test]
fn first_frame_uploads_once_then_unchanged_uploads_zero() {
    let mut gpu = CpuRaster::new();
    let mut pool: InstancePool<QuadInstance> =
        InstancePool::new(BufferUsage::INSTANCE, "test-quads");

    let frame = [quad(1.0), quad(2.0), quad(3.0)];

    // First frame: buffer created, one full upload.
    assert_eq!(pool.sync(&mut gpu, &frame), 1);
    assert_eq!(gpu.buffer_count(), 1);
    assert!(pool.buffer().is_some());
    assert_eq!(pool.len(), 3);
    assert!(pool.capacity() >= 3);

    // Identical frame: byte-for-byte match against the shadow, zero uploads,
    // same buffer, no new allocation.
    let buffer_before = pool.buffer();
    assert_eq!(pool.sync(&mut gpu, &frame), 0);
    assert_eq!(gpu.buffer_count(), 1);
    assert_eq!(pool.buffer(), buffer_before);
    assert_eq!(pool.len(), 3);
}

/// A single-slot repaint uploads exactly one run; the unchanged slots keep
/// their place and are not re-uploaded.
#[test]
fn one_slot_change_uploads_one_run() {
    let mut gpu = CpuRaster::new();
    let mut pool: InstancePool<QuadInstance> =
        InstancePool::new(BufferUsage::INSTANCE, "test-quads");

    let base = [quad(1.0), quad(2.0), quad(3.0)];
    pool.sync(&mut gpu, &base);
    let buffer = pool.buffer();

    // Repaint only the middle slot.
    let mut changed = base;
    changed[1] = quad(9.0);
    assert_eq!(pool.sync(&mut gpu, &changed), 1);
    // No grow: same buffer, no new create.
    assert_eq!(pool.buffer(), buffer);
    assert_eq!(gpu.buffer_count(), 1);

    // Settle: re-syncing the now-current array uploads nothing.
    assert_eq!(pool.sync(&mut gpu, &changed), 0);
}

/// Changed slots far apart upload as two separate ranges; adjacent or
/// near-adjacent changed slots (within the coalescer's gap threshold) merge
/// into one range. The gap-threshold arithmetic itself lives in the coalescer's
/// own unit tests; here we confirm the pool routes uploads through it.
#[test]
fn separated_changes_split_near_changes_merge() {
    let mut gpu = CpuRaster::new();
    let mut pool: InstancePool<QuadInstance> =
        InstancePool::new(BufferUsage::INSTANCE, "test-quads");

    let base: Vec<QuadInstance> = (0..16).map(|i| quad(i as f32)).collect();
    pool.sync(&mut gpu, &base);

    // Change slots 1 and 12: a wide clean gap between them -> two ranges.
    let mut split = base.clone();
    split[1] = quad(101.0);
    split[12] = quad(112.0);
    assert_eq!(pool.sync(&mut gpu, &split), 2);

    // Change slots 1 and 2 (adjacent) -> one coalesced range.
    let mut merged = split.clone();
    merged[1] = quad(201.0);
    merged[2] = quad(202.0);
    assert_eq!(pool.sync(&mut gpu, &merged), 1);
}

/// An empty frame draws nothing and leaves no live slots, but keeps the buffer
/// (no shrink); re-adding slots re-uploads them.
#[test]
fn empty_frame_clears_live_slots_without_destroying_buffer() {
    let mut gpu = CpuRaster::new();
    let mut pool: InstancePool<QuadInstance> =
        InstancePool::new(BufferUsage::INSTANCE, "test-quads");

    let frame = [quad(1.0), quad(2.0)];
    pool.sync(&mut gpu, &frame);
    let buffer = pool.buffer();
    assert_eq!(gpu.buffer_count(), 1);

    // Empty frame: nothing drawn, no live slots, buffer retained.
    assert_eq!(pool.sync(&mut gpu, &[]), 0);
    assert_eq!(pool.len(), 0);
    assert!(pool.is_empty());
    assert_eq!(pool.buffer(), buffer);
    assert_eq!(gpu.buffer_count(), 1);

    // Re-adding slots re-uploads against the emptied shadow.
    assert_eq!(pool.sync(&mut gpu, &frame), 1);
    assert_eq!(pool.len(), 2);
}

/// Exceeding capacity grows once: a new buffer is created (buffer_count +1,
/// a fresh identity) and the old buffer is retired through the deferred path.
/// The grow forces a single full upload.
#[test]
fn growth_creates_new_buffer_and_retires_old() {
    let mut gpu = CpuRaster::new();
    let mut pool: InstancePool<QuadInstance> =
        InstancePool::new(BufferUsage::INSTANCE, "test-quads");

    // First frame establishes some capacity.
    let small = [quad(1.0), quad(2.0), quad(3.0)];
    pool.sync(&mut gpu, &small);
    let cap0 = pool.capacity();
    let buffer0 = pool.buffer();
    assert_eq!(gpu.buffer_count(), 1);

    // A frame larger than capacity forces exactly one grow.
    let big: Vec<QuadInstance> = (0..cap0 + 1).map(|i| quad(i as f32)).collect();
    assert_eq!(pool.sync(&mut gpu, &big), 1);

    // A new buffer was created (create count +1) and the identity changed; the
    // old buffer was handed to the retire path rather than leaked.
    assert_eq!(gpu.buffer_count(), 2);
    assert_ne!(pool.buffer(), buffer0);
    assert!(pool.capacity() > cap0);
    assert_eq!(pool.len(), big.len());

    // After the grow the shadow mirrors the new contents: a re-sync is silent.
    assert_eq!(pool.sync(&mut gpu, &big), 0);
    // No spurious second grow.
    assert_eq!(gpu.buffer_count(), 2);
}

/// The pool works with the `u32` index stream (a POD element type that is not a
/// `#[derive(GpuPod)]` instance struct): the same diff/upload contract holds.
#[test]
fn u32_index_stream_diffs_like_instances() {
    let mut gpu = CpuRaster::new();
    let mut pool: InstancePool<u32> = InstancePool::new(BufferUsage::INDEX, "test-indices");

    let base = [0u32, 1, 2, 0, 2, 3];
    assert_eq!(pool.sync(&mut gpu, &base), 1);
    assert_eq!(pool.sync(&mut gpu, &base), 0);

    let mut changed = base;
    changed[4] = 5;
    assert_eq!(pool.sync(&mut gpu, &changed), 1);
    assert_eq!(pool.len(), 6);
}

/// A buffer above the floor that stays under a quarter full for
/// `SHRINK_AFTER` syncs is traded for one twice the spell's peak, filled
/// whole; a sync at a quarter or more starts the count again.
#[test]
fn a_long_quiet_buffer_shrinks_to_twice_its_use() {
    let mut gpu = CpuRaster::new();
    let mut pool: InstancePool<QuadInstance> =
        InstancePool::new(BufferUsage::INSTANCE, "test-quads");
    let stride = size_of::<QuadInstance>();
    let big: Vec<QuadInstance> = (0..2 * SHRINK_FLOOR / stride)
        .map(|i| quad(i as f32))
        .collect();
    pool.sync(&mut gpu, &big);
    let large = pool.capacity();
    let small: Vec<QuadInstance> = (0..100).map(|i| quad(i as f32)).collect();
    let few = &small[..60];

    for _ in 0..SHRINK_AFTER - 1 {
        pool.sync(&mut gpu, few);
    }
    pool.sync(&mut gpu, &big[..large / 4]);
    for _ in 0..SHRINK_AFTER - 1 {
        pool.sync(&mut gpu, if pool.len() == 60 { &small } else { few });
    }
    assert_eq!(
        pool.capacity(),
        large,
        "a quarter-full sync restarted the count"
    );

    let buffer = pool.buffer();
    assert_eq!(
        pool.sync(&mut gpu, few),
        1,
        "the new buffer is filled whole"
    );
    assert_eq!(
        pool.capacity(),
        256,
        "twice the peak of 100, to a power of two"
    );
    assert_ne!(pool.buffer(), buffer);
    assert_eq!(pool.sync(&mut gpu, few), 0);
}

/// A buffer at the floor or under it keeps its size however little it holds.
#[test]
fn a_small_buffer_never_shrinks() {
    let mut gpu = CpuRaster::new();
    let mut pool: InstancePool<QuadInstance> =
        InstancePool::new(BufferUsage::INSTANCE, "test-quads");
    let stride = size_of::<QuadInstance>();
    let at_floor = (SHRINK_FLOOR / stride + 1).next_power_of_two() / 2;
    let full: Vec<QuadInstance> = (0..at_floor).map(|i| quad(i as f32)).collect();
    pool.sync(&mut gpu, &full);
    let capacity = pool.capacity();
    for _ in 0..SHRINK_AFTER * 2 {
        pool.sync(&mut gpu, &full[..1]);
    }
    assert_eq!(pool.capacity(), capacity);
}

/// A large buffer that draws nothing for the whole spell is given back.
#[test]
fn a_long_empty_buffer_is_given_back() {
    let mut gpu = CpuRaster::new();
    let mut pool: InstancePool<QuadInstance> =
        InstancePool::new(BufferUsage::INSTANCE, "test-quads");
    let stride = size_of::<QuadInstance>();
    let big: Vec<QuadInstance> = (0..2 * SHRINK_FLOOR / stride)
        .map(|i| quad(i as f32))
        .collect();
    pool.sync(&mut gpu, &big);
    for _ in 0..SHRINK_AFTER {
        pool.sync(&mut gpu, &[]);
    }
    assert_eq!(pool.buffer(), None);
    assert_eq!(pool.capacity(), 0);
    assert_eq!(pool.sync(&mut gpu, &big[..3]), 1);
}

/// A frame of `n` quads tagged from `base`.
fn shifted(n: usize, base: f32) -> Vec<QuadInstance> {
    (0..n).map(|i| quad(base + i as f32)).collect()
}

/// An array rewritten whole each frame uploads whole in one write, and the
/// first frame that keeps an end goes back to uploading only what changed.
#[test]
fn a_rewritten_array_uploads_whole_until_a_frame_keeps_an_end() {
    let mut gpu = CpuRaster::new();
    let mut pool: InstancePool<QuadInstance> =
        InstancePool::new(BufferUsage::INSTANCE, "test-quads");
    let stride = size_of::<QuadInstance>();
    let n = 1000;
    pool.sync(&mut gpu, &shifted(n, 0.0));
    for f in 1..4 {
        assert_eq!(pool.sync(&mut gpu, &shifted(n, f as f32 * 10_000.0)), 1);
        assert_eq!(pool.last_upload_bytes(), n * stride);
    }
    let mut kept = shifted(n, 30_000.0);
    kept[500] = quad(-1.0);
    assert_eq!(pool.sync(&mut gpu, &kept), 1);
    assert_eq!(pool.last_upload_bytes(), stride);
    kept[0] = quad(-2.0);
    kept[n - 1] = quad(-3.0);
    assert_eq!(pool.sync(&mut gpu, &kept), 2);
    assert_eq!(pool.last_upload_bytes(), 2 * stride);
}

/// Whether `gpu` holds `frame` in `pool`'s buffer.
fn held(gpu: &CpuRaster, pool: &InstancePool<QuadInstance>, frame: &[QuadInstance]) -> bool {
    let bytes = gpu.buffer_bytes(pool.buffer().unwrap()).unwrap();
    // SAFETY: `QuadInstance` is plain `f32`s with no padding; the slice is
    // borrowed for as long as its bytes are read.
    let want =
        unsafe { core::slice::from_raw_parts(frame.as_ptr().cast::<u8>(), size_of_val(frame)) };
    bytes[..want.len()] == *want
}

/// Slots rewritten whole go up without a look at each; a change inside them
/// (back to an older value), one outside them, and a sync all leave the
/// device holding the array.
#[test]
fn slots_rewritten_whole_leave_the_device_holding_the_array() {
    let mut gpu = CpuRaster::new();
    let mut pool: InstancePool<QuadInstance> =
        InstancePool::new(BufferUsage::INSTANCE, "test-quads");
    let stride = size_of::<QuadInstance>();
    let n = 1000;
    let first = shifted(n, 0.0);
    let mut frame = first.clone();
    pool.sync(&mut gpu, &frame);
    for (i, q) in frame[100..900].iter_mut().enumerate() {
        *q = quad(5_000.0 + i as f32);
    }
    assert_eq!(
        pool.write_slots(&mut gpu, &frame, [(100, 800)].into_iter()),
        1
    );
    assert_eq!(pool.last_upload_bytes(), 800 * stride);
    assert!(held(&gpu, &pool, &frame));
    frame[500] = first[500];
    pool.write_slots(&mut gpu, &frame, [(500, 1)].into_iter());
    assert!(held(&gpu, &pool, &frame), "a slot back to its old value");
    frame[50] = quad(-1.0);
    assert_eq!(pool.write_slots(&mut gpu, &frame, [(50, 1)].into_iter()), 1);
    assert_eq!(
        pool.last_upload_bytes(),
        stride,
        "outside, only what changed"
    );
    assert!(held(&gpu, &pool, &frame));
    frame[700] = quad(-2.0);
    pool.sync(&mut gpu, &frame);
    assert!(held(&gpu, &pool, &frame));
    assert_eq!(
        pool.sync(&mut gpu, &frame),
        0,
        "the shadow holds it all again"
    );
}

/// Syncing by taking the array leaves the pool as a copying sync would: the
/// same array again uploads nothing.
#[test]
fn a_taken_array_becomes_the_shadow() {
    let mut gpu = CpuRaster::new();
    let mut pool: InstancePool<QuadInstance> =
        InstancePool::new(BufferUsage::INSTANCE, "test-quads");
    let mut array = shifted(300, 0.0);
    assert_eq!(pool.sync_taking(&mut gpu, &mut array), 1);
    assert!(array.is_empty(), "the previous, empty shadow handed back");
    assert_eq!(pool.len(), 300);
    assert_eq!(pool.sync(&mut gpu, &shifted(300, 0.0)), 0);
    let mut next = shifted(300, 0.0);
    next[7] = quad(-1.0);
    assert_eq!(pool.sync_taking(&mut gpu, &mut next), 1);
    assert_eq!(next.len(), 300);
    assert_eq!(pool.sync(&mut gpu, &shifted(300, 0.0)), 1);
}
