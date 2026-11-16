//! Off-loop work: jobs that run on a resident pool of worker threads, shared
//! by everything in the process that has heavy, self-contained work to do
//! (decoding, building geometry) and must keep it off the UI thread.
//!
//! The pool is sized once, by [`configure`] before the first job; a build
//! that configures no threads, or a target that cannot spawn one (a web build
//! without threads), keeps the jobs queued for the loop thread to run in idle
//! slices ([`run_inline`]), so no caller may assume a worker exists. A
//! threaded web build's workers are Web Workers; the queue's lock never waits
//! on the page's thread, which may not.
//!
//! Three ways in:
//!
//! - [`run`] / [`run_in`] hand back a [`Work`], a future of the job's value
//!   that a UI task awaits. Dropping it unawaited cancels the job if it has
//!   not started, so stale work costs nothing.
//! - [`submit`] / [`submit_in`] run a job that hands its result back however
//!   it likes.
//! - [`scope`] forks jobs over borrowed data and joins them, the calling
//!   thread running queued scope jobs while it waits.
//!
//! Jobs wait in lanes. A worker takes scope jobs first (someone is blocked
//! on them), then [`Lane::Interactive`], then [`Lane::Background`], each lane
//! in the order submitted, and runs each at its lane's urgency
//! ([`thread::set_urgency`]): a background job is scheduled as background
//! work by the OS, on the efficiency cores of a hybrid processor.

use std::any::Any;
use std::collections::VecDeque;
use std::future::Future;
use std::marker::PhantomData;
use std::panic::{AssertUnwindSafe, catch_unwind, resume_unwind};
use std::pin::Pin;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, Condvar, Mutex, MutexGuard, OnceLock};
use std::task::{Context, Poll, Waker};
use std::time::Duration;

use viso_runtime::thread::{self, Urgency};

type Job = Box<dyn FnOnce() + Send + 'static>;

/// How soon a job's result is wanted, which orders it among the queued jobs
/// and sets the urgency it runs at.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default)]
pub enum Lane {
    /// Wanted for what is on screen: taken before any background job.
    #[default]
    Interactive,
    /// Wanted later or maybe never (prefetch, caches): taken when no
    /// interactive job waits, and run as background work.
    Background,
}

impl Lane {
    fn urgency(self) -> Urgency {
        match self {
            Lane::Interactive => Urgency::Interactive,
            Lane::Background => Urgency::Background,
        }
    }
}

/// No size configured yet: the pool sizes itself to the machine.
const UNSET: usize = usize::MAX;

static THREADS: AtomicUsize = AtomicUsize::new(UNSET);
static POOL: OnceLock<Pool> = OnceLock::new();

/// The queued jobs, a queue per lane and one for scope jobs.
#[derive(Default)]
struct Queues {
    scoped: VecDeque<Job>,
    interactive: VecDeque<Job>,
    background: VecDeque<Job>,
}

impl Queues {
    /// The next job to run and the lane it runs in.
    fn pop(&mut self) -> Option<(Job, Lane)> {
        if let Some(job) = self.scoped.pop_front() {
            return Some((job, Lane::Interactive));
        }
        if let Some(job) = self.interactive.pop_front() {
            return Some((job, Lane::Interactive));
        }
        self.background
            .pop_front()
            .map(|job| (job, Lane::Background))
    }

    fn is_empty(&self) -> bool {
        self.scoped.is_empty() && self.interactive.is_empty() && self.background.is_empty()
    }
}

struct Pool {
    queues: Mutex<Queues>,
    ready: Condvar,
    /// The worker threads running; `0` runs every job inline.
    threads: usize,
}

fn lock(queues: &Mutex<Queues>) -> MutexGuard<'_, Queues> {
    thread::lock(queues)
}

/// The threads a pool sized to the machine runs: one fewer than its cores,
/// at least one and at most eight; none where threads cannot be spawned.
fn machine_threads() -> usize {
    if cfg!(all(
        target_arch = "wasm32",
        target_os = "unknown",
        not(target_feature = "atomics")
    )) {
        return 0;
    }
    thread::parallelism().saturating_sub(1).clamp(1, 8)
}

fn pool() -> &'static Pool {
    POOL.get_or_init(|| {
        let wanted = match THREADS.load(Ordering::Relaxed) {
            UNSET => machine_threads(),
            n => n,
        };
        let mut spawned = 0;
        for i in 0..wanted {
            let ok = thread::spawn(format!("viso-work-{i}"), work).is_ok();
            if !ok {
                break;
            }
            spawned += 1;
        }
        Pool {
            queues: Mutex::new(Queues::default()),
            ready: Condvar::new(),
            threads: spawned,
        }
    })
}

/// A worker thread's loop: take the next job and run it at its lane's
/// urgency, forever. The urgency is set only when it changes.
fn work() {
    let pool = pool();
    let mut running = None;
    loop {
        let (job, lane) = {
            let mut queues = lock(&pool.queues);
            loop {
                if let Some(next) = queues.pop() {
                    break next;
                }
                queues = pool.ready.wait(queues).unwrap_or_else(|e| e.into_inner());
            }
        };
        if running != Some(lane) {
            thread::set_urgency(lane.urgency());
            running = Some(lane);
        }
        job();
    }
}

/// Sizing the pool at `threads` worker threads, `0` running every job on the
/// loop thread. Only a call before the pool's first job counts; later calls
/// change nothing.
pub fn configure(threads: usize) {
    if POOL.get().is_none() {
        THREADS.store(threads, Ordering::Relaxed);
    }
    viso_render::fork::install(&RenderFork);
}

/// The pool as the renderer forks its frame work onto it.
struct RenderFork;

impl viso_render::fork::Fork for RenderFork {
    fn parallel(&self) -> bool {
        threads() > 0
    }

    fn join(&self, jobs: &mut [&mut (dyn FnMut() + Send)]) {
        scope(|s| {
            for job in jobs.iter_mut() {
                s.spawn(job);
            }
        });
    }
}

/// The worker threads the pool runs; `0` when jobs run inline.
pub fn threads() -> usize {
    pool().threads
}

/// Run `job` on a worker thread in the interactive lane, or queue it for
/// [`run_inline`] where there is none.
pub fn submit(job: impl FnOnce() + Send + 'static) {
    submit_in(Lane::Interactive, job);
}

/// Run `job` on a worker thread in `lane`, or queue it for [`run_inline`]
/// where there is none.
pub fn submit_in(lane: Lane, job: impl FnOnce() + Send + 'static) {
    let pool = pool();
    {
        let mut queues = lock(&pool.queues);
        match lane {
            Lane::Interactive => queues.interactive.push_back(Box::new(job)),
            Lane::Background => queues.background.push_back(Box::new(job)),
        }
    }
    if pool.threads > 0 {
        pool.ready.notify_one();
    }
}

/// Drops the interactive and background jobs no worker has taken yet: a run
/// that ended wants none of their results. A job a worker runs runs on,
/// and scope jobs stay, their scope waiting on them.
pub(crate) fn discard_queued() {
    let Some(pool) = POOL.get() else {
        return;
    };
    let dropped = {
        let mut queues = lock(&pool.queues);
        (
            std::mem::take(&mut queues.interactive),
            std::mem::take(&mut queues.background),
        )
    };
    // The jobs' captures are dropped outside the lock.
    drop(dropped);
}

/// Whether jobs wait for the loop thread to run them: a pool with no threads
/// holding work.
pub fn inline_pending() -> bool {
    POOL.get()
        .is_some_and(|pool| pool.threads == 0 && !lock(&pool.queues).is_empty())
}

/// With no worker threads, run queued jobs on this thread until `slice` is
/// spent — at least one, so a backlog always drains — and say whether any
/// remain. A pool with threads runs its own; this is then a no-op.
pub fn run_inline(slice: Duration) -> bool {
    let Some(pool) = POOL.get().filter(|pool| pool.threads == 0) else {
        return false;
    };
    let start = viso_runtime::Instant::now();
    loop {
        let Some((job, _)) = lock(&pool.queues).pop() else {
            return false;
        };
        job();
        if start.elapsed() >= slice {
            return !lock(&pool.queues).is_empty();
        }
    }
}

/// Run `job` on the pool in the interactive lane and hand back its value
/// as a future.
///
/// ```ignore
/// cx.spawn_with(move |acx| async move {
///     let tiles = viso::ui::work::run(move || decode(bytes)).await;
///     acx.update(move |cx| show(cx, tiles));
/// });
/// ```
pub fn run<T: Send + 'static>(job: impl FnOnce() -> T + Send + 'static) -> Work<T> {
    run_in(Lane::Interactive, job)
}

/// Run `job` on the pool in `lane` and hand back its value as a future.
pub fn run_in<T: Send + 'static>(lane: Lane, job: impl FnOnce() -> T + Send + 'static) -> Work<T> {
    let slot = Arc::new(Slot {
        state: Mutex::new(SlotState::Waiting(None)),
        cancelled: AtomicBool::new(false),
    });
    let held = Arc::clone(&slot);
    submit_in(lane, move || {
        if held.cancelled.load(Ordering::Acquire) {
            return;
        }
        let value = catch_unwind(AssertUnwindSafe(job));
        let waker = {
            let mut state = thread::lock(&held.state);
            match std::mem::replace(&mut *state, SlotState::Done(value)) {
                SlotState::Waiting(waker) => waker,
                _ => None,
            }
        };
        if let Some(waker) = waker {
            waker.wake();
        }
    });
    Work { slot }
}

enum SlotState<T> {
    /// Not run yet; the waker of the task awaiting it, once polled.
    Waiting(Option<Waker>),
    /// Ran: its value, or the panic it raised.
    Done(std::thread::Result<T>),
    /// Handed to the awaiting task.
    Taken,
}

struct Slot<T> {
    state: Mutex<SlotState<T>>,
    /// Set when the [`Work`] is dropped unfinished: a job not started yet is
    /// skipped.
    cancelled: AtomicBool,
}

/// The value of a job [`run`] queued on the pool, as a future.
///
/// Dropping it before the job starts cancels the job. A job that panicked
/// raises its panic again where it is awaited.
#[must_use = "a dropped Work cancels its job"]
pub struct Work<T> {
    slot: Arc<Slot<T>>,
}

impl<T> Future for Work<T> {
    type Output = T;

    fn poll(self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<T> {
        let mut state = thread::lock(&self.slot.state);
        match std::mem::replace(&mut *state, SlotState::Taken) {
            SlotState::Done(Ok(value)) => Poll::Ready(value),
            SlotState::Done(Err(panic)) => {
                drop(state);
                resume_unwind(panic)
            }
            SlotState::Waiting(waker) => {
                let waker = match waker {
                    Some(waker) if waker.will_wake(cx.waker()) => waker,
                    _ => cx.waker().clone(),
                };
                *state = SlotState::Waiting(Some(waker));
                Poll::Pending
            }
            SlotState::Taken => panic!("a Work polled after it finished"),
        }
    }
}

impl<T> Drop for Work<T> {
    fn drop(&mut self) {
        self.slot.cancelled.store(true, Ordering::Release);
    }
}

/// Fork jobs over data borrowed from the caller and join them all before
/// returning `f`'s value.
///
/// Jobs [`Scope::spawn`] queues are taken before any lane's, and the calling
/// thread runs them too while it waits, so a pool with no threads runs them
/// all here, and a scope opened inside a job (nested) cannot deadlock. A
/// job's panic is raised again here once every job has finished.
///
/// ```ignore
/// let mut rows = vec![Row::default(); 4096];
/// viso::ui::work::scope(|s| {
///     for chunk in rows.chunks_mut(512) {
///         s.spawn(move || chunk.iter_mut().for_each(Row::shape));
///     }
/// });
/// ```
pub fn scope<'env, R>(f: impl for<'scope> FnOnce(&'scope Scope<'scope, 'env>) -> R) -> R {
    let scope = Scope {
        joint: Arc::new(Joint::default()),
        _scope: PhantomData,
        _env: PhantomData,
    };
    let value = {
        // Joins on unwind too: no job may outlive the borrows it holds.
        let join = JoinOnDrop(&scope.joint);
        let value = f(&scope);
        drop(join);
        value
    };
    if let Some(panic) = thread::lock(&scope.joint.panic).take() {
        resume_unwind(panic);
    }
    value
}

/// Where [`scope`]'s jobs are queued from: `'scope` is the borrow of the
/// scope itself, `'env` that of the data its jobs borrow.
pub struct Scope<'scope, 'env: 'scope> {
    joint: Arc<Joint>,
    _scope: PhantomData<&'scope mut &'scope ()>,
    _env: PhantomData<&'env mut &'env ()>,
}

/// What a scope's jobs report to it.
#[derive(Default)]
struct Joint {
    /// Jobs queued or running.
    pending: AtomicUsize,
    /// The first panic a job raised.
    panic: Mutex<Option<Box<dyn Any + Send>>>,
    /// Paired with `done`, waited on while the queue holds no scope job.
    gate: Mutex<()>,
    done: Condvar,
}

impl<'scope> Scope<'scope, '_> {
    /// Queue `job` to run before the scope returns.
    pub fn spawn(&'scope self, job: impl FnOnce() + Send + 'scope) {
        let joint = Arc::clone(&self.joint);
        joint.pending.fetch_add(1, Ordering::AcqRel);
        let run = move || {
            if let Err(panic) = catch_unwind(AssertUnwindSafe(job)) {
                thread::lock(&joint.panic).get_or_insert(panic);
            }
            if joint.pending.fetch_sub(1, Ordering::AcqRel) == 1 {
                let _gate = thread::lock(&joint.gate);
                joint.done.notify_all();
            }
        };
        let job: Box<dyn FnOnce() + Send + 'scope> = Box::new(run);
        // SAFETY: the scope does not return, nor unwind past its frame,
        // before `pending` falls to zero (`JoinOnDrop`), which happens only
        // after this job has run; nothing it borrows for `'scope` is freed
        // while it can run. Only the lifetime changes, not the layout.
        let job: Job =
            unsafe { std::mem::transmute::<Box<dyn FnOnce() + Send + 'scope>, Job>(job) };
        let pool = pool();
        lock(&pool.queues).scoped.push_back(job);
        if pool.threads > 0 {
            pool.ready.notify_one();
        }
    }
}

/// Waits out a scope's jobs when dropped, running queued scope jobs
/// meanwhile.
struct JoinOnDrop<'a>(&'a Joint);

impl Drop for JoinOnDrop<'_> {
    fn drop(&mut self) {
        let joint = self.0;
        let pool = pool();
        while joint.pending.load(Ordering::Acquire) > 0 {
            let job = lock(&pool.queues).scoped.pop_front();
            if let Some(job) = job {
                job();
                continue;
            }
            // The rest run on workers. The page's thread may not wait, so a
            // web build spins.
            if cfg!(target_arch = "wasm32") {
                std::hint::spin_loop();
                continue;
            }
            let gate = thread::lock(&joint.gate);
            if joint.pending.load(Ordering::Acquire) > 0 {
                let _ = joint
                    .done
                    .wait_timeout(gate, Duration::from_millis(1))
                    .unwrap_or_else(|e| e.into_inner());
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::AtomicU32;
    use std::task::Wake;

    struct Flag(AtomicBool);

    impl Wake for Flag {
        fn wake(self: Arc<Self>) {
            self.0.store(true, Ordering::SeqCst);
        }
    }

    /// Drive `pending` until `done` holds, running inline jobs meanwhile.
    fn until(mut done: impl FnMut() -> bool) {
        let start = std::time::Instant::now();
        while !done() {
            assert!(start.elapsed() < Duration::from_secs(10), "timed out");
            run_inline(Duration::MAX);
            std::thread::yield_now();
        }
    }

    #[test]
    fn jobs_run_once_each() {
        let done = Arc::new(AtomicU32::new(0));
        for i in 0..64 {
            let done = Arc::clone(&done);
            let lane = if i % 2 == 0 {
                Lane::Interactive
            } else {
                Lane::Background
            };
            submit_in(lane, move || {
                done.fetch_add(1, Ordering::SeqCst);
            });
        }
        until(|| done.load(Ordering::SeqCst) == 64);
        assert!(!inline_pending());
    }

    #[test]
    fn interactive_jobs_are_taken_before_background_ones() {
        let mut queues = Queues::default();
        let order = Arc::new(Mutex::new(Vec::new()));
        for (lane, tag) in [
            (Lane::Background, 1),
            (Lane::Interactive, 2),
            (Lane::Background, 3),
            (Lane::Interactive, 4),
        ] {
            let order = Arc::clone(&order);
            let job: Job = Box::new(move || order.lock().unwrap().push(tag));
            match lane {
                Lane::Interactive => queues.interactive.push_back(job),
                Lane::Background => queues.background.push_back(job),
            }
        }
        queues.scoped.push_back(Box::new({
            let order = Arc::clone(&order);
            move || order.lock().unwrap().push(0)
        }));
        let mut lanes = Vec::new();
        while let Some((job, lane)) = queues.pop() {
            job();
            lanes.push(lane);
        }
        assert_eq!(*order.lock().unwrap(), [0, 2, 4, 1, 3]);
        assert_eq!(
            lanes,
            [
                Lane::Interactive,
                Lane::Interactive,
                Lane::Interactive,
                Lane::Background,
                Lane::Background
            ]
        );
    }

    #[test]
    fn a_work_hands_its_value_to_the_task_awaiting_it() {
        let flag = Arc::new(Flag(AtomicBool::new(false)));
        let waker = Waker::from(Arc::clone(&flag));
        let mut work = std::pin::pin!(run(|| 6 * 7));
        let mut cx = Context::from_waker(&waker);
        let mut value = None;
        until(|| {
            if let Poll::Ready(v) = work.as_mut().poll(&mut cx) {
                value = Some(v);
            }
            value.is_some()
        });
        assert_eq!(value, Some(42));
    }

    #[test]
    fn a_dropped_work_skips_its_job() {
        let ran = Arc::new(AtomicBool::new(false));
        // Hold every worker so the job cannot start before the drop.
        let gate = Arc::new((Mutex::new(false), Condvar::new()));
        let held = threads();
        for _ in 0..held {
            let gate = Arc::clone(&gate);
            submit(move || {
                let (open, cv) = &*gate;
                let mut open = open.lock().unwrap();
                while !*open {
                    open = cv.wait(open).unwrap();
                }
            });
        }
        let seen = Arc::clone(&ran);
        drop(run(move || seen.store(true, Ordering::SeqCst)));
        let after = Arc::new(AtomicBool::new(false));
        let mark = Arc::clone(&after);
        submit(move || mark.store(true, Ordering::SeqCst));
        {
            let (open, cv) = &*gate;
            *open.lock().unwrap() = true;
            cv.notify_all();
        }
        until(|| after.load(Ordering::SeqCst));
        assert!(!ran.load(Ordering::SeqCst), "the dropped work never ran");
    }

    #[test]
    fn a_scope_joins_jobs_over_borrowed_data() {
        let mut rows = vec![0u32; 1000];
        let total = AtomicU32::new(0);
        scope(|s| {
            for (i, chunk) in rows.chunks_mut(100).enumerate() {
                let total = &total;
                s.spawn(move || {
                    for row in chunk.iter_mut() {
                        *row = i as u32;
                    }
                    total.fetch_add(chunk.len() as u32, Ordering::SeqCst);
                });
            }
        });
        assert_eq!(total.load(Ordering::SeqCst), 1000);
        assert!(
            rows.chunks(100)
                .enumerate()
                .all(|(i, c)| c.iter().all(|&r| r == i as u32))
        );
    }

    #[test]
    fn a_scope_nested_in_a_scope_job_finishes() {
        let sum = AtomicU32::new(0);
        scope(|s| {
            for _ in 0..8 {
                let sum = &sum;
                s.spawn(move || {
                    scope(|inner| {
                        for _ in 0..8 {
                            inner.spawn(move || {
                                sum.fetch_add(1, Ordering::SeqCst);
                            });
                        }
                    });
                });
            }
        });
        assert_eq!(sum.load(Ordering::SeqCst), 64);
    }

    #[test]
    fn a_scope_job_panic_is_raised_after_every_job_ran() {
        let ran = AtomicU32::new(0);
        let raised = catch_unwind(AssertUnwindSafe(|| {
            scope(|s| {
                s.spawn(|| panic!("a job fails"));
                for _ in 0..4 {
                    let ran = &ran;
                    s.spawn(move || {
                        ran.fetch_add(1, Ordering::SeqCst);
                    });
                }
            });
        }));
        assert!(raised.is_err());
        assert_eq!(ran.load(Ordering::SeqCst), 4);
    }
}
