//! The frame clock: the injectable time source the scheduler samples once per
//! frame to compute a delta.
//!
//! The runtime does not read the wall clock directly. It reads it through a
//! [`FrameClock`] so headless tests can inject a [`ManualClock`] and step time
//! by a fixed `dt` each frame — the headless deterministic-time contract.
//! Production uses [`WallClock`], a zero-state wrapper over [`Instant::now`]
//! that costs a single syscall per frame (the delta a driver needs to advance
//! animations by real elapsed time). This is taking the semantics (an
//! injectable, deterministic time source) over the coarse mechanism (a
//! hard-coded wall clock) — animation tests are non-deterministic otherwise.

use std::time::Duration;

use viso_platform::Instant;

/// A source of monotonic time, sampled once at the head of each frame.
///
/// `now` takes `&mut self` so a manual clock can advance its cursor as a side
/// effect of being read; a wall clock ignores the mutability and returns the
/// live instant.
pub trait FrameClock {
    /// The current instant. The scheduler diffs consecutive samples to derive
    /// the per-frame delta.
    fn now(&mut self) -> Instant;

    /// The instant the next [`now`](Self::now) would return, without
    /// consuming a read. An out-of-frame check (is a timer due?) reads this so
    /// it does not step a clock that advances per read.
    fn peek(&self) -> Instant;

    /// The instant a frame shown at `target` samples: the display's present,
    /// for a clock that follows the display. A deterministic clock keeps its
    /// own steps and ignores it.
    fn at_present(&mut self, target: Instant) -> Instant {
        let _ = target;
        self.now()
    }

    /// Whether time moves only as frames or the test move it, never on its
    /// own: then a loop kick runs a frame whatever the driver asks, since an
    /// idle loop would otherwise never reach a deadline. Default `false`.
    fn moves_by_frames(&self) -> bool {
        false
    }
}

/// The production clock: reads the real monotonic clock. Zero state, one
/// `Instant::now()` per frame.
#[derive(Debug, Default, Clone, Copy)]
pub struct WallClock;

impl FrameClock for WallClock {
    #[inline]
    fn now(&mut self) -> Instant {
        Instant::now()
    }

    #[inline]
    fn peek(&self) -> Instant {
        Instant::now()
    }

    /// The display's present: animation then lands on its grid.
    #[inline]
    fn at_present(&mut self, target: Instant) -> Instant {
        target.max(Instant::now())
    }
}

/// A deterministic clock for headless tests: holds a cursor the test advances
/// explicitly, so each frame observes exactly the delta the test scripted.
///
/// Construct at some base instant, then [`advance`](Self::advance) before each
/// scripted beat; the next `now` returns the advanced cursor. Because the
/// runtime samples `now` once per frame and diffs consecutive samples, a test
/// that advances by a fixed `dt` before every beat drives frames that each see
/// exactly that `dt`.
#[derive(Debug, Clone, Copy)]
pub struct ManualClock {
    cursor: Instant,
}

impl ManualClock {
    /// Start the clock at `base`. Tests typically pass `Instant::now()`; only
    /// the *differences* between samples matter, so the absolute base is free.
    pub fn new(base: Instant) -> Self {
        Self { cursor: base }
    }

    /// Move the cursor forward by `delta`. The next `now` reflects it.
    pub fn advance(&mut self, delta: std::time::Duration) {
        self.cursor += delta;
    }
}

impl FrameClock for ManualClock {
    #[inline]
    fn now(&mut self) -> Instant {
        self.cursor
    }

    #[inline]
    fn peek(&self) -> Instant {
        self.cursor
    }

    fn moves_by_frames(&self) -> bool {
        true
    }
}

/// A deterministic clock that advances a fixed `step` on every read.
///
/// Where [`ManualClock`] needs the test to `advance` it between beats, this one
/// steps itself: each `now` moves the cursor forward by `step`, so every frame
/// the scheduler runs observes exactly that delta with no test intervention.
/// That is what a headless *animation* test needs — the pump loops internally
/// (a driver that `wants_animation` keeps requesting beats), and the test
/// cannot reach in between frames to advance a manual cursor. A fixed step per
/// frame drives a slide to completion at a known, reproducible rate.
///
/// The first read still yields the base instant (delta `ZERO`, matching the
/// scheduler's first-frame contract); the step applies from the second read on.
#[derive(Debug, Clone, Copy)]
pub struct FixedStepClock {
    cursor: Instant,
    step: Duration,
    started: bool,
}

impl FixedStepClock {
    /// Start at `base`, advancing `step` on every read after the first.
    pub fn new(base: Instant, step: Duration) -> Self {
        Self {
            cursor: base,
            step,
            started: false,
        }
    }
}

impl FrameClock for FixedStepClock {
    #[inline]
    fn now(&mut self) -> Instant {
        if self.started {
            self.cursor += self.step;
        } else {
            self.started = true;
        }
        self.cursor
    }

    #[inline]
    fn peek(&self) -> Instant {
        if self.started {
            self.cursor + self.step
        } else {
            self.cursor
        }
    }

    fn moves_by_frames(&self) -> bool {
        true
    }
}

/// A clock a scenario can hold and move on: the clock `C` under it runs
/// while nothing holds it; [`script::pause`] freezes it where it is,
/// [`script::advance`] moves it on, held or not, and [`script::resume`]
/// lets it run on from where it was. The commands are the UI thread's and
/// take effect at the clock's next read, so a frame observes each whole.
///
/// It never runs backwards: a resumed clock goes on from the instant it was
/// held at, behind the clock under it by as long as it was held.
#[derive(Debug, Clone, Copy)]
pub struct ScriptedClock<C> {
    inner: C,
    /// An instant of the clock under it and the instant it reads as, since
    /// the last pause or resume.
    from: Option<(Instant, Instant)>,
    held: bool,
}

impl<C: FrameClock> ScriptedClock<C> {
    /// Over `inner`, running.
    pub fn new(inner: C) -> Self {
        Self {
            inner,
            from: None,
            held: false,
        }
    }

    /// What `inner` reads as with `pending` taken: the new anchor, whether
    /// it is held, and the instant.
    fn map(&self, inner: Instant, pending: script::Pending) -> ((Instant, Instant), bool, Instant) {
        let (inner_at, at) = self.from.unwrap_or((inner, inner));
        let mut now = if self.held {
            at
        } else {
            at + inner.saturating_duration_since(inner_at)
        };
        let mut from = (inner_at, at);
        let mut held = self.held;
        if let Some(hold) = pending.hold
            && hold != held
        {
            from = (inner, now);
            held = hold;
        }
        now += pending.advance;
        from.1 += pending.advance;
        (from, held, now)
    }

    fn read(&mut self, inner: Instant) -> Instant {
        let (from, held, now) = self.map(inner, script::take());
        self.from = Some(from);
        self.held = held;
        now
    }
}

impl<C: FrameClock> FrameClock for ScriptedClock<C> {
    fn now(&mut self) -> Instant {
        let inner = self.inner.now();
        self.read(inner)
    }

    fn peek(&self) -> Instant {
        self.map(self.inner.peek(), script::pending()).2
    }

    fn at_present(&mut self, target: Instant) -> Instant {
        // A held clock does not follow the display.
        let inner = self.inner.at_present(target);
        self.read(inner)
    }

    fn moves_by_frames(&self) -> bool {
        self.inner.moves_by_frames()
    }
}

/// The commands of a [`ScriptedClock`] on this thread: what a scenario's
/// `clock` steps call. Without a scripted clock under the scheduler they
/// do nothing.
pub mod script {
    use std::cell::Cell;
    use std::time::Duration;

    #[derive(Debug, Clone, Copy, Default)]
    pub(super) struct Pending {
        /// Held or let go since the last read; the last command wins.
        pub(super) hold: Option<bool>,
        pub(super) advance: Duration,
    }

    thread_local! {
        static PENDING: Cell<Pending> = const { Cell::new(Pending { hold: None, advance: Duration::ZERO }) };
        static HELD: Cell<bool> = const { Cell::new(false) };
    }

    fn change(f: impl FnOnce(&mut Pending)) {
        PENDING.with(|cell| {
            let mut pending = cell.get();
            f(&mut pending);
            cell.set(pending);
        });
    }

    /// Hold the clock where it is.
    pub fn pause() {
        change(|p| p.hold = Some(true));
        HELD.with(|h| h.set(true));
    }

    /// Let a held clock run on from where it was.
    pub fn resume() {
        if HELD.with(Cell::get) {
            change(|p| p.hold = Some(false));
            HELD.with(|h| h.set(false));
        }
    }

    /// Move the clock on by `by`.
    pub fn advance(by: Duration) {
        change(|p| p.advance += by);
    }

    /// Whether the clock is held.
    pub fn held() -> bool {
        HELD.with(Cell::get)
    }

    pub(super) fn take() -> Pending {
        PENDING.with(|cell| cell.replace(Pending::default()))
    }

    pub(super) fn pending() -> Pending {
        PENDING.with(Cell::get)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::Duration;

    #[test]
    fn wall_clock_is_monotonic_and_advances() {
        let mut clock = WallClock;
        let a = clock.now();
        let b = clock.now();
        assert!(b >= a, "the wall clock never runs backwards");
    }

    #[test]
    fn manual_clock_holds_until_advanced() {
        let base = Instant::now();
        let mut clock = ManualClock::new(base);
        assert_eq!(clock.now(), base, "an un-advanced manual clock is frozen");
        assert_eq!(clock.now(), base, "repeated reads return the same cursor");
    }

    #[test]
    fn fixed_step_clock_first_read_is_the_base_then_steps() {
        let base = Instant::now();
        let step = Duration::from_millis(16);
        let mut clock = FixedStepClock::new(base, step);
        // First read is the base, so the scheduler's first frame sees a ZERO
        // delta (diff against the launch sample), matching the run contract.
        assert_eq!(clock.now(), base, "the first read yields the base instant");
        // Every read after steps by exactly `step`.
        assert_eq!(clock.now() - base, step, "the second read steps by one dt");
        assert_eq!(
            clock.now() - base,
            step * 2,
            "each further read adds another dt"
        );
    }

    #[test]
    fn peek_is_the_next_read_and_does_not_step() {
        let base = Instant::now();
        let step = Duration::from_millis(16);
        let mut clock = FixedStepClock::new(base, step);
        assert_eq!(
            clock.peek(),
            base,
            "before the first read, peek is the base"
        );
        assert_eq!(clock.now(), base);
        assert_eq!(clock.peek(), base + step, "peek names the next read");
        assert_eq!(clock.peek(), base + step, "peeking twice does not step");
        assert_eq!(clock.now(), base + step);
    }

    #[test]
    fn manual_clock_advances_by_exactly_the_scripted_delta() {
        let base = Instant::now();
        let mut clock = ManualClock::new(base);
        let dt = Duration::from_millis(16);
        clock.advance(dt);
        assert_eq!(clock.now() - base, dt, "one advance moves the cursor by dt");
        clock.advance(dt);
        assert_eq!(
            clock.now() - base,
            dt * 2,
            "advances accumulate on the cursor"
        );
    }

    #[test]
    fn a_scripted_clock_holds_steps_and_goes_on_from_where_it_was() {
        let base = Instant::now();
        let ms = Duration::from_millis;
        let mut clock = ScriptedClock::new(FixedStepClock::new(base, ms(10)));
        assert_eq!(clock.now(), base);
        assert_eq!(clock.now(), base + ms(10));
        script::pause();
        assert!(script::held());
        assert_eq!(
            clock.now(),
            base + ms(20),
            "held at the read it was told at"
        );
        assert_eq!(clock.now(), base + ms(20), "held, it stays");
        script::advance(ms(250));
        assert_eq!(clock.peek(), base + ms(270), "peek sees the step");
        assert_eq!(clock.now(), base + ms(270));
        assert_eq!(clock.now(), base + ms(270));
        script::resume();
        assert!(!script::held());
        assert_eq!(clock.now(), base + ms(270), "resumed where it was");
        assert_eq!(clock.now(), base + ms(280), "then it runs");
        script::advance(ms(5));
        assert_eq!(clock.now(), base + ms(295), "a step while running adds on");
    }
}
