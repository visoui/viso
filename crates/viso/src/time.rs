//! Waiting in a task. A sleep follows the app's frame clock, so a headless
//! run steps through it as its frames do:
//!
//! ```ignore
//! ev.spawn_then(viso::time::sleep(Duration::from_millis(300)), move |cx, ()| {
//!     cx.set(shown, true);
//! });
//! ```
//!
//! The task's id cancels it ([`EventCx::cancel_task`](crate::ui::EventCx::cancel_task)),
//! and a task an effect spawned goes when the effect runs again.

use core::future::Future;
use core::time::Duration;

/// Work that finishes once `duration` has passed, on the app's frame clock;
/// outside an app, on the process's timer thread.
pub fn sleep(duration: Duration) -> impl Future<Output = ()> {
    viso_view::sleep(duration)
}
