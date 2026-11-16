//! `semantics`: what an assistive technology listening costs a scroll frame
//! of a 10,000-row scroll viewport, each row a labelled text.
//!
//! Every frame is one wheel notch, down and back up in turn, through the
//! facade's real frame loop on the headless host: route, layout (nothing
//! dirty), transforms, paint (nothing to repaint), the semantics derive and
//! publish, and the software present.
//!
//! - `semantics/scroll_10k/silent`: no assistive technology; the baseline
//!   frame.
//! - `semantics/scroll_10k/listening`: one listens. Its excess over
//!   `silent` is the scroll frame's semantics derive and publish.
//! - `semantics/full_10k/listening`: the same frame after an activation,
//!   which starts the published tree again: its excess over `silent` is
//!   one whole derive and publish of the tree, for reference.
//!
//! The bench reaches the bridge only through the headless test harness, so
//! it runs unchanged on a build from before the bridge published transforms
//! and the two can be compared.
//!
//! Run release (`cargo bench -p viso --features headless --bench semantics`).

use std::hint::black_box;
use std::time::Duration;

use criterion::{Criterion, criterion_group, criterion_main};
use viso::__test_support::{DrivenApp, drive_scripted_with_caps};
use viso::platform::{
    AccessRequest, Modifiers, PlatformCaps, RawEvent, RawScroll, ScrollPhase, WindowId,
};
use viso::prelude::*;
use viso::ui::{Length, ScrollBars, ScrollStyle, WindowConfig};
use viso::widgets::label;

const STEP: Duration = Duration::from_millis(16);
const WIN: WindowId = WindowId(1);
const ROWS: usize = 10_000;
/// Each row's height, in logical points.
const ROW: f32 = 20.0;
/// How far one notch scrolls, in logical points: well inside the range
/// either way from the top.
const NOTCH: f64 = 8.0;

/// A 300×400 viewport, no bars, over a column of `ROWS` 20-tall rows, each
/// a label.
struct Rows;

impl Application for Rows {
    fn new(_cx: &mut AppCx) -> Self {
        Rows
    }

    fn window_config(&self) -> WindowConfig {
        WindowConfig {
            caption: false,
            size: (300.0, 400.0),
            ..Default::default()
        }
    }

    fn build(&mut self, cx: &mut BuildCx<'_>) {
        cx.scroll(
            ScrollStyle {
                axis: Axis::Column,
                size: Sizing::fixed(300.0, 400.0),
                bars: ScrollBars::Hidden,
                ..ScrollStyle::default()
            },
            |cx| {
                cx.flex(
                    FlexStyle {
                        axis: Axis::Column,
                        size: Sizing {
                            width: Length::Fill { weight: 1.0 },
                            height: Length::Fit,
                        },
                        ..FlexStyle::default()
                    },
                    |cx| {
                        for i in 0..ROWS {
                            cx.flex(
                                FlexStyle {
                                    size: Sizing::fixed(300.0, ROW),
                                    ..FlexStyle::default()
                                },
                                |cx| {
                                    label(format!("Row {i}")).build(cx);
                                },
                            );
                        }
                    },
                );
            },
        );
    }
}

fn redraw() -> RawEvent {
    RawEvent::RedrawRequested { window: WIN }
}

fn access(request: AccessRequest) -> RawEvent {
    RawEvent::Accessibility {
        window: WIN,
        request,
    }
}

/// One wheel notch of `dy` over the viewport.
fn wheel(dy: f64) -> RawEvent {
    RawEvent::Scroll(RawScroll {
        window: WIN,
        x: 150.0,
        y: 200.0,
        delta_x: 0.0,
        delta_y: dy,
        modifiers: Modifiers::default(),
        phase: ScrollPhase::None,
    })
}

/// The app laid out and settled, an assistive technology listening when
/// `listening`.
fn launch(listening: bool) -> DrivenApp<Rows> {
    let mut script = vec![redraw()];
    if listening {
        script.push(access(AccessRequest::Activated));
    }
    script.extend(std::iter::repeat_n(redraw(), 4));
    drive_scripted_with_caps::<Rows>(script, STEP, PlatformCaps::DESKTOP)
}

/// One scroll frame: a notch the other way from the last, and the redraw
/// beat it lands before; `restart` activates the bridge again first.
fn frame(app: &mut DrivenApp<Rows>, dy: &mut f64, restart: bool) {
    *dy = -*dy;
    let mut events = Vec::with_capacity(3);
    if restart {
        events.push(access(AccessRequest::Activated));
    }
    events.push(wheel(*dy));
    events.push(redraw());
    app.step(events, 1);
}

/// The frames the bench times scroll, and a listening run publishes every
/// row.
fn assert_the_frames_scroll() {
    let mut app = launch(true);
    let published = app.published().expect("an assistive technology listens");
    assert!(
        published.len() > ROWS,
        "every row is published: {}",
        published.len()
    );
    let mut dy = -NOTCH;
    for i in 0..4 {
        let before = offsets(&app);
        frame(&mut app, &mut dy, false);
        assert_ne!(before, offsets(&app), "frame {i} scrolled nothing");
    }
}

/// Every node's scroll offset, root first.
fn offsets(app: &DrivenApp<Rows>) -> Vec<Vec2> {
    let store = app.store();
    let mut out = Vec::new();
    let mut stack = vec![app.root().expect("a root")];
    while let Some(n) = stack.pop() {
        out.push(store.scroll(n));
        stack.extend(store.arena().children(n));
    }
    out
}

fn bench_semantics(c: &mut Criterion) {
    assert_the_frames_scroll();
    let mut group = c.benchmark_group("semantics");
    for (name, listening, restart) in [
        ("scroll_10k/silent", false, false),
        ("scroll_10k/listening", true, false),
        ("full_10k/listening", true, true),
    ] {
        group.bench_function(name, |b| {
            let mut app = launch(listening);
            let mut dy = -NOTCH;
            b.iter(|| frame(black_box(&mut app), &mut dy, restart));
        });
    }
    group.finish();
}

criterion_group!(benches, bench_semantics);
criterion_main!(benches);
