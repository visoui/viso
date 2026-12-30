//! The sleeps the views' tasks wait on (`viso::time::sleep`), timed by the
//! frame clock: each is due its duration after the frame that asks for it,
//! wakes on the first frame at or past that instant, and keeps the loop
//! waiting for it as a UI timer does, so a headless drive's fixed-step clock
//! times it as it times everything else. On a display a frame's instant is
//! when it will be shown, ahead of the clock by the display's lead, and
//! frames come a refresh apart: a sleep rings on the frame shown nearest its
//! instant, half a refresh either way, and the loop wakes for it that lead
//! and half a refresh early. The wake rings it at the instant a frame asked
//! then is shown, and what its task hands back commits there: it asks that
//! frame only when it changed what the window shows. A sleep a task asks
//! once a sleep resumed it counts from where that one was due, not from the
//! frame it rang on, so a loop of sleeps keeps their sum and does not round
//! each to whole frames.

use std::cell::{Cell, RefCell};
use std::future::Future;
use std::pin::Pin;
use std::rc::{Rc, Weak};
use std::task::{Context, Poll, Waker};
use std::time::Duration;

use viso_behavior::native::Timers;
use viso_runtime::Instant;

/// The sleeps of a driver's views, the instant of its last frame, and the
/// first: the clock brushes and `viso::time::now` read starts there.
#[derive(Default)]
pub(crate) struct Sleeps {
    now: Cell<Option<Instant>>,
    origin: Cell<Option<Instant>>,
    alarms: RefCell<Vec<Weak<Alarm>>>,
    /// How far ahead of the clock the last frame's instant was: when the
    /// display shows it.
    lead: Cell<Duration>,
    /// Half the display's refresh: how early a frame may ring a sleep.
    slack: Cell<Duration>,
    /// When the last frame is shown and the display's refresh: the grid
    /// the frames after it are shown on.
    grid: Cell<Option<(Instant, Duration)>>,
    /// Where the sleep that resumed the tasks running since the last ring
    /// was due.
    resumed: Cell<Resumed>,
}

/// The sleeps the tasks running since the last ring were resumed by.
#[derive(Debug, Clone, Copy, Default, PartialEq)]
enum Resumed {
    /// None: a sleep asked now counts from the clock.
    #[default]
    None,
    /// One, due then: a sleep asked now counts from there.
    At(Instant),
    /// Several, due apart: which task asks is not known, so a sleep counts
    /// from the clock.
    Many,
}

/// The most a frame's instant is taken to lead the clock.
const MAX_LEAD: Duration = Duration::from_millis(50);

/// One sleep: when it is due, whether it has rung, and who waits on it.
struct Alarm {
    due: Instant,
    rung: Cell<bool>,
    waker: RefCell<Option<Waker>>,
}

impl Sleeps {
    /// What makes each view host a handle on these sleeps.
    pub(crate) fn maker(self: &Rc<Self>) -> viso_view::MakeTimers {
        let sleeps = Rc::clone(self);
        Rc::new(move || Box::new(Handle(Rc::clone(&sleeps))) as Box<dyn Timers>)
    }

    /// Rings every sleep due by `now`, the frame's instant, waking its task.
    pub(crate) fn ring(&self, now: Instant) {
        // Never back: a kick between frames rings at the wall clock, behind
        // the last frame's instant when that is a present ahead of it.
        let now = self.now.get().map_or(now, |last| last.max(now));
        self.now.set(Some(now));
        self.resumed.set(Resumed::None);
        if self.origin.get().is_none() {
            self.origin.set(Some(now));
        }
        let mut alarms = self.alarms.borrow_mut();
        if alarms.is_empty() {
            return;
        }
        alarms.retain(|alarm| {
            let Some(alarm) = alarm.upgrade() else {
                return false;
            };
            if alarm.due > now + self.slack.get() {
                return true;
            }
            alarm.rung.set(true);
            if let Some(waker) = alarm.waker.borrow_mut().take() {
                waker.wake();
            }
            false
        });
    }

    /// A sleep due at `due` resumed its task.
    fn resume(&self, due: Instant) {
        self.resumed.set(match self.resumed.get() {
            Resumed::None => Resumed::At(due),
            Resumed::At(at) if at == due => Resumed::At(at),
            _ => Resumed::Many,
        });
    }

    /// Where a sleep asked now counts from: where the sleep that resumed
    /// the asking task was due, else the clock.
    fn start(&self) -> Instant {
        match self.resumed.get() {
            Resumed::At(due) => due,
            _ => self.now.get().unwrap_or_else(Instant::now),
        }
    }

    /// How long the clock has run at `now`, from the first frame it rang.
    pub(crate) fn clock(&self, now: Instant) -> Duration {
        let origin = self.origin.get().unwrap_or(now);
        self.origin.set(Some(origin));
        now.saturating_duration_since(origin)
    }

    /// The instant the soonest sleep is due, if one waits.
    pub(crate) fn earliest(&self) -> Option<Instant> {
        self.alarms
            .borrow()
            .iter()
            .filter_map(Weak::upgrade)
            .map(|alarm| alarm.due)
            .min()
    }

    /// Records how far ahead of the clock a frame's instant is, the display
    /// showing it then, and the display's refresh; zero where nothing tells.
    pub(crate) fn set_display(&self, lead: Duration, refresh: Duration) {
        self.lead.set(lead.min(MAX_LEAD));
        self.slack.set((refresh / 2).min(MAX_LEAD));
    }

    /// Records when the last frame is shown, `present`, and the display's
    /// refresh: the frames after it are shown a whole number of refreshes on.
    pub(crate) fn set_grid(&self, present: Instant, refresh: Duration) {
        self.grid
            .set((!refresh.is_zero()).then_some((present, refresh)));
    }

    /// When the loop asks for the frame that rings the soonest sleep: its
    /// due instant less the display's lead and half a refresh.
    pub(crate) fn wake_at(&self) -> Option<Instant> {
        let due = self.earliest()?;
        let early = self.lead.get() + self.slack.get();
        Some(due.checked_sub(early).unwrap_or(due))
    }

    /// The instant a frame asked for at `now` is shown: `now` and the
    /// display's lead, on the display's grid, after the last frame's.
    #[cfg(any(test, not(feature = "headless")))]
    pub(crate) fn shown(&self, now: Instant) -> Instant {
        let at = now + self.lead.get();
        let Some((present, refresh)) = self.grid.get() else {
            return at;
        };
        let after = at.saturating_duration_since(present);
        let steps = after.as_nanos().div_ceil(refresh.as_nanos()).max(1);
        present + refresh * u32::try_from(steps).unwrap_or(u32::MAX)
    }
}

/// A view host's handle on its driver's sleeps.
struct Handle(Rc<Sleeps>);

impl Timers for Handle {
    fn elapsed(&self) -> Option<Duration> {
        let now = self.0.now.get()?;
        Some(self.0.clock(now))
    }

    fn sleep(&mut self, duration: Duration) -> Pin<Box<dyn Future<Output = ()>>> {
        let now = self.0.start();
        // From now at the earliest: the clock rang last at the last frame or
        // kick, and a handler that runs after the loop idled a while would
        // otherwise ask for a sleep already over (a debounce that waits for
        // nothing). A headless clock moves only by its frames.
        #[cfg(not(feature = "headless"))]
        let now = now.max(Instant::now());
        let alarm = Rc::new(Alarm {
            due: now + duration,
            rung: Cell::new(duration.is_zero()),
            waker: RefCell::new(None),
        });
        if !duration.is_zero() {
            self.0.alarms.borrow_mut().push(Rc::downgrade(&alarm));
        }
        Box::pin(Sleep(alarm, Rc::clone(&self.0)))
    }
}

/// A task's wait on one sleep, and the sleeps it is timed by.
struct Sleep(Rc<Alarm>, Rc<Sleeps>);

impl Future for Sleep {
    type Output = ();

    fn poll(self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<()> {
        if self.0.rung.get() {
            self.1.resume(self.0.due);
            return Poll::Ready(());
        }
        *self.0.waker.borrow_mut() = Some(cx.waker().clone());
        Poll::Pending
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::Arc;
    use std::sync::atomic::{AtomicUsize, Ordering};
    use std::task::Wake;

    struct Count(AtomicUsize);

    impl Wake for Count {
        fn wake(self: Arc<Self>) {
            self.0.fetch_add(1, Ordering::SeqCst);
        }
    }

    #[test]
    fn a_sleep_rings_on_the_first_frame_past_its_duration() {
        let sleeps = Rc::new(Sleeps::default());
        // Ahead of the wall clock, as a frame's instant is: a sleep counts
        // from it.
        let start = Instant::now() + Duration::from_secs(60);
        sleeps.ring(start);
        let mut timers = (sleeps.maker())();
        let mut sleep = timers.sleep(Duration::from_millis(100));
        let woken = Arc::new(Count(AtomicUsize::new(0)));
        let waker = Waker::from(Arc::clone(&woken));
        let mut cx = Context::from_waker(&waker);
        assert!(sleep.as_mut().poll(&mut cx).is_pending());
        assert_eq!(sleeps.earliest(), Some(start + Duration::from_millis(100)));
        sleeps.ring(start + Duration::from_millis(99));
        assert_eq!(woken.0.load(Ordering::SeqCst), 0, "not due yet");
        sleeps.ring(start + Duration::from_millis(116));
        assert_eq!(woken.0.load(Ordering::SeqCst), 1);
        assert!(sleep.as_mut().poll(&mut cx).is_ready());
        assert_eq!(sleeps.earliest(), None, "nothing keeps the loop waiting");
    }

    #[test]
    fn a_sleep_rings_on_the_frame_shown_nearest_its_instant() {
        let sleeps = Rc::new(Sleeps::default());
        // Ahead of the wall clock, as a frame's instant is: a sleep counts
        // from it.
        let start = Instant::now() + Duration::from_secs(60);
        sleeps.ring(start);
        let mut timers = (sleeps.maker())();
        let _sleep = timers.sleep(Duration::from_millis(30));
        let due = start + Duration::from_millis(30);
        assert_eq!(sleeps.wake_at(), Some(due), "no lead where nothing tells");
        let ms = Duration::from_millis;
        sleeps.set_display(ms(6), ms(6));
        assert_eq!(
            sleeps.wake_at(),
            Some(due - ms(9)),
            "the lead and half a refresh"
        );
        sleeps.ring(start + ms(26));
        assert_eq!(
            sleeps.earliest(),
            Some(due),
            "a frame shown 4 ms early is too soon"
        );
        sleeps.ring(start + ms(28));
        assert_eq!(
            sleeps.earliest(),
            None,
            "one shown 2 ms early is the nearest"
        );
        sleeps.set_display(ms(1000), ms(1000));
        let _later = timers.sleep(ms(200));
        let due = start + ms(28) + ms(200);
        assert_eq!(
            sleeps.wake_at(),
            Some(due - 2 * MAX_LEAD),
            "both are bounded"
        );
    }

    #[test]
    fn a_wake_rings_a_sleep_at_the_present_on_the_display_s_grid() {
        let sleeps = Rc::new(Sleeps::default());
        let ms = Duration::from_millis;
        let present = Instant::now() + Duration::from_secs(60);
        sleeps.ring(present);
        sleeps.set_display(ms(16), ms(16));
        sleeps.set_grid(present, ms(16));
        let mut timers = (sleeps.maker())();
        let _sleep = timers.sleep(ms(30));
        let wake = sleeps.wake_at().expect("a sleep waits");
        assert_eq!(wake, present + ms(6));
        let shown = sleeps.shown(wake);
        assert_eq!(shown, present + ms(32), "the present nearest 30 ms on");
        sleeps.ring(shown);
        assert_eq!(sleeps.earliest(), None);
        let _next = timers.sleep(ms(30));
        assert_eq!(
            sleeps.earliest(),
            Some(present + ms(62)),
            "the next counts from that present"
        );
        assert_eq!(sleeps.shown(sleeps.wake_at().unwrap()), present + ms(64));
    }

    #[test]
    fn a_loop_of_sleeps_keeps_their_sum_on_a_display_s_grid() {
        let sleeps = Rc::new(Sleeps::default());
        let ms = Duration::from_millis;
        let start = Instant::now() + Duration::from_secs(60);
        sleeps.ring(start);
        sleeps.set_display(ms(16), ms(16));
        sleeps.set_grid(start, ms(16));
        let mut timers = (sleeps.maker())();
        let waker = Waker::from(Arc::new(Count(AtomicUsize::new(0))));
        let mut cx = Context::from_waker(&waker);
        let mut sleep = timers.sleep(ms(30));
        let mut shown = Vec::new();
        for _ in 0..8 {
            assert!(sleep.as_mut().poll(&mut cx).is_pending());
            let at = sleeps.shown(sleeps.wake_at().expect("a sleep waits"));
            sleeps.ring(at);
            assert!(sleep.as_mut().poll(&mut cx).is_ready());
            shown.push(at.duration_since(start));
            sleep = timers.sleep(ms(30));
        }
        assert_eq!(
            shown,
            [32, 64, 96, 112, 144, 176, 208, 240].map(ms),
            "each on the frame nearest a whole number of 30 ms, not 32 ms apart"
        );
        assert_eq!(
            sleeps.earliest(),
            Some(start + ms(270)),
            "the ninth is due 270 ms on"
        );
    }

    #[test]
    fn sleeps_that_resume_several_tasks_at_once_count_from_the_clock() {
        let sleeps = Rc::new(Sleeps::default());
        let ms = Duration::from_millis;
        let start = Instant::now() + Duration::from_secs(60);
        sleeps.ring(start);
        let mut timers = (sleeps.maker())();
        let waker = Waker::from(Arc::new(Count(AtomicUsize::new(0))));
        let mut cx = Context::from_waker(&waker);
        let mut a = timers.sleep(ms(30));
        let mut b = timers.sleep(ms(31));
        assert!(a.as_mut().poll(&mut cx).is_pending());
        assert!(b.as_mut().poll(&mut cx).is_pending());
        sleeps.ring(start + ms(32));
        assert!(a.as_mut().poll(&mut cx).is_ready());
        assert!(b.as_mut().poll(&mut cx).is_ready());
        let _next = timers.sleep(ms(30));
        assert_eq!(sleeps.earliest(), Some(start + ms(62)), "from the ring");
        sleeps.ring(start + ms(40));
        let _later = timers.sleep(ms(30));
        assert_eq!(
            sleeps.earliest(),
            Some(start + ms(62)),
            "a ring forgets what resumed the tasks before it"
        );
    }

    #[test]
    fn the_views_read_the_clock_brushes_read() {
        let sleeps = Rc::new(Sleeps::default());
        let start = Instant::now();
        sleeps.ring(start);
        let timers = (sleeps.maker())();
        assert_eq!(
            timers.elapsed(),
            Some(Duration::ZERO),
            "it starts at the first frame"
        );
        sleeps.ring(start + Duration::from_millis(1500));
        assert_eq!(timers.elapsed(), Some(Duration::from_millis(1500)));
        assert_eq!(
            sleeps.clock(start + Duration::from_millis(1500)),
            Duration::from_millis(1500)
        );
    }

    #[cfg(not(feature = "headless"))]
    #[test]
    fn a_sleep_asked_after_the_loop_idled_counts_from_now() {
        let sleeps = Rc::new(Sleeps::default());
        let rung = Instant::now() - Duration::from_secs(10);
        sleeps.ring(rung);
        let mut timers = (sleeps.maker())();
        let _sleep = timers.sleep(Duration::from_millis(300));
        let due = sleeps.earliest().expect("it waits");
        assert!(
            due >= rung + Duration::from_secs(10),
            "a debounce asked now waits its time from now, not from the last frame"
        );
        sleeps.ring(rung + Duration::from_secs(5));
        assert_eq!(
            sleeps.earliest(),
            Some(due),
            "a kick before it is due rings nothing"
        );
    }

    #[test]
    fn a_dropped_sleep_keeps_nothing_waiting() {
        let sleeps = Rc::new(Sleeps::default());
        sleeps.ring(Instant::now());
        let mut timers = (sleeps.maker())();
        drop(timers.sleep(Duration::from_secs(5)));
        assert_eq!(sleeps.earliest(), None);
        assert!(
            timers
                .sleep(Duration::ZERO)
                .as_mut()
                .poll(&mut Context::from_waker(Waker::noop()))
                .is_ready()
        );
    }
}
