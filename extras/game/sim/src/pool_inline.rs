//! The worker pool where there are no threads (a Web build without shared
//! memory, a build without `std`): every batch runs on the calling thread,
//! its jobs one after another after `beside`. A batch's jobs touch disjoint
//! data, so the result is the threaded pool's, bit for bit.

/// The pool worker the calling thread is: always the caller, 0.
pub(crate) fn worker_index() -> u32 {
    0
}

/// A pool of no workers besides the caller.
#[derive(Debug)]
pub(crate) struct Pool;

/// What holds a threaded pool's workers awake; nothing here.
pub(crate) struct Awake;

impl Pool {
    /// A pool of the caller alone, whatever `workers` asks for.
    pub(crate) fn new(workers: usize) -> Pool {
        let _ = workers;
        Pool
    }

    /// Its threads: the caller's.
    pub(crate) fn threads(&self) -> usize {
        1
    }

    pub(crate) fn awake(&self) -> Awake {
        Awake
    }

    pub(crate) fn hold(&self) {}

    pub(crate) fn release(&self) {}

    /// Runs `beside`, then each job, on the calling thread; returns what
    /// `beside` returned.
    pub(crate) fn run_beside<F: FnMut() + Send, R>(
        &self,
        jobs: &mut [Option<F>],
        beside: impl FnOnce() -> R,
    ) -> R {
        let out = beside();
        for job in jobs.iter_mut().flatten() {
            job();
        }
        out
    }
}
