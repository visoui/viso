//! The simulation ticks a profile capture samples beside its frames: the
//! runtime opens a capture on this thread, each game session hands over
//! the ticks it ran while one is open, timed on the capture's clock, and
//! the runtime takes them with its frames.

use std::cell::RefCell;
use std::time::Instant;

use viso_dev_protocol::profile::Ticks;

struct Capture {
    origin: Instant,
    ticks: Ticks,
}

thread_local! {
    static CAPTURE: RefCell<Option<Capture>> = const { RefCell::new(None) };
}

/// Opens a capture whose clock began at `origin`, dropping the one open.
pub fn open_tick_capture(origin: Instant) {
    CAPTURE.with(|c| {
        *c.borrow_mut() = Some(Capture {
            origin,
            ticks: Ticks::default(),
        });
    });
}

/// Closes the capture open, returning the ticks it was not yet asked for.
pub fn close_tick_capture() -> Option<Ticks> {
    CAPTURE.with(|c| c.borrow_mut().take().map(|c| c.ticks))
}

/// When the open capture's clock began: a game session profiles its ticks
/// while there is one.
pub fn tick_capture() -> Option<Instant> {
    CAPTURE.with(|c| c.borrow().as_ref().map(|c| c.origin))
}

/// Hands `ticks` to the open capture, timed on its clock; with none open
/// they go.
pub fn hand_over_ticks(ticks: Ticks) {
    CAPTURE.with(|c| {
        if let Some(capture) = c.borrow_mut().as_mut() {
            capture.ticks.append(ticks);
        }
    });
}

/// The ticks the open capture holds, taken.
pub fn take_captured_ticks() -> Ticks {
    CAPTURE.with(|c| {
        c.borrow_mut()
            .as_mut()
            .map(|c| std::mem::take(&mut c.ticks))
            .unwrap_or_default()
    })
}
