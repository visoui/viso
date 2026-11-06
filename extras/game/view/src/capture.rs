//! A game's ticks in a profile capture: while the runtime captures, a
//! session profiles its ticks and hands each frame's to the capture, timed
//! on the capture's clock and placed on the thread they ran on.

use std::time::Instant;

use viso_dev_protocol::profile::{SIM_THREAD, TickKind, TickSample, TickSpan, Ticks, UI_THREAD};
use viso_game::{SpanKind, TICK_THREAD, TickProfile};

/// A session's part in the capture open: when its profiling began, while
/// it profiles for one.
#[derive(Debug, Default)]
pub(crate) struct Captured {
    origin: Option<Instant>,
}

/// What a session profiles through: the game on this thread or on its own.
pub(crate) trait Profiled {
    /// Starts profiling, or stops; when it began, while on.
    fn set_profiling(&mut self, on: bool) -> Option<Instant>;
    fn take_profile(&mut self) -> TickProfile;
    /// Whether the ticks run on a simulation thread.
    fn on_thread(&self) -> bool;
}

impl Captured {
    /// Profiles `game` while a capture is open and hands it the ticks run
    /// since the last frame; stops once the capture closed.
    pub(crate) fn frame(&mut self, game: &mut dyn Profiled) {
        let capture = viso_view::tick_capture();
        let origin = match (capture, self.origin) {
            (None, None) => return,
            (None, Some(_)) => {
                game.set_profiling(false);
                self.origin = None;
                return;
            }
            (Some(_), Some(origin)) => origin,
            (Some(_), None) => match game.set_profiling(true) {
                Some(origin) => *self.origin.insert(origin),
                None => return,
            },
        };
        let Some(capture) = capture else { return };
        let profile = game.take_profile();
        if profile.ticks.is_empty() && profile.dropped == 0 {
            return;
        }
        viso_view::hand_over_ticks(ticks(profile, origin, capture, game.on_thread()));
    }
}

/// `profile`, timed from `origin`, on the clock of a capture that began at
/// `capture`.
fn ticks(profile: TickProfile, origin: Instant, capture: Instant, on_thread: bool) -> Ticks {
    let nanos = |d: std::time::Duration| i128::try_from(d.as_nanos()).unwrap_or(i128::MAX);
    // How far the profile's clock is ahead of the capture's.
    let shift = match origin.checked_duration_since(capture) {
        Some(ahead) => nanos(ahead),
        None => -nanos(capture.duration_since(origin)),
    };
    let tick_thread = if on_thread { SIM_THREAD } else { UI_THREAD };
    let thread = |t: u32| match t {
        TICK_THREAD => tick_thread,
        worker => SIM_THREAD + worker,
    };
    let kind = |k: SpanKind| match k {
        SpanKind::Phase => TickKind::Phase,
        SpanKind::System => TickKind::System,
        SpanKind::Rust => TickKind::Rust,
        SpanKind::Batch => TickKind::Batch,
    };
    Ticks {
        names: profile.names,
        samples: profile
            .ticks
            .into_iter()
            .map(|t| TickSample {
                tick: t.tick,
                at: u64::try_from((i128::from(t.at) + shift).max(0)).unwrap_or(u64::MAX),
                nanos: t.nanos,
                thread: tick_thread,
                spans: t
                    .spans
                    .into_iter()
                    .map(|s| TickSpan {
                        name: s.name,
                        kind: kind(s.kind),
                        start: s.start,
                        nanos: s.nanos,
                        thread: thread(s.thread),
                    })
                    .collect(),
            })
            .collect(),
        dropped: profile.dropped,
    }
}
