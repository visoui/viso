//! The renderer's way onto the process's worker pool: the facade installs a
//! [`Fork`] once, and lowering hands it independent jobs over borrowed data
//! to run and join before it goes on. Without one, or on a pool with no
//! threads, the jobs run here in order, so results never depend on it.

use std::sync::OnceLock;

/// Runs a batch of jobs, possibly in parallel, and returns once every one
/// has finished.
pub trait Fork: Sync {
    /// Whether jobs can run anywhere but the calling thread.
    fn parallel(&self) -> bool;
    /// Run every job once and join them all.
    fn join(&self, jobs: &mut [&mut (dyn FnMut() + Send)]);
}

static FORK: OnceLock<&'static dyn Fork> = OnceLock::new();

/// Install the pool lowering forks onto. Only the first install counts.
pub fn install(fork: &'static dyn Fork) {
    let _ = FORK.set(fork);
}

/// Whether a fork would run jobs off the calling thread.
pub(crate) fn parallel() -> bool {
    FORK.get().is_some_and(|f| f.parallel())
}

/// Run `jobs` and join them, on the installed pool when there is one.
pub(crate) fn join(jobs: &mut [&mut (dyn FnMut() + Send)]) {
    match FORK.get() {
        Some(fork) if jobs.len() > 1 => fork.join(jobs),
        _ => jobs.iter_mut().for_each(|job| job()),
    }
}
