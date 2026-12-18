//! The allocation-profile dimension of the dock's live seam drag: a warmed
//! drag frame must touch no heap.
//!
//! Each seam of a dock is a [`SplitBar`](viso_ui::splitter::SplitBar): one drag
//! frame writes the two panes' fill weights with `NodeStore::set_fixed_size`
//! and lays the split out again. This arms a counting global allocator and
//! drives that same work on a two-pane split, proving a warmed drag frame
//! allocates nothing.
//!
//! Run single-threaded (`--test-threads=1`): the counter is process-wide, so a
//! concurrent test's allocations would contaminate the armed window.

use std::alloc::{GlobalAlloc, Layout, System};
use std::sync::atomic::Ordering;

use viso_ui::{
    Align, Axis, BindingTable, BoxStyle, BuildCx, FlexStyle, Inset, Justify, LeafStyle, Length,
    NodeId, NodeStore, Rect, SemanticProjector, Sizing, StateStore, TextEdits, VirtualLists,
};

/// Counts heap allocations while `ARMED`; off by default so setup allocations
/// are never counted. Mirrors the other alloc packs (grid_layout_alloc.rs).
struct CountingAlloc;
// Thread-local counters: cargo runs the `#[test]`s in this binary in parallel
// on separate threads, all sharing this one process-global allocator. A
// process-global armed flag / counter would let a sibling test's allocations,
// happening on another thread while this test is inside its armed measurement
// window, race into this test's count and make the steady-state assertion
// flaky. Scoping arm state and the count to the measuring thread makes each
// test see only its own allocations — the frame path under test is
// synchronous, so every allocation it performs is on the arming thread. The
// `.load`/`.store`/`.fetch_add` API and its `Ordering` argument are kept so the
// call sites and the `GlobalAlloc` impl below are unchanged (the ordering is
// irrelevant for thread-local state and is ignored).
thread_local! {
    static ALLOCS_CELL: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
    static ARMED_CELL: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
}
struct TlsBool;
struct TlsUsize;
impl TlsBool {
    fn load(&self, _: Ordering) -> bool {
        ARMED_CELL.with(std::cell::Cell::get)
    }
    fn store(&self, v: bool, _: Ordering) {
        ARMED_CELL.with(|c| c.set(v));
    }
}
impl TlsUsize {
    fn load(&self, _: Ordering) -> usize {
        ALLOCS_CELL.with(std::cell::Cell::get)
    }
    fn store(&self, v: usize, _: Ordering) {
        ALLOCS_CELL.with(|c| c.set(v));
    }
    fn fetch_add(&self, v: usize, _: Ordering) {
        ALLOCS_CELL.with(|c| c.set(c.get() + v));
    }
}
static ALLOCS: TlsUsize = TlsUsize;
static ARMED: TlsBool = TlsBool;

// SAFETY: forwards every call to the system allocator unchanged; the only added
// behavior is a relaxed counter increment on allocation while armed.
unsafe impl GlobalAlloc for CountingAlloc {
    unsafe fn alloc(&self, layout: Layout) -> *mut u8 {
        if ARMED.load(Ordering::Relaxed) {
            ALLOCS.fetch_add(1, Ordering::Relaxed);
        }
        // SAFETY: `layout` is the caller's, valid for `alloc`; the system allocator gets it unchanged.
        unsafe { System.alloc(layout) }
    }
    unsafe fn dealloc(&self, ptr: *mut u8, layout: Layout) {
        // SAFETY: `ptr` was allocated by `System` with `layout`, through this allocator.
        unsafe { System.dealloc(ptr, layout) }
    }
    unsafe fn realloc(&self, ptr: *mut u8, layout: Layout, new_size: usize) -> *mut u8 {
        if ARMED.load(Ordering::Relaxed) {
            ALLOCS.fetch_add(1, Ordering::Relaxed);
        }
        // SAFETY: `ptr` was allocated by `System` with `layout`, and the caller upholds `realloc`'s contract.
        unsafe { System.realloc(ptr, layout, new_size) }
    }
}

#[global_allocator]
static ALLOCATOR: CountingAlloc = CountingAlloc;

const SURFACE: Rect = Rect {
    x: 0.0,
    y: 0.0,
    w: 1200.0,
    h: 800.0,
};

/// The reactive stores a `with_reactive` `BuildCx` needs, kept alive alongside the
/// node store so the built split's binding/state references stay valid.
struct Reactive {
    states: StateStore,
    bindings: BindingTable,
    lists: VirtualLists,
    text_edits: TextEdits,
    projectors: SemanticProjector,
}

impl Reactive {
    fn new() -> Self {
        Reactive {
            states: StateStore::new(),
            bindings: BindingTable::new(),
            lists: VirtualLists::new(),
            text_edits: TextEdits::new(),
            projectors: SemanticProjector::new(),
        }
    }
}

/// A row flex of two fill panes, the shape one dock split builds, and the two
/// panes a seam drag sizes. Mirrors the bench's `build_split_scene`.
fn build_split_scene() -> (NodeStore, NodeId, NodeId, NodeId) {
    let mut store = NodeStore::new();
    let mut r = Reactive::new();
    let mut pane_a = None;
    let mut pane_b = None;
    let root = {
        let mut cx = BuildCx::with_reactive(
            &mut store,
            &mut r.states,
            &mut r.bindings,
            &mut r.lists,
            &mut r.text_edits,
            &mut r.projectors,
        );
        let a_out = &mut pane_a;
        let b_out = &mut pane_b;
        cx.flex(
            FlexStyle {
                axis: Axis::Row,
                gap: 0.0,
                padding: Inset::all(0.0),
                align: Align::Stretch,
                justify: Justify::Start,
                size: Sizing::fill(),
                style: BoxStyle::NONE,
            },
            |cx| {
                let a = cx.leaf(LeafStyle {
                    size: Sizing::fill(),
                    style: BoxStyle::NONE,
                });
                let b = cx.leaf(LeafStyle {
                    size: Sizing::fill(),
                    style: BoxStyle::NONE,
                });
                *a_out = Some(a.id());
                *b_out = Some(b.id());
            },
        )
        .id()
    };
    (
        store,
        root,
        pane_a.expect("pane A built"),
        pane_b.expect("pane B built"),
    )
}

/// Sizes `pane` to `weight` of a row's leftover space, as a seam drag does.
fn weigh(store: &mut NodeStore, pane: NodeId, weight: f32) {
    store.set_fixed_size(
        pane,
        Sizing {
            width: Length::Fill { weight },
            height: Length::fill(),
        },
    );
}

/// A warmed seam-drag frame, which writes both panes' weights and lays the
/// split out again, allocates nothing: the relayout re-runs the parent's fill
/// sweep into the reused scratch.
#[test]
fn a_warmed_seam_drag_frame_is_allocation_free() {
    let (mut store, root, pane_a, pane_b) = build_split_scene();
    let mut scratch = Vec::new();

    // Warm the layout scratch and the store's internal buffers to steady capacity
    // by driving several drag frames at varying fractions.
    let mut f = 0.5_f32;
    for _ in 0..8 {
        f = if f > 0.7 { 0.3 } else { f + 0.05 };
        weigh(&mut store, pane_a, f);
        weigh(&mut store, pane_b, 1.0 - f);
        store.layout(root, SURFACE, &mut scratch);
    }

    // Two armed drag frames.
    let mut frame_allocs = [0usize; 2];
    for slot in frame_allocs.iter_mut() {
        f = if f > 0.7 { 0.3 } else { f + 0.05 };
        ALLOCS.store(0, Ordering::Relaxed);
        ARMED.store(true, Ordering::Relaxed);
        weigh(&mut store, pane_a, f);
        weigh(&mut store, pane_b, 1.0 - f);
        store.layout(root, SURFACE, &mut scratch);
        ARMED.store(false, Ordering::Relaxed);
        *slot = ALLOCS.load(Ordering::Relaxed);
    }

    assert_eq!(
        frame_allocs,
        [0, 0],
        "a warmed seam-drag frame writes two fill weights and re-runs the parent's \
         fill sweep into reused scratch with no heap"
    );
}
