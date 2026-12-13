//! How the rich text editor holds up as its document grows: the first frame,
//! the memory it keeps, a keystroke, an idle redraw and a caret move, over
//! documents of many paragraphs. Probes, not checks: run them in release and
//! read the numbers.
//!
//! `cargo test --release -p viso-editors --test rich_text_scale -- --ignored --nocapture --test-threads=1`

mod common;

use std::alloc::{GlobalAlloc, Layout, System};
use std::cell::Cell;
use std::sync::atomic::{AtomicIsize, AtomicUsize, Ordering};
use std::time::Instant;

use common::*;
use viso::__test_support::{DrivenApp, drive_scripted};
use viso::platform::{KeyCode as Key, RawEvent, RawText};
use viso::prelude::*;
use viso::ui::{FlexStyle, Sizing};
use viso_editors::rich_text::{Block, Document, RichTextHandle, rich_text_editor};

/// Counts the bytes held and the allocations made.
struct Counting;

static LIVE: AtomicIsize = AtomicIsize::new(0);
static ALLOCS: AtomicUsize = AtomicUsize::new(0);

// SAFETY: forwards every call to the system allocator unchanged, only counting.
unsafe impl GlobalAlloc for Counting {
    unsafe fn alloc(&self, layout: Layout) -> *mut u8 {
        LIVE.fetch_add(layout.size() as isize, Ordering::Relaxed);
        ALLOCS.fetch_add(1, Ordering::Relaxed);
        // SAFETY: the caller's layout, passed on unchanged.
        unsafe { System.alloc(layout) }
    }
    unsafe fn dealloc(&self, ptr: *mut u8, layout: Layout) {
        LIVE.fetch_sub(layout.size() as isize, Ordering::Relaxed);
        // SAFETY: `ptr` came from `System` with `layout`.
        unsafe { System.dealloc(ptr, layout) }
    }
    unsafe fn realloc(&self, ptr: *mut u8, layout: Layout, new_size: usize) -> *mut u8 {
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

thread_local! {
    static BLOCKS: Cell<usize> = const { Cell::new(0) };
    static HANDLE: Cell<Option<RichTextHandle>> = const { Cell::new(None) };
}

/// A document of `n` paragraphs of about sixty characters each.
fn doc(n: usize) -> Document {
    Document::new(
        (0..n)
            .map(|i| {
                Block::paragraph(format!(
                    "Paragraph {i}: the quick brown fox jumps over the lazy dog."
                ))
            })
            .collect(),
    )
}

struct App;

impl Application for App {
    fn new(cx: &mut AppCx) -> Self {
        cx.load_font(
            &include_bytes!("../../../crates/text/tests/fixtures/DejaVuSans-subset.ttf")[..],
        );
        App
    }

    fn window_config(&self) -> viso::ui::WindowConfig {
        viso::ui::WindowConfig {
            caption: false,
            size: (800.0, 600.0),
            ..Default::default()
        }
    }

    fn build(&mut self, cx: &mut BuildCx<'_>) {
        let n = BLOCKS.with(Cell::get);
        cx.flex(
            FlexStyle {
                axis: viso::ui::Axis::Column,
                size: Sizing::fill(),
                ..FlexStyle::default()
            },
            |cx| {
                let h = rich_text_editor(doc(n)).build(cx);
                HANDLE.with(|c| c.set(Some(h)));
            },
        );
    }
}

fn typed(text: &str) -> Vec<RawEvent> {
    vec![
        RawEvent::Text(RawText {
            window: WIN,
            text: text.into(),
        }),
        redraw(),
    ]
}

/// Mean milliseconds and allocations of `runs` steps of `events`.
fn timed(app: &mut DrivenApp<App>, runs: u32, events: impl Fn() -> Vec<RawEvent>) -> (f64, f64) {
    let a = allocs();
    let t = Instant::now();
    for _ in 0..runs {
        app.step(events(), 0);
    }
    let ms = t.elapsed().as_secs_f64() * 1000.0 / f64::from(runs);
    (ms, (allocs() - a) as f64 / f64::from(runs))
}

#[test]
#[ignore = "a probe: run in release with --nocapture"]
fn rich_text_at_scale() {
    for n in [1_000, 10_000, 100_000] {
        BLOCKS.with(|b| b.set(n));
        let before = live();
        let t = Instant::now();
        let mut app = drive_scripted::<App>(vec![redraw(), redraw()], STEP);
        let first = t.elapsed().as_secs_f64() * 1000.0;
        let held = live() - before;
        let nodes = app.store().arena().live_count();

        // A caret in the first paragraph.
        let h = HANDLE.with(Cell::get).expect("built");
        let text = h.text_node(app.states(), 0).expect("mounted");
        let at = within(app.store(), text, 2.0, 4.0);
        app.step(click(at), 0);
        app.settle(2);

        let (key_ms, key_allocs) = timed(&mut app, 20, || typed("x"));
        let (idle_ms, idle_allocs) = timed(&mut app, 60, || vec![redraw()]);
        let (caret_ms, caret_allocs) = timed(&mut app, 20, || key(Key::Right));
        let (undo_ms, _) = timed(&mut app, 5, || key_with(Key::Z, primary()));
        let mounted = h.mounted(app.states());
        println!(
            "rich text {n:>7} blocks: first frame {first:>9.1} ms, held {:>8.1} MiB \
             ({:>5.0} B/block, {nodes} nodes, {mounted} rows); keystroke {key_ms:>7.2} ms / {key_allocs:>6.0} allocs; \
             idle redraw {idle_ms:>6.3} ms / {idle_allocs:>5.0}; caret {caret_ms:>6.2} ms / \
             {caret_allocs:>5.0}; undo {undo_ms:>7.2} ms",
            held as f64 / 1048576.0,
            held as f64 / n as f64,
        );
        drop(app);
    }
}

fn primary() -> viso::platform::Modifiers {
    if viso::ui::primary_is_logo() {
        viso::platform::Modifiers {
            logo: true,
            ..Default::default()
        }
    } else {
        viso::platform::Modifiers {
            control: true,
            ..Default::default()
        }
    }
}
