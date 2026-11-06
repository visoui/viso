//! A persistent pool of worker threads a phase's Rust systems run on: the
//! threads start once and wait between batches, so a batch costs a wake,
//! not a thread spawn. While a phase holds the pool [`awake`](Pool::awake),
//! an idle worker spins briefly so the phase's next batch finds it running;
//! otherwise, between ticks, it sleeps at once.

use std::panic::{self, AssertUnwindSafe};
use std::sync::atomic::{AtomicBool, AtomicU64, AtomicUsize, Ordering};
use std::sync::{Arc, Condvar, Mutex};
use std::thread::JoinHandle;
use std::time::{Duration, Instant};
use std::vec::Vec;

/// How long an idle worker spins while the pool is held awake: by the
/// clock, as a poll's cost differs by an order of magnitude between cores.
const SPIN: Duration = Duration::from_micros(50);

/// How long the caller spins for the last jobs of its batch before it
/// sleeps: they are running, so they usually finish first.
const JOIN_SPIN: Duration = Duration::from_micros(50);

/// The polls between two reads of the clock while spinning.
const POLLS: u32 = 64;

/// Spins until `ready` or `limit` passed; whether it became ready.
fn spin_until(limit: Duration, mut ready: impl FnMut() -> bool) -> bool {
    let start = Instant::now();
    loop {
        for _ in 0..POLLS {
            if ready() {
                return true;
            }
            core::hint::spin_loop();
        }
        if start.elapsed() >= limit {
            return false;
        }
    }
}

std::thread_local! {
    /// The pool worker this thread is, from 1; 0 on any other thread.
    static WORKER: core::cell::Cell<u32> = const { core::cell::Cell::new(0) };
}

/// The pool worker the calling thread is, from 1; 0 if it is none.
pub(crate) fn worker_index() -> u32 {
    WORKER.get()
}

/// A job with its borrow erased: valid until the batch posting it returns.
#[derive(Clone, Copy)]
struct Job(*mut (dyn FnMut() + Send));

// SAFETY: a job is a `Send` closure; the pointer is dereferenced by one
// thread at a time (whoever claims its index) and only while `run`, which
// owns the borrow, waits for it.
unsafe impl Send for Job {}

/// The posted batch.
struct Batch {
    jobs: Vec<Job>,
    /// The next unclaimed job.
    next: usize,
}

struct Shared {
    batch: Mutex<Batch>,
    /// The jobs of the batch not yet finished.
    left: AtomicUsize,
    /// Bumped by each post; a worker runs a batch once.
    posted: AtomicU64,
    /// A job of the batch panicked.
    panicked: AtomicBool,
    quit: AtomicBool,
    /// The holds keeping idle workers spinning.
    awake: AtomicUsize,
    /// Workers asleep, or about to be: a post wakes them only if any is.
    sleeping: AtomicUsize,
    /// Wakes sleeping workers.
    wake: Condvar,
    sleep: Mutex<()>,
    /// The caller sleeps on it for the last jobs.
    joining: AtomicBool,
    done: Condvar,
    done_lock: Mutex<()>,
}

impl Shared {
    /// Claims and runs jobs of the posted batch until none is left.
    fn work(&self) {
        loop {
            let claimed = {
                let mut batch = self.batch.lock().expect("the pool's batch");
                let job = batch.jobs.get(batch.next).copied();
                batch.next += 1;
                job
            };
            let Some(Job(job)) = claimed else {
                return;
            };
            // SAFETY: the job was claimed by this thread alone, and the
            // posting `run` does not return before `left` reaches zero, so
            // the closure and what it borrows are alive.
            let job = unsafe { &mut *job };
            if panic::catch_unwind(AssertUnwindSafe(job)).is_err() {
                self.panicked.store(true, Ordering::Release);
            }
            if self.left.fetch_sub(1, Ordering::SeqCst) == 1 && self.joining.load(Ordering::SeqCst)
            {
                // Under the lock, so the caller is waiting or sees zero.
                let _done = self.done_lock.lock().expect("the pool's done lock");
                self.done.notify_one();
            }
        }
    }

    /// Waits for the batch's last jobs: spins briefly, then sleeps.
    fn join(&self) {
        if spin_until(JOIN_SPIN, || self.left.load(Ordering::Acquire) == 0) {
            return;
        }
        let mut done = self.done_lock.lock().expect("the pool's done lock");
        self.joining.store(true, Ordering::SeqCst);
        while self.left.load(Ordering::SeqCst) != 0 {
            done = self.done.wait(done).expect("the pool's done lock");
        }
        self.joining.store(false, Ordering::Relaxed);
    }
}

/// Worker threads that run batches of jobs, the caller taking part.
pub(crate) struct Pool {
    shared: Arc<Shared>,
    workers: Vec<JoinHandle<()>>,
}

impl core::fmt::Debug for Pool {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        f.debug_struct("Pool")
            .field("workers", &self.workers.len())
            .finish()
    }
}

/// Keeps a pool's idle workers spinning between batches while it lives.
pub(crate) struct Awake<'a>(&'a Shared);

impl Drop for Awake<'_> {
    fn drop(&mut self) {
        self.0.awake.fetch_sub(1, Ordering::Release);
    }
}

impl Pool {
    /// A pool of `workers` threads besides the caller's.
    pub(crate) fn new(workers: usize) -> Pool {
        let shared = Arc::new(Shared {
            batch: Mutex::new(Batch {
                jobs: Vec::new(),
                next: 0,
            }),
            left: AtomicUsize::new(0),
            posted: AtomicU64::new(0),
            panicked: AtomicBool::new(false),
            quit: AtomicBool::new(false),
            awake: AtomicUsize::new(0),
            sleeping: AtomicUsize::new(0),
            wake: Condvar::new(),
            sleep: Mutex::new(()),
            joining: AtomicBool::new(false),
            done: Condvar::new(),
            done_lock: Mutex::new(()),
        });
        let workers = (0..workers)
            .map(|k| {
                let shared = Arc::clone(&shared);
                std::thread::Builder::new()
                    .name(std::format!("viso-game-{k}"))
                    .spawn(move || {
                        WORKER.set(k as u32 + 1);
                        worker(&shared)
                    })
                    .expect("spawns a game worker thread")
            })
            .collect();
        Pool { shared, workers }
    }

    /// Its threads, the caller's among them.
    pub(crate) fn threads(&self) -> usize {
        self.workers.len() + 1
    }

    /// Holds the idle workers spinning between batches, as a phase's
    /// batches follow one another; they sleep once every hold is dropped.
    pub(crate) fn awake(&self) -> Awake<'_> {
        self.hold();
        Awake(&self.shared)
    }

    /// [`awake`](Self::awake) without a guard: until [`release`](Self::release).
    pub(crate) fn hold(&self) {
        self.shared.awake.fetch_add(1, Ordering::Relaxed);
    }

    pub(crate) fn release(&self) {
        self.shared.awake.fetch_sub(1, Ordering::Release);
    }

    /// Runs `beside` on the calling thread while the workers start on the
    /// jobs, then helps them finish; returns what `beside` returned once
    /// every job is done.
    ///
    /// # Panics
    ///
    /// A job panicked: once every job is done. A panic of `beside` waits
    /// for the jobs too before it unwinds.
    pub(crate) fn run_beside<F: FnMut() + Send, R>(
        &self,
        jobs: &mut [Option<F>],
        beside: impl FnOnce() -> R,
    ) -> R {
        let s = &*self.shared;
        let posted = {
            let mut batch = s.batch.lock().expect("the pool's batch");
            batch.jobs.clear();
            batch.next = 0;
            for job in jobs.iter_mut().flatten() {
                let job: &mut (dyn FnMut() + Send + '_) = job;
                // SAFETY: only the lifetime is erased; `Join` below waits
                // until every job finished, even on a panic, so the borrow
                // outlives each use.
                let job: *mut (dyn FnMut() + Send + 'static) =
                    unsafe { core::mem::transmute(job as *mut (dyn FnMut() + Send + '_)) };
                batch.jobs.push(Job(job));
            }
            s.left.store(batch.jobs.len(), Ordering::Release);
            s.posted.fetch_add(1, Ordering::SeqCst);
            batch.jobs.len()
        };
        // A worker counts itself sleeping before it checks `posted` again,
        // so either it sees this post or this sees it. Only as many wake as
        // there are jobs.
        let sleeping = s.sleeping.load(Ordering::SeqCst);
        if sleeping != 0 {
            let _sleep = s.sleep.lock().expect("the pool's sleep lock");
            for _ in 0..sleeping.min(posted) {
                s.wake.notify_one();
            }
        }
        let join = Join(s);
        let out = beside();
        drop(join);
        if s.panicked.swap(false, Ordering::AcqRel) {
            panic!("a game system thread panicked");
        }
        out
    }
}

/// Helps run the posted jobs and waits for them when dropped, as `beside`
/// returns or unwinds.
struct Join<'a>(&'a Shared);

impl Drop for Join<'_> {
    fn drop(&mut self) {
        self.0.work();
        self.0.join();
    }
}

fn worker(s: &Shared) {
    let mut seen = 0;
    loop {
        let mut spun = false;
        loop {
            if s.quit.load(Ordering::Acquire) {
                return;
            }
            if s.posted.load(Ordering::Acquire) != seen {
                break;
            }
            if !spun && s.awake.load(Ordering::Relaxed) != 0 {
                spun = true;
                let posted =
                    || s.posted.load(Ordering::Acquire) != seen || s.quit.load(Ordering::Relaxed);
                if spin_until(SPIN, posted) {
                    continue;
                }
            }
            let sleep = s.sleep.lock().expect("the pool's sleep lock");
            s.sleeping.fetch_add(1, Ordering::SeqCst);
            if s.posted.load(Ordering::SeqCst) == seen && !s.quit.load(Ordering::Acquire) {
                drop(s.wake.wait(sleep).expect("the pool's sleep lock"));
            }
            s.sleeping.fetch_sub(1, Ordering::Relaxed);
            spun = false;
        }
        seen = s.posted.load(Ordering::Acquire);
        s.work();
    }
}

impl Drop for Pool {
    fn drop(&mut self) {
        self.shared.quit.store(true, Ordering::SeqCst);
        {
            let _sleep = self.shared.sleep.lock().expect("the pool's sleep lock");
            self.shared.wake.notify_all();
        }
        for worker in self.workers.drain(..) {
            let _ = worker.join();
        }
    }
}

#[cfg(test)]
mod tests {
    use std::boxed::Box;

    use super::*;

    #[test]
    fn every_job_runs_once_per_batch() {
        let pool = Pool::new(3);
        assert_eq!(pool.threads(), 4);
        let mut sums = [0u64; 7];
        for round in 0..200u64 {
            let mut jobs: Vec<_> = sums
                .iter_mut()
                .enumerate()
                .map(|(i, sum)| Some(move || *sum += round * i as u64))
                .collect();
            pool.run_beside(&mut jobs, || ());
        }
        let total: u64 = (0..200).sum();
        for (i, sum) in sums.iter().enumerate() {
            assert_eq!(*sum, total * i as u64);
        }
    }

    /// The workers asleep, waiting up to a second for `n`.
    fn asleep(pool: &Pool, n: usize) -> usize {
        let start = std::time::Instant::now();
        loop {
            let asleep = pool.shared.sleeping.load(Ordering::SeqCst);
            if asleep == n || start.elapsed() > std::time::Duration::from_secs(1) {
                return asleep;
            }
            std::thread::yield_now();
        }
    }

    #[test]
    fn idle_workers_sleep_unless_held() {
        let pool = Pool::new(3);
        let mut jobs: Vec<_> = (0..6).map(|_| Some(|| ())).collect();
        pool.run_beside(&mut jobs, || ());
        assert_eq!(asleep(&pool, 3), 3);
        // Held, they spin a while, then sleep anyway.
        pool.hold();
        pool.run_beside(&mut jobs, || ());
        assert_eq!(asleep(&pool, 3), 3);
        pool.release();
        // A post wakes them.
        let mut ran = [false; 5];
        let mut jobs: Vec<_> = ran.iter_mut().map(|r| Some(move || *r = true)).collect();
        pool.run_beside(&mut jobs, || ());
        drop(jobs);
        assert_eq!(ran, [true; 5]);
    }

    #[test]
    fn beside_runs_on_the_caller_while_the_jobs_run() {
        let pool = Pool::new(2);
        let mut sums = [0u64; 4];
        let caller = std::thread::current().id();
        let mut jobs: Vec<_> = sums
            .iter_mut()
            .enumerate()
            .map(|(i, sum)| Some(move || *sum = i as u64 + 1))
            .collect();
        let on = pool.run_beside(&mut jobs, || std::thread::current().id());
        drop(jobs);
        assert_eq!(on, caller);
        assert_eq!(sums, [1, 2, 3, 4]);
    }

    #[test]
    fn a_panicking_job_panics_the_batch_after_the_others_finish() {
        let pool = Pool::new(2);
        let done = AtomicUsize::new(0);
        let result = panic::catch_unwind(AssertUnwindSafe(|| {
            let mut jobs: Vec<Option<Box<dyn FnMut() + Send>>> = (0..5)
                .map(|i| {
                    let done = &done;
                    Some(Box::new(move || {
                        assert_ne!(i, 2, "job 2 fails");
                        done.fetch_add(1, Ordering::Relaxed);
                    }) as Box<dyn FnMut() + Send>)
                })
                .collect();
            pool.run_beside(&mut jobs, || ());
        }));
        assert!(result.is_err());
        assert_eq!(done.load(Ordering::Relaxed), 4);
        // The pool keeps working.
        let mut ran = [false; 3];
        let mut jobs: Vec<_> = ran.iter_mut().map(|r| Some(move || *r = true)).collect();
        pool.run_beside(&mut jobs, || ());
        assert_eq!(ran, [true; 3]);
    }
}
