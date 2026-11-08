//! UI tasks through the real frame loop: a handler spawns a task
//! that awaits a service reply, and its continuation writes state at a frame
//! boundary.
//!
//! - **a service reply writes back** — a click opens a file dialog on a mock
//!   registry and `spawn_then`s the reply; the frame after the click polls the
//!   task and its continuation records how many files came back.
//! - **a reply from another thread wakes the loop** — the reply is completed on
//!   a foreign thread and the script supplies no beat after the click: the
//!   frame that runs the continuation is the one `on_wakeup` requested.
//! - **steps that only await cost no frame** — a task that yields to itself
//!   between steps is polled at each wake, outside any frame; however many
//!   steps it takes, it costs the frames a one-step task does.
//! - **an `AsyncCx` reports across awaits** — the writes a running task makes
//!   land at the frame boundary, the last one standing.
//! - **a task awaits a descriptor** — a loop source on a pipe holding data
//!   resolves and the task writes what it read.

use std::cell::Cell;
use std::time::Duration;

use viso::__test_support::{drive_scripted, drive_scripted_with_services};
use viso::platform::{
    Modifiers, PointerButtons as RawButtons, PointerPhase as RawPhase, RawEvent, RawPointer,
    WindowId,
};
use viso::prelude::*;
use viso::services::{Call, Mock, reply};
use viso::ui::{BuildCx, FlexStyle, PointerPhase, Sizing, WindowConfig};

const STEP: Duration = Duration::from_millis(16);

thread_local! {
    /// The cell the app's continuation writes, published by `build`.
    static PICKED: Cell<Option<StateId>> = const { Cell::new(None) };
    /// The self-wakes [`YieldApp`]'s task takes before it writes.
    static STEPS: Cell<u32> = const { Cell::new(0) };
}

/// A surface-filling root; a press runs `on_press` with the state cell.
fn build_root(cx: &mut BuildCx<'_>, on_press: fn(&mut viso::ui::EventCx<'_>, StateId)) {
    let picked = cx.state(StateValue::Int(-1));
    PICKED.with(|cell| cell.set(Some(picked)));
    let root = cx.flex(
        FlexStyle {
            size: Sizing::fill(),
            ..FlexStyle::default()
        },
        |_| {},
    );
    cx.on_pointer(root, move |ev| {
        if ev.pointer().is_some_and(|p| p.phase == PointerPhase::Down) {
            on_press(ev, picked);
        }
    });
}

fn unframed() -> WindowConfig {
    WindowConfig {
        caption: false,
        ..Default::default()
    }
}

/// Opens a URL and records whether the reply carried success.
struct OpenApp;

impl Application for OpenApp {
    fn new(_cx: &mut AppCx) -> Self {
        OpenApp
    }

    fn window_config(&self) -> WindowConfig {
        unframed()
    }

    fn build(&mut self, cx: &mut BuildCx<'_>) {
        build_root(cx, |ev, picked| {
            let opened = ev.services().launcher().open_url("https://viso.dev/");
            ev.spawn_then(opened, move |cx, opened| {
                cx.set(picked, StateValue::Int(if opened.is_ok() { 1 } else { -1 }));
            });
        });
    }
}

/// Awaits a reply that another thread completes.
struct ThreadApp;

impl Application for ThreadApp {
    fn new(_cx: &mut AppCx) -> Self {
        ThreadApp
    }

    fn window_config(&self) -> WindowConfig {
        unframed()
    }

    fn build(&mut self, cx: &mut BuildCx<'_>) {
        build_root(cx, |ev, picked| {
            let (completer, answer) = reply::<i32>();
            ev.spawn_then(answer, move |cx, value| {
                cx.set(picked, StateValue::Int(value.unwrap_or(0)));
            });
            std::thread::spawn(move || completer.complete(Ok(7)))
                .join()
                .unwrap();
        });
    }
}

/// A future pending once, waking itself, then ready.
struct YieldOnce(bool);

impl std::future::Future for YieldOnce {
    type Output = ();
    fn poll(
        mut self: std::pin::Pin<&mut Self>,
        cx: &mut std::task::Context<'_>,
    ) -> std::task::Poll<()> {
        if self.0 {
            return std::task::Poll::Ready(());
        }
        self.0 = true;
        cx.waker().wake_by_ref();
        std::task::Poll::Pending
    }
}

/// Yields to itself [`STEPS`] times, reporting each step through its
/// `AsyncCx`.
struct YieldApp;

impl Application for YieldApp {
    fn new(_cx: &mut AppCx) -> Self {
        YieldApp
    }

    fn window_config(&self) -> WindowConfig {
        unframed()
    }

    fn build(&mut self, cx: &mut BuildCx<'_>) {
        build_root(cx, |ev, picked| {
            let steps = STEPS.with(Cell::get);
            ev.spawn_with(move |acx| async move {
                for step in 0..steps {
                    acx.set(picked, StateValue::Int(step as i32));
                    YieldOnce(false).await;
                }
                acx.update(move |cx| {
                    cx.set(picked, StateValue::Int(100 + steps as i32));
                });
            });
        });
    }
}

/// The fewest frames after the script in which [`YieldApp`]'s task of
/// `steps` steps lands its last write.
fn frames_to_finish(steps: u32) -> u32 {
    STEPS.with(|s| s.set(steps));
    (0..32)
        .find(|&frames| {
            let app = viso::__test_support::drive_scripted_frames::<YieldApp>(
                vec![redraw(), press()],
                STEP,
                frames,
            );
            app.states().get(picked()) == Some(StateValue::Int(100 + steps as i32))
        })
        .expect("the task finishes")
}

fn redraw() -> RawEvent {
    RawEvent::RedrawRequested {
        window: WindowId(1),
    }
}

fn press() -> RawEvent {
    RawEvent::Pointer(RawPointer::mouse(
        WindowId(1),
        400.0,
        300.0,
        RawButtons::PRIMARY,
        Modifiers::default(),
        RawPhase::Down,
    ))
}

fn picked() -> StateId {
    PICKED.with(Cell::get).expect("build published the cell")
}

#[test]
fn a_service_reply_writes_back_through_the_continuation() {
    let mock = Mock::new();
    let app = drive_scripted_with_services::<OpenApp>(
        vec![redraw(), press(), redraw()],
        STEP,
        mock.services(),
    );
    assert_eq!(mock.calls(), [Call::OpenUrl("https://viso.dev/".into())]);
    assert_eq!(app.states().get(picked()), Some(StateValue::Int(1)));
    assert_eq!(
        app.store().task_count(),
        0,
        "a finished task leaves the store"
    );
}

#[test]
fn a_reply_completed_on_another_thread_wakes_the_loop() {
    // No beat follows the press: the continuation runs only if the kick
    // reached `on_wakeup` and the redraw it requested ran a frame.
    let app = drive_scripted::<ThreadApp>(vec![redraw(), press()], STEP);
    assert_eq!(app.states().get(picked()), Some(StateValue::Int(7)));
}

#[test]
fn steps_that_only_await_cost_no_frame() {
    let one = frames_to_finish(1);
    assert_eq!(frames_to_finish(6), one);
}

#[test]
fn an_async_cx_reports_across_awaits() {
    STEPS.with(|s| s.set(3));
    let app = drive_scripted::<YieldApp>(vec![redraw(), press()], STEP);
    assert_eq!(app.states().get(picked()), Some(StateValue::Int(103)));
    assert_eq!(app.store().task_count(), 0);
}

/// Awaits the read end of a pipe through a loop source and writes the byte
/// it reads.
#[cfg(unix)]
struct PipeApp;

#[cfg(unix)]
thread_local! {
    static PIPE: Cell<i32> = const { Cell::new(-1) };
}

#[cfg(unix)]
impl Application for PipeApp {
    fn new(_cx: &mut AppCx) -> Self {
        PipeApp
    }

    fn window_config(&self) -> WindowConfig {
        unframed()
    }

    fn build(&mut self, cx: &mut BuildCx<'_>) {
        build_root(cx, |ev, picked| {
            let fd = PIPE.with(Cell::get);
            ev.spawn_with(move |acx| async move {
                let ready =
                    viso::runtime::source::readiness(fd, viso::runtime::source::Interest::Readable)
                        .await;
                let mut byte = [0u8; 1];
                // SAFETY: the test keeps the descriptor open; the file is
                // never dropped, so it does not close it.
                let mut file = std::mem::ManuallyDrop::new(unsafe {
                    <std::fs::File as std::os::fd::FromRawFd>::from_raw_fd(fd)
                });
                let read = std::io::Read::read(&mut *file, &mut byte);
                let value = match (ready, read) {
                    (Ok(()), Ok(1)) => i32::from(byte[0]),
                    _ => -2,
                };
                acx.set(picked, StateValue::Int(value));
            });
        });
    }
}

#[cfg(unix)]
#[test]
fn a_task_awaits_a_descriptor() {
    use std::io::Write;
    use std::os::fd::AsRawFd;
    let (read, mut write) = std::io::pipe().expect("a pipe");
    write.write_all(&[42]).unwrap();
    PIPE.with(|p| p.set(read.as_raw_fd()));
    let app = drive_scripted::<PipeApp>(vec![redraw(), press()], STEP);
    assert_eq!(app.states().get(picked()), Some(StateValue::Int(42)));
    drop(read);
}
