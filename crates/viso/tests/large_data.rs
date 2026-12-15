//! How lists, reordering, structure hooks, keyed `for` and the file tree hold
//! up as their data grows: time, allocations and the memory kept. Probes, not
//! checks: run them in release and read the numbers.
//!
//! `cargo test --release -p viso --features headless --test large_data -- --ignored --nocapture --test-threads=1`
#![cfg(feature = "headless")]

use std::alloc::{GlobalAlloc, Layout, System};
use std::cell::Cell;
use std::sync::atomic::{AtomicIsize, AtomicUsize, Ordering};
use std::time::{Duration, Instant};

use viso::__test_support::{DrivenApp, drive_scripted};
use viso::platform::{
    KeyCode, Modifiers, PointerButtons, PointerPhase, RawEvent, RawKey, RawPointer, RawScroll,
    ScrollPhase, WindowId,
};
use viso::prelude::*;
use viso::render::Rect;
use viso::ui::{
    Axis, BindingTable, BoxStyle, EffectStore, FlexStyle, LeafStyle, Length, NodeStore,
    SemanticProjector, Sizing, StateStore, StateValue, TextEdits, Vec2, VirtualListStyle,
    VirtualLists, WindowConfig, virtual_list,
};
use viso::widgets::{
    NodeKey, ReorderHandleStyle, ScrollViewStyle, TreeNode, VirtualListViewStyle, file_tree,
    progress_bar, reorder_handle, scroll, virtual_list as list_widget,
};

/// Counts the bytes held and the allocations made.
struct Counting;

static LIVE: AtomicIsize = AtomicIsize::new(0);
static ALLOCS: AtomicUsize = AtomicUsize::new(0);
/// Live bytes by the power of two each allocation's size rounds up to.
static BUCKETS: [AtomicIsize; 40] = [const { AtomicIsize::new(0) }; 40];

fn bucket(size: usize) -> usize {
    (usize::BITS - size.max(1).saturating_sub(1).leading_zeros()) as usize
}

// SAFETY: forwards every call to the system allocator unchanged, only counting.
unsafe impl GlobalAlloc for Counting {
    unsafe fn alloc(&self, layout: Layout) -> *mut u8 {
        BUCKETS[bucket(layout.size())].fetch_add(layout.size() as isize, Ordering::Relaxed);
        LIVE.fetch_add(layout.size() as isize, Ordering::Relaxed);
        ALLOCS.fetch_add(1, Ordering::Relaxed);
        // SAFETY: the caller's layout, passed on unchanged.
        unsafe { System.alloc(layout) }
    }
    unsafe fn dealloc(&self, ptr: *mut u8, layout: Layout) {
        BUCKETS[bucket(layout.size())].fetch_sub(layout.size() as isize, Ordering::Relaxed);
        LIVE.fetch_sub(layout.size() as isize, Ordering::Relaxed);
        // SAFETY: `ptr` came from `System` with `layout`.
        unsafe { System.dealloc(ptr, layout) }
    }
    unsafe fn realloc(&self, ptr: *mut u8, layout: Layout, new_size: usize) -> *mut u8 {
        BUCKETS[bucket(layout.size())].fetch_sub(layout.size() as isize, Ordering::Relaxed);
        BUCKETS[bucket(new_size)].fetch_add(new_size as isize, Ordering::Relaxed);
        LIVE.fetch_add(
            new_size as isize - layout.size() as isize,
            Ordering::Relaxed,
        );
        ALLOCS.fetch_add(1, Ordering::Relaxed);
        // SAFETY: `ptr` came from `System` with `layout`; the caller upholds `realloc`'s contract.
        unsafe { System.realloc(ptr, layout, new_size) }
    }
}

#[global_allocator]
static ALLOCATOR: Counting = Counting;

fn live() -> isize {
    LIVE.load(Ordering::Relaxed)
}

fn allocs() -> usize {
    ALLOCS.load(Ordering::Relaxed)
}

fn mib(bytes: isize) -> f64 {
    bytes as f64 / 1048576.0
}

const STEP: Duration = Duration::from_millis(16);
const WIN: WindowId = WindowId(1);

fn redraw() -> RawEvent {
    RawEvent::RedrawRequested { window: WIN }
}

fn mouse(x: f64, y: f64, buttons: PointerButtons, phase: PointerPhase) -> RawEvent {
    RawEvent::Pointer(RawPointer::mouse(
        WIN,
        x,
        y,
        buttons,
        Modifiers::default(),
        phase,
    ))
}

fn click(x: f64, y: f64) -> Vec<RawEvent> {
    vec![
        mouse(x, y, PointerButtons::NONE, PointerPhase::Moved),
        mouse(x, y, PointerButtons::PRIMARY, PointerPhase::Down),
        mouse(x, y, PointerButtons::PRIMARY, PointerPhase::Up),
        redraw(),
    ]
}

fn key(code: KeyCode) -> Vec<RawEvent> {
    let at = |pressed| {
        RawEvent::Key(RawKey {
            window: WIN,
            code,
            logical: code.us_char(),
            pressed,
            repeat: false,
            modifiers: Modifiers::default(),
        })
    };
    vec![at(true), at(false), redraw()]
}

fn wheel(dy: f64) -> Vec<RawEvent> {
    vec![
        RawEvent::Scroll(RawScroll {
            window: WIN,
            x: 100.0,
            y: 100.0,
            delta_x: 0.0,
            delta_y: dy,
            modifiers: Modifiers::default(),
            phase: ScrollPhase::None,
        }),
        redraw(),
    ]
}

fn config() -> WindowConfig {
    WindowConfig {
        caption: false,
        size: (400.0, 300.0),
        ..Default::default()
    }
}

/// Mean milliseconds of a step of `events`, over `runs`.
fn timed<A: Application>(
    app: &mut DrivenApp<A>,
    runs: u32,
    events: impl Fn() -> Vec<RawEvent>,
) -> f64 {
    let t = Instant::now();
    for _ in 0..runs {
        app.step(events(), 0);
    }
    t.elapsed().as_secs_f64() * 1000.0 / f64::from(runs)
}

/// A list over the stores directly, run the way a frame's layout phase runs
/// it, with each row as long as `height` says.
struct Seam {
    store: NodeStore,
    states: StateStore,
    bindings: BindingTable,
    effects: EffectStore,
    lists: VirtualLists,
    viewport: NodeId,
    surface: Rect,
    scratch: Vec<u32>,
    redo: Vec<NodeId>,
}

impl Seam {
    fn build(count: usize, estimate: f32, height: fn(usize) -> f32) -> Self {
        Seam::build_in(count, estimate, height, None)
    }

    fn build_in(
        count: usize,
        estimate: f32,
        height: fn(usize) -> f32,
        grid: Option<viso::ui::ListGrid>,
    ) -> Self {
        let mut store = NodeStore::new();
        let mut states = StateStore::new();
        let mut bindings = BindingTable::new();
        let mut lists = VirtualLists::new();
        let mut text_edits = TextEdits::new();
        let mut projectors = SemanticProjector::new();
        let viewport = {
            let mut cx = BuildCx::with_reactive(
                &mut store,
                &mut states,
                &mut bindings,
                &mut lists,
                &mut text_edits,
                &mut projectors,
            );
            cx.virtual_list(
                VirtualListStyle {
                    axis: Axis::Column,
                    size: Sizing {
                        width: Length::Fixed(200.0),
                        height: Length::Fixed(300.0),
                    },
                    overscan: 4,
                    estimated_row: estimate,
                    style: BoxStyle::NONE,
                    grid,
                    ..Default::default()
                },
                count,
                move |i, cx| {
                    cx.leaf(LeafStyle {
                        size: Sizing {
                            width: Length::fill(),
                            height: Length::Fixed(height(i)),
                        },
                        ..Default::default()
                    });
                },
            )
            .id()
        };
        store.mark_dirty(
            viewport,
            DirtyClass::MEASURE | DirtyClass::LAYOUT | DirtyClass::PAINT,
        );
        Seam {
            store,
            states,
            bindings,
            effects: EffectStore::new(),
            lists,
            viewport,
            surface: Rect {
                x: 0.0,
                y: 0.0,
                w: 200.0,
                h: 300.0,
            },
            scratch: Vec::new(),
            redo: Vec::new(),
        }
    }

    fn frame(&mut self) {
        if self.store.bounds_main(self.viewport, Axis::Column) <= 0.0 {
            self.store
                .layout(self.viewport, self.surface, &mut self.scratch);
        }
        for _ in 0..4 {
            virtual_list::reconcile(
                &mut self.store,
                &mut self.lists,
                &mut self.states,
                &mut self.bindings,
                &mut self.effects,
            );
            self.store.relayout_dirty(
                self.viewport,
                self.surface,
                &mut self.scratch,
                &mut self.redo,
            );
            virtual_list::absorb_measurements(&self.store, &mut self.lists);
            if !virtual_list::unsettled(&self.store, &self.lists) {
                break;
            }
        }
        self.store.clear_dirty();
    }

    fn seek(&mut self, index: usize) {
        if let Some(list) = self.lists.get_mut(self.viewport) {
            list.scroll_to_index(index);
        }
        self.frame();
        self.frame();
    }

    /// The mounted rows by index, with each one's top on screen.
    fn tops(&self) -> Vec<(usize, f64)> {
        let mut rows: Vec<(usize, f64)> = self
            .lists
            .get(self.viewport)
            .map(|l| {
                l.mounted_rows()
                    .map(|(i, host)| (i, f64::from(self.store.world(host).y)))
                    .collect()
            })
            .unwrap_or_default();
        rows.sort_by_key(|r| r.0);
        rows
    }
}

#[test]
#[ignore = "a probe: run in release with --nocapture"]
fn list_rows_stay_on_their_pixels_far_down() {
    for n in [100_000usize, 1_000_000, 10_000_000] {
        let before = live();
        let t = Instant::now();
        let mut seam = Seam::build(n, 30.0, |_| 30.0);
        seam.frame();
        let built = t.elapsed().as_secs_f64() * 1000.0;
        let held = live() - before;
        let t = Instant::now();
        seam.seek(n - 20);
        let seek = t.elapsed().as_secs_f64() * 1000.0;
        let tops = seam.tops();
        let worst = tops
            .windows(2)
            .map(|w| ((w[1].1 - w[0].1) - 30.0 * (w[1].0 - w[0].0) as f64).abs())
            .fold(0.0, f64::max);
        let last = tops.last().copied();
        println!(
            "list {n:>9} rows: build {built:>7.2} ms, held {:>6.1} MiB ({:>4.1} B/row); seek to the end \
             {seek:>6.2} ms; worst row spacing error {worst:.2} px; last mounted {last:?} \
             (viewport 0..300)",
            mib(held),
            held as f64 / n as f64,
        );
    }
}

/// 20 to 80 points, in a run of five.
fn varied(i: usize) -> f32 {
    20.0 + (i % 5) as f32 * 15.0
}

#[test]
#[ignore = "a probe: run in release with --nocapture"]
fn list_rows_hold_still_while_scrolling_up_through_unseen_rows() {
    for at in [500usize, 50_000] {
        let mut seam = Seam::build(100_000, 30.0, varied);
        seam.frame();
        seam.seek(at);
        let settle_from = seam.tops().first().copied();
        for _ in 0..4 {
            seam.frame();
        }
        let settled = seam.tops();
        let drift = settle_from
            .and_then(|(i, y)| settled.iter().find(|r| r.0 == i).map(|r| r.1 - y))
            .unwrap_or(f64::NAN);
        // Scroll up ten points a frame: each row on screen should move down by
        // ten, give or take the pixel the scroll is drawn snapped to.
        let mut worst: f64 = 0.0;
        let mut jumps = 0;
        for _ in 0..200 {
            let before = seam.tops();
            seam.store
                .scroll_by(seam.viewport, Vec2 { x: 0.0, y: -10.0 });
            seam.frame();
            let after = seam.tops();
            for (i, y) in &before {
                if let Some((_, y2)) = after.iter().find(|r| r.0 == *i)
                    && (0.0..300.0).contains(y)
                {
                    let err = (y2 - y - 10.0).abs();
                    if err > 1.0 {
                        jumps += 1;
                    }
                    worst = worst.max(err);
                }
            }
        }
        println!(
            "variable rows, seek to {at}: first row moved {drift:.1} px as rows were measured; \
             scrolling up 2000 px in 10 px steps: worst row jump {worst:.2} px, {jumps} row moves off by > 1 px"
        );
    }
}

thread_local! {
    static ROWS: Cell<usize> = const { Cell::new(0) };
}

/// A plain scroll column of `ROWS` rows, each a filler and a reorder handle.
struct Column;

impl Application for Column {
    fn new(_cx: &mut AppCx) -> Self {
        Column
    }

    fn window_config(&self) -> WindowConfig {
        config()
    }

    fn build(&mut self, cx: &mut BuildCx<'_>) {
        let n = ROWS.with(Cell::get);
        cx.flex(FlexStyle::default(), |cx| {
            scroll(ScrollViewStyle {
                size: Sizing::fixed(300.0, 300.0),
                ..ScrollViewStyle::default()
            })
            .on_reorder(|_, _, _, _| {})
            .content(move |cx| {
                cx.flex(
                    FlexStyle {
                        axis: Axis::Column,
                        size: Sizing {
                            width: Length::fill(),
                            height: Length::Fit,
                        },
                        ..FlexStyle::default()
                    },
                    |cx| {
                        for _ in 0..n {
                            handle_row(cx);
                        }
                    },
                );
            })
            .build(cx);
        });
    }
}

fn handle_row(cx: &mut BuildCx<'_>) {
    cx.flex(
        FlexStyle {
            axis: Axis::Row,
            size: Sizing::fixed(300.0, 30.0),
            ..FlexStyle::default()
        },
        |cx| {
            cx.leaf(LeafStyle {
                size: Sizing::fixed(260.0, 30.0),
                style: BoxStyle::NONE,
            });
            reorder_handle()
                .style(ReorderHandleStyle {
                    size: Sizing::fixed(30.0, 30.0),
                    ..Default::default()
                })
                .build(cx);
        },
    );
}

/// A virtual list of `ROWS` rows like the column's.
struct Long;

impl Application for Long {
    fn new(_cx: &mut AppCx) -> Self {
        Long
    }

    fn window_config(&self) -> WindowConfig {
        config()
    }

    fn build(&mut self, cx: &mut BuildCx<'_>) {
        let n = ROWS.with(Cell::get);
        cx.flex(FlexStyle::default(), |cx| {
            list_widget(VirtualListViewStyle {
                size: Sizing::fixed(300.0, 300.0),
                estimated_row: 30.0,
                ..VirtualListViewStyle::default()
            })
            .on_reorder(|_, _, _, _| {})
            .items(n, |_, cx| handle_row(cx))
            .build(cx);
        });
    }
}

/// Lifts the first row's handle, then times frames of the drag.
fn drag_frames<A: Application>(app: &mut DrivenApp<A>) -> f64 {
    app.step(
        [
            mouse(285.0, 15.0, PointerButtons::NONE, PointerPhase::Moved),
            mouse(285.0, 15.0, PointerButtons::PRIMARY, PointerPhase::Down),
            redraw(),
        ],
        0,
    );
    let y = Cell::new(15.0);
    let ms = timed(app, 60, || {
        y.set(y.get() + 2.0);
        vec![
            mouse(285.0, y.get(), PointerButtons::PRIMARY, PointerPhase::Moved),
            redraw(),
        ]
    });
    assert!(
        app.store().reorder_lift().is_some(),
        "the drag holds a row lifted"
    );
    app.step(
        [
            mouse(285.0, y.get(), PointerButtons::PRIMARY, PointerPhase::Up),
            redraw(),
        ],
        0,
    );
    ms
}

#[test]
#[ignore = "a probe: run in release with --nocapture"]
fn dragging_a_row_at_scale() {
    for n in [500usize, 2_000] {
        ROWS.with(|r| r.set(n));
        let mut app = drive_scripted::<Column>(vec![redraw(), redraw()], STEP);
        let ms = drag_frames(&mut app);
        println!("plain column of {n:>6} rows: a drag frame {ms:>8.3} ms");
    }
    for n in [100_000usize, 1_000_000] {
        ROWS.with(|r| r.set(n));
        let mut app = drive_scripted::<Long>(vec![redraw(), redraw()], STEP);
        let ms = drag_frames(&mut app);
        println!("virtual list of {n:>8} rows: a drag frame {ms:>8.3} ms");
    }
}

/// A virtual list whose rows each show a progress bar bound to one cell.
struct Bars;

thread_local! {
    static CELL: Cell<Option<viso::ui::StateId>> = const { Cell::new(None) };
}

impl Application for Bars {
    fn new(_cx: &mut AppCx) -> Self {
        Bars
    }

    fn window_config(&self) -> WindowConfig {
        config()
    }

    fn build(&mut self, cx: &mut BuildCx<'_>) {
        let cell = cx.state(StateValue::Float(0.5));
        CELL.with(|c| c.set(Some(cell)));
        cx.flex(FlexStyle::default(), |cx| {
            let tap = cx.leaf(LeafStyle {
                size: Sizing::fixed(20.0, 20.0),
                style: BoxStyle::NONE,
            });
            cx.on_pointer(tap, move |ev| {
                if ev.clicked() {
                    let v = match ev.get(cell) {
                        Some(StateValue::Float(v)) => v,
                        _ => 0.0,
                    };
                    ev.set(cell, StateValue::Float(1.0 - v));
                }
            });
            list_widget(VirtualListViewStyle {
                size: Sizing::fixed(300.0, 280.0),
                estimated_row: 28.0,
                ..VirtualListViewStyle::default()
            })
            .items(100_000, move |_, cx| {
                cx.flex(
                    FlexStyle {
                        size: Sizing::fixed(300.0, 28.0),
                        ..FlexStyle::default()
                    },
                    |cx| {
                        progress_bar().bind(cell).build(cx);
                    },
                );
            })
            .build(cx);
        });
    }
}

#[test]
#[ignore = "a probe: run in release with --nocapture"]
fn structure_hooks_after_recycling_rows() {
    let mut app = drive_scripted::<Bars>(vec![redraw(), redraw()], STEP);
    let hooks = app.store().structure_hook_count();
    let held = live();
    let write = timed(&mut app, 10, || click(10.0, 10.0));
    for _ in 0..400 {
        app.step(wheel(280.0), 0);
    }
    let after = app.store().structure_hook_count();
    let grown = live() - held;
    let write_after = timed(&mut app, 10, || click(10.0, 10.0));
    println!(
        "a list of progress bars: {hooks} hooks at first, {after} after scrolling ~4000 rows by \
         (held {:+.1} MiB); a write to the bars' cell {write:.3} ms before, {write_after:.3} ms after",
        mib(grown)
    );
}

viso::component! {
    Many {
        state n = 10;
        state flip = 0;
        view {
            Column {
                width: 400dp;
                height: 300dp;
                Row {
                    width: 400dp;
                    height: 20dp;
                    Text { width: 20dp; height: 20dp; on click { n = 10000; } }
                    Text { width: 20dp; height: 20dp; on click { n += 1; } }
                    Text { width: 20dp; height: 20dp; on click { flip = 1 - flip; } }
                }
                Column {
                    width: 400dp;
                    height: 280dp;
                    for i in 0..n key flip * (n - 1 - i) + (1 - flip) * i {
                        Text { width: 10dp; height: 1dp; }
                    }
                }
            }
        }
    }
}

struct ManyApp;

impl Application for ManyApp {
    fn new(_cx: &mut AppCx) -> Self {
        ManyApp
    }

    fn window_config(&self) -> WindowConfig {
        config()
    }

    fn build(&mut self, cx: &mut BuildCx<'_>) {
        let _ = Many::build(cx);
    }
}

#[test]
#[ignore = "a probe: run in release with --nocapture"]
fn keyed_for_at_scale() {
    let mut app = drive_scripted::<ManyApp>(vec![redraw(), redraw()], STEP);
    let grow = timed(&mut app, 1, || click(10.0, 10.0));
    let nodes = app.store().arena().live_count();
    let append = timed(&mut app, 5, || click(30.0, 10.0));
    let reverse = timed(&mut app, 4, || click(50.0, 10.0));
    println!(
        "keyed for: 10 → 10 000 items {grow:.1} ms ({nodes} nodes); append one to 10 000 \
         {append:.2} ms; reverse 10 000 {reverse:.2} ms"
    );
}

/// A file tree of `ROWS` folders of a thousand files each, every folder open.
struct Files;

impl Application for Files {
    fn new(_cx: &mut AppCx) -> Self {
        Files
    }

    fn window_config(&self) -> WindowConfig {
        config()
    }

    fn build(&mut self, cx: &mut BuildCx<'_>) {
        let n = ROWS.with(Cell::get) as u64;
        let roots: Vec<TreeNode> = (0..n)
            .map(|d| {
                TreeNode::dir(
                    NodeKey(d),
                    format!("folder {d}"),
                    (0..1000)
                        .map(|f| TreeNode::file(NodeKey(n + d * 1000 + f), format!("file {f}.rs")))
                        .collect(),
                )
            })
            .collect();
        let mut tree = file_tree(roots).size(Sizing::fixed(300.0, 300.0));
        for d in 1..n {
            tree = tree.open(NodeKey(d));
        }
        tree.build(cx);
    }
}

#[test]
#[ignore = "a probe: run in release with --nocapture"]
fn file_tree_at_scale() {
    for n in [100usize, 1_000] {
        ROWS.with(|r| r.set(n));
        let before = live();
        let t = Instant::now();
        let mut app = drive_scripted::<Files>(vec![redraw(), redraw()], STEP);
        let first = t.elapsed().as_secs_f64() * 1000.0;
        let held = live() - before;
        let nodes = n * 1001;
        // The first folder is closed: its chevron opens it, then closes it.
        let toggle = timed(&mut app, 2, || click(10.0, 11.0));
        let a = allocs();
        let down = timed(&mut app, 20, || key(KeyCode::Down));
        let down_allocs = (allocs() - a) / 20;
        let left = timed(&mut app, 5, || key(KeyCode::Left));
        let scroll = timed(&mut app, 50, || wheel(220.0));
        println!(
            "file tree {nodes:>8} nodes: first frame {first:>8.1} ms, held {:>7.1} MiB ({:>4.0} B/node); \
             open/close a folder {toggle:>7.2} ms; Down {down:>6.3} ms / {down_allocs} allocs; \
             Left {left:>6.3} ms; a scroll frame {scroll:>6.3} ms",
            mib(held),
            held as f64 / nodes as f64,
        );
    }
}

thread_local! {
    static KIND: Cell<u8> = const { Cell::new(0) };
}

/// A column of `ROWS` leaves (`KIND` 0) or labels (`KIND` 1), all mounted.
struct Plain;

impl Application for Plain {
    fn new(cx: &mut AppCx) -> Self {
        cx.load_font(&include_bytes!("../../text/tests/fixtures/DejaVuSans-subset.ttf")[..]);
        Plain
    }

    fn window_config(&self) -> WindowConfig {
        config()
    }

    fn build(&mut self, cx: &mut BuildCx<'_>) {
        let (n, kind) = (ROWS.with(Cell::get), KIND.with(Cell::get));
        cx.flex(
            FlexStyle {
                axis: Axis::Column,
                ..FlexStyle::default()
            },
            |cx| {
                for i in 0..n {
                    if kind == 0 {
                        cx.leaf(LeafStyle {
                            size: Sizing::fixed(100.0, 10.0),
                            style: BoxStyle::NONE,
                        });
                    } else {
                        viso::widgets::label(format!(
                            "Paragraph {i}: the quick brown fox jumps over the lazy dog."
                        ))
                        .build(cx);
                    }
                }
            },
        );
    }
}

#[test]
#[ignore = "a probe: run in release with --nocapture"]
fn memory_per_node() {
    for (kind, what) in [(0u8, "leaves"), (1, "labels")] {
        for n in [10_000usize, 100_000] {
            ROWS.with(|r| r.set(n));
            KIND.with(|k| k.set(kind));
            let before = live();
            let t = Instant::now();
            let app = drive_scripted::<Plain>(vec![redraw(), redraw()], STEP);
            let first = t.elapsed().as_secs_f64() * 1000.0;
            let held = live() - before;
            let nodes = app.store().arena().live_count();
            let big: Vec<String> = (0..40)
                .map(|b| (b, BUCKETS[b].load(Ordering::Relaxed)))
                .filter(|&(_, v)| v > 1 << 20)
                .map(|(b, v)| format!("<={}B:{:.0}MiB", 1usize << b, mib(v)))
                .collect();
            println!("    by size: {}", big.join(" "));
            println!(
                "{n:>7} {what}: first frame {first:>8.1} ms, held {:>7.1} MiB, {:>6.0} B/node ({nodes} nodes)",
                mib(held),
                held as f64 / nodes as f64
            );
        }
    }
}

viso::component! {
    Big {
        state all: List<I64> = [];
        state next = 1000000;
        state taps = 0;
        view {
            Column {
                width: 400dp;
                height: 300dp;
                Row {
                    width: 400dp;
                    height: 20dp;
                    Text { width: 20dp; height: 20dp; on click {
                        let mut out: List<I64> = [];
                        let mut i = 0;
                        while i < 100000 { out.push(i); i += 1; }
                        all = out;
                    } }
                    Text { width: 20dp; height: 20dp; on click { all.push(next); next += 1; } }
                    Text { width: 20dp; height: 20dp; on click { all[5] = next; next += 1; } }
                    Text { width: 20dp; height: 20dp; on click { taps += 1; } }
                    Text("{taps}") { width: 40dp; height: 20dp; }
                }
                VirtualList {
                    width: 400dp;
                    height: 280dp;
                    estimated_extent: 20dp;
                    for i in all key i {
                        Row {
                            width: fill;
                            height: 20dp;
                            Text("Row {i}") { width: fill; height: 20dp; }
                        }
                    }
                }
            }
        }
    }
}

struct BigApp;

impl Application for BigApp {
    fn new(_cx: &mut AppCx) -> Self {
        BigApp
    }

    fn window_config(&self) -> WindowConfig {
        config()
    }

    fn build(&mut self, cx: &mut BuildCx<'_>) {
        let _ = Big::build(cx);
    }
}

/// Mean milliseconds and allocations of a step of `events`, over `runs`.
fn timed_allocs<A: Application>(
    app: &mut DrivenApp<A>,
    runs: u32,
    events: impl Fn() -> Vec<RawEvent>,
) -> (f64, f64) {
    let a = allocs();
    let ms = timed(app, runs, events);
    (ms, (allocs() - a) as f64 / f64::from(runs))
}

#[test]
#[ignore = "a probe: run in release with --nocapture"]
fn dsl_virtual_list_at_scale() {
    let mut app = drive_scripted::<BigApp>(vec![redraw(), redraw()], STEP);
    let before = live();
    let fill = timed(&mut app, 1, || click(10.0, 10.0));
    let held = live() - before;
    let nodes = app.store().arena().live_count();
    let (append, append_a) = timed_allocs(&mut app, 5, || click(30.0, 10.0));
    let (set, set_a) = timed_allocs(&mut app, 5, || click(50.0, 10.0));
    let (tap, tap_a) = timed_allocs(&mut app, 5, || click(70.0, 10.0));
    let (hover, hover_a) = timed_allocs(&mut app, 20, || {
        vec![
            mouse(100.0, 100.0, PointerButtons::NONE, PointerPhase::Moved),
            redraw(),
            mouse(100.0, 140.0, PointerButtons::NONE, PointerPhase::Moved),
            redraw(),
        ]
    });
    let (scroll, scroll_a) = timed_allocs(&mut app, 20, || wheel(40.0));
    println!(
        "DSL VirtualList 100 000 items: fill {fill:.1} ms, held {:.1} MiB ({nodes} nodes); \
         append {append:.2} ms / {append_a:.0} allocs; set one {set:.2} ms / {set_a:.0}; \
         unrelated write {tap:.2} ms / {tap_a:.0}; hover {hover:.3} ms / {hover_a:.0}; \
         scroll {scroll:.3} ms / {scroll_a:.0}",
        mib(held)
    );
}

struct ManyRowsApp;

impl Application for ManyRowsApp {
    fn new(_cx: &mut AppCx) -> Self {
        ManyRowsApp
    }

    fn window_config(&self) -> WindowConfig {
        config()
    }

    fn build(&mut self, cx: &mut BuildCx<'_>) {
        let build = viso::view!("fixtures/many_rows.vs");
        let _ = build(cx);
    }
}

#[test]
#[ignore = "a probe: run in release with --nocapture"]
fn dsl_for_rows_with_their_own_state() {
    let before = live();
    let mut app = drive_scripted::<ManyRowsApp>(vec![redraw(), redraw()], STEP);
    let held = live() - before;
    let (tap, tap_a) = timed_allocs(&mut app, 10, || click(10.0, 10.0));
    let (own, own_a) = timed_allocs(&mut app, 10, || click(10.0, 22.0));
    let (hover, hover_a) = timed_allocs(&mut app, 20, || {
        vec![
            mouse(10.0, 100.0, PointerButtons::NONE, PointerPhase::Moved),
            redraw(),
            mouse(10.0, 140.0, PointerButtons::NONE, PointerPhase::Moved),
            redraw(),
        ]
    });
    let (outside, outside_a) = timed_allocs(&mut app, 20, || {
        vec![
            mouse(300.0, 100.0, PointerButtons::NONE, PointerPhase::Moved),
            redraw(),
            mouse(300.0, 140.0, PointerButtons::NONE, PointerPhase::Moved),
            redraw(),
        ]
    });
    println!(
        "a for of 2000 instances with their own state: held {:.0} KiB each; unrelated write {tap:.3} ms / \
         {tap_a:.0} allocs; a row's own state {own:.3} ms / {own_a:.0}; \
         hover from row to row {hover:.3} ms / {hover_a:.0}, beside the rows {outside:.3} ms / \
         {outside_a:.0}",
        held as f64 / 1024.0 / 2000.0
    );
}

#[test]
#[ignore = "a probe: run in release with --nocapture"]
fn view_instances_at_scale() {
    use viso::ui::{BindingTable, SemanticProjector, StateStore, TextEdits, VirtualLists};
    let mut store = viso::ui::NodeStore::new();
    let mut states = StateStore::new();
    let mut bindings = BindingTable::new();
    let mut lists = VirtualLists::new();
    let mut text_edits = TextEdits::new();
    let mut projectors = SemanticProjector::new();
    let mut roots = Vec::new();
    let build = viso::view!("fixtures/counter.vs");
    let mut cx = BuildCx::with_reactive(
        &mut store,
        &mut states,
        &mut bindings,
        &mut lists,
        &mut text_edits,
        &mut projectors,
    );
    roots.push(build(&mut cx).root);
    let before = live();
    let a = allocs();
    let t = Instant::now();
    for _ in 0..1000 {
        roots.push(build(&mut cx).root);
    }
    let ms = t.elapsed().as_secs_f64() * 1000.0;
    println!(
        "1000 view! instances: {ms:.2} ms, {:.0} allocs and {:.1} KiB held each",
        (allocs() - a) as f64 / 1000.0,
        (live() - before) as f64 / 1024.0 / 1000.0
    );
}

#[test]
#[ignore = "a probe: run in release with --nocapture"]
fn masonry_scrolling_at_scale() {
    let grid = viso::ui::ListGrid {
        columns: viso::ui::Columns::Fixed(3),
        gap: 4.0,
        cross_gap: 4.0,
        masonry: true,
    };
    let mut seam = Seam::build_in(100_000, 40.0, varied, Some(grid));
    seam.frame();
    seam.frame();
    let t = Instant::now();
    let frames = 200;
    for _ in 0..frames {
        seam.store
            .scroll_by(seam.viewport, Vec2 { x: 0.0, y: 60.0 });
        seam.frame();
    }
    let ms = t.elapsed().as_secs_f64() * 1000.0 / f64::from(frames);
    let rows = seam.tops();
    let scroll = seam.store.scroll(seam.viewport).y;
    assert!(scroll > 10_000.0, "scrolled {scroll}");
    assert!(rows.first().is_some_and(|r| r.0 > 300), "rows {rows:?}");
    // On each lane the rows follow one another without overlap.
    let mut lanes: Vec<Vec<(f64, f64)>> = vec![Vec::new(); 3];
    for (i, host) in seam.lists.get(seam.viewport).unwrap().mounted_rows() {
        let at = seam.store.world(host);
        let lane = ((at.x / 66.0) as usize).min(2);
        lanes[lane].push((f64::from(at.y), f64::from(at.y + varied(i))));
    }
    for lane in &mut lanes {
        lane.sort_by(|a, b| a.0.total_cmp(&b.0));
        for pair in lane.windows(2) {
            assert!(pair[1].0 >= pair[0].1 - 0.5, "overlap {pair:?}");
        }
    }
    println!(
        "masonry of 100 000 items, 3 lanes: a scroll frame measuring new items {ms:.3} ms \
         ({} rows mounted from {})",
        rows.len(),
        rows[0].0
    );
}
