//! Threads that build a backend's standard pipelines while the render thread
//! goes on: device init asks for every one, and each build is a compile the
//! driver (or its compiler service) runs several of at once. A frame waits
//! only for the pipelines it draws with, building one itself when no worker
//! has begun it.

use std::sync::{Arc, Mutex, mpsc};

/// A pipeline built once, by a worker or by its first use, whichever comes
/// first; the other waits for it.
pub(crate) trait PipelineBuild: Send + Sync + 'static {
    /// Builds it, unless it is built already or its build was given up;
    /// waits for a build under way on another thread.
    fn build(&self);
}

/// The workers, each taking the builds in the order asked for.
pub(crate) struct PipelineWorkers<B: PipelineBuild> {
    builds: mpsc::Sender<Arc<B>>,
}

impl<B: PipelineBuild> PipelineWorkers<B> {
    /// At most this many builds run at once.
    const MAX: usize = 4;

    pub(crate) fn new(name: &str) -> Self {
        let workers = std::thread::available_parallelism().map_or(2, |n| n.get().min(Self::MAX));
        Self::with_threads(name, workers)
    }

    /// `workers` threads: one for builds that take a lock of their own, so
    /// no more of them would run at once.
    pub(crate) fn with_threads(name: &str, workers: usize) -> Self {
        let (builds, queue) = mpsc::channel::<Arc<B>>();
        let queue = Arc::new(Mutex::new(queue));
        for _ in 0..workers {
            let queue = Arc::clone(&queue);
            // A worker that does not start leaves its builds to their uses.
            let _ = std::thread::Builder::new()
                .name(name.to_owned())
                .spawn(move || {
                    loop {
                        let next = queue.lock().ok().and_then(|queue| queue.recv().ok());
                        let Some(build) = next else { return };
                        // A build nothing holds any more is not worth its
                        // compile.
                        if Arc::strong_count(&build) > 1 {
                            build.build();
                        }
                    }
                });
        }
        Self { builds }
    }

    /// Queues `build` for the next free worker.
    pub(crate) fn start(&self, build: &Arc<B>) {
        // With no worker running, its first use builds it.
        let _ = self.builds.send(Arc::clone(build));
    }
}
