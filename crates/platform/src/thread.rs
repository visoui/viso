//! Threads beside the loop's: started, counted, scheduled by how urgent
//! their work is, and the locks they share with it taken.
//!
//! Native targets start an OS thread. A threaded web build (a shared-memory
//! module, its standard library built with atomics) starts a dedicated Web
//! Worker on the page's glue — the worker instantiates the module over the
//! page's memory and runs the job — and a web build without threads starts
//! none.
//!
//! The page's own thread may not block: a wait on it traps. [`lock`] never
//! waits there, spinning instead on a lock a worker holds, so a lock shared
//! with workers is taken with it on every thread.

use std::io;
use std::sync::{Mutex, MutexGuard};

/// A job a thread runs.
type Job = Box<dyn FnOnce() + Send + 'static>;

/// Starts `job` on a thread of its own named `name`.
///
/// # Errors
///
/// A target that starts no thread, or one that refused.
pub fn spawn(name: String, job: impl FnOnce() + Send + 'static) -> io::Result<()> {
    imp::spawn(name, Box::new(job))
}

/// The threads the machine runs at once: at least one.
pub fn parallelism() -> usize {
    imp::parallelism().max(1)
}

/// `mutex` locked, poisoned or not. On a threaded web build it never waits,
/// as the page's thread may not: it spins while another thread holds it.
pub fn lock<T: ?Sized>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    #[cfg(all(target_arch = "wasm32", target_feature = "atomics"))]
    loop {
        match mutex.try_lock() {
            Ok(guard) => return guard,
            Err(std::sync::TryLockError::Poisoned(poisoned)) => return poisoned.into_inner(),
            Err(std::sync::TryLockError::WouldBlock) => std::hint::spin_loop(),
        }
    }
    #[cfg(not(all(target_arch = "wasm32", target_feature = "atomics")))]
    mutex
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
}

/// How urgent the work a thread runs is, which the OS schedules it by: on
/// hybrid processors, background work goes to the efficiency cores.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Urgency {
    /// Work the user waits on: what is on screen now.
    Interactive,
    /// Work nobody waits on yet: prefetch, caches, upkeep.
    Background,
}

/// Run the calling thread at `urgency` from now on; `false` where the OS
/// offers no such control or refused it.
///
/// - Apple targets set the thread's QoS class: user-initiated or utility.
/// - Windows sets its priority (normal or below normal) and its power
///   throttling (EcoQoS for background work).
/// - Linux and Android set its nice value (0 or 10). Where raising it back
///   is not allowed (a process without the right to lower nice values), the
///   first call finds out with a one-step probe and every call is then a
///   no-op, so no thread is left stuck low.
/// - Other targets do nothing.
pub fn set_urgency(urgency: Urgency) -> bool {
    urgency::set(urgency)
}

#[cfg(any(target_os = "macos", target_os = "ios"))]
mod urgency {
    use super::Urgency;

    const QOS_CLASS_USER_INITIATED: u32 = 0x19;
    const QOS_CLASS_UTILITY: u32 = 0x11;

    unsafe extern "C" {
        fn pthread_set_qos_class_self_np(qos_class: u32, relative_priority: i32) -> i32;
    }

    pub(super) fn set(urgency: Urgency) -> bool {
        let class = match urgency {
            Urgency::Interactive => QOS_CLASS_USER_INITIATED,
            Urgency::Background => QOS_CLASS_UTILITY,
        };
        // SAFETY: the call takes two integers and acts on the calling thread
        // alone.
        unsafe { pthread_set_qos_class_self_np(class, 0) == 0 }
    }
}

#[cfg(target_os = "windows")]
mod urgency {
    use super::Urgency;
    use windows::Win32::System::Threading::{
        GetCurrentThread, SetThreadInformation, SetThreadPriority,
        THREAD_POWER_THROTTLING_CURRENT_VERSION, THREAD_POWER_THROTTLING_EXECUTION_SPEED,
        THREAD_POWER_THROTTLING_STATE, THREAD_PRIORITY_BELOW_NORMAL, THREAD_PRIORITY_NORMAL,
        ThreadPowerThrottling,
    };

    pub(super) fn set(urgency: Urgency) -> bool {
        let (priority, throttle) = match urgency {
            Urgency::Interactive => (THREAD_PRIORITY_NORMAL, 0),
            Urgency::Background => (
                THREAD_PRIORITY_BELOW_NORMAL,
                THREAD_POWER_THROTTLING_EXECUTION_SPEED,
            ),
        };
        let state = THREAD_POWER_THROTTLING_STATE {
            Version: THREAD_POWER_THROTTLING_CURRENT_VERSION,
            ControlMask: THREAD_POWER_THROTTLING_EXECUTION_SPEED,
            StateMask: throttle,
        };
        // SAFETY: the pseudo-handle names the calling thread and needs no
        // closing; `state` lives across the call and its size is the one
        // passed.
        unsafe {
            let thread = GetCurrentThread();
            let ranked = SetThreadPriority(thread, priority).is_ok();
            // Older systems know no power throttling; the priority stands.
            let _ = SetThreadInformation(
                thread,
                ThreadPowerThrottling,
                (&raw const state).cast(),
                size_of::<THREAD_POWER_THROTTLING_STATE>() as u32,
            );
            ranked
        }
    }
}

#[cfg(any(target_os = "linux", target_os = "android"))]
mod urgency {
    use std::sync::atomic::{AtomicU8, Ordering};

    use super::Urgency;

    const UNKNOWN: u8 = 0;
    const BOTH_WAYS: u8 = 1;
    const ONE_WAY: u8 = 2;

    /// Whether a thread's nice value may go back down once raised.
    static RESTORE: AtomicU8 = AtomicU8::new(UNKNOWN);

    fn nice(value: i32) -> bool {
        // SAFETY: `gettid` takes nothing; `setpriority` with `PRIO_PROCESS`
        // and a thread id acts on that thread alone.
        unsafe {
            let tid = libc::syscall(libc::SYS_gettid) as libc::id_t;
            libc::setpriority(libc::PRIO_PROCESS, tid, value) == 0
        }
    }

    fn restorable() -> bool {
        match RESTORE.load(Ordering::Relaxed) {
            BOTH_WAYS => true,
            ONE_WAY => false,
            _ => {
                // One step up and back: a thread that cannot come back is
                // left at nice 1, not 10.
                let both = nice(1) && nice(0);
                RESTORE.store(if both { BOTH_WAYS } else { ONE_WAY }, Ordering::Relaxed);
                both
            }
        }
    }

    pub(super) fn set(urgency: Urgency) -> bool {
        restorable()
            && nice(match urgency {
                Urgency::Interactive => 0,
                Urgency::Background => 10,
            })
    }
}

#[cfg(not(any(
    target_os = "macos",
    target_os = "ios",
    target_os = "windows",
    target_os = "linux",
    target_os = "android"
)))]
mod urgency {
    use super::Urgency;

    pub(super) fn set(_urgency: Urgency) -> bool {
        false
    }
}

#[cfg(not(all(target_arch = "wasm32", target_os = "unknown")))]
mod imp {
    use super::Job;

    pub(super) fn spawn(name: String, job: Job) -> std::io::Result<()> {
        std::thread::Builder::new().name(name).spawn(job).map(drop)
    }

    pub(super) fn parallelism() -> usize {
        std::thread::available_parallelism().map_or(1, std::num::NonZero::get)
    }
}

#[cfg(all(
    target_arch = "wasm32",
    target_os = "unknown",
    not(target_feature = "atomics")
))]
mod imp {
    use super::Job;

    pub(super) fn spawn(_name: String, _job: Job) -> std::io::Result<()> {
        Err(std::io::Error::new(
            std::io::ErrorKind::Unsupported,
            "a web build without threads starts none",
        ))
    }

    pub(super) fn parallelism() -> usize {
        super::web_parallelism()
    }
}

#[cfg(all(
    target_arch = "wasm32",
    target_os = "unknown",
    target_feature = "atomics"
))]
mod imp {
    use std::cell::RefCell;
    use std::io;

    use js_sys::Array;
    use wasm_bindgen::JsCast;
    use wasm_bindgen::prelude::{Closure, JsValue, wasm_bindgen};
    use web_sys::{MessageEvent, Worker, WorkerOptions, WorkerType};

    use super::Job;

    #[wasm_bindgen]
    extern "C" {
        /// The page's glue, which its threads part names on every thread.
        #[wasm_bindgen(thread_local_v2, js_name = visoGlue)]
        static GLUE: JsValue;
    }

    thread_local! {
        /// The workers this thread started, kept for the wakes they post.
        static WORKERS: RefCell<Vec<Worker>> = const { RefCell::new(Vec::new()) };
        static ON_MESSAGE: Closure<dyn FnMut(MessageEvent)> = Closure::new(|event: MessageEvent| {
            if event.data().as_string().as_deref() == Some(crate::backend::web::WAKE) {
                crate::backend::web::woken();
            }
        });
    }

    fn refused(error: &JsValue) -> io::Error {
        io::Error::other(format!("the worker did not start: {error:?}"))
    }

    pub(super) fn spawn(name: String, job: Job) -> io::Result<()> {
        let glue = GLUE.with(JsValue::as_string).ok_or_else(|| {
            io::Error::new(io::ErrorKind::Unsupported, "the page's glue names no URL")
        })?;
        let options = WorkerOptions::new();
        options.set_type(WorkerType::Module);
        options.set_name(&name);
        let worker = Worker::new_with_options(&glue, &options).map_err(|e| refused(&e))?;
        ON_MESSAGE.with(|on| worker.set_onmessage(Some(on.as_ref().unchecked_ref())));
        let job = Box::into_raw(Box::new(job));
        let message = Array::of4(
            &JsValue::from_str("viso-thread"),
            &wasm_bindgen::module(),
            &wasm_bindgen::memory(),
            &JsValue::from(job as usize as u32),
        );
        if let Err(error) = worker.post_message(&message) {
            // SAFETY: the box was leaked above and nothing else holds it.
            drop(unsafe { Box::from_raw(job) });
            worker.terminate();
            return Err(refused(&error));
        }
        WORKERS.with(|workers| workers.borrow_mut().push(worker));
        Ok(())
    }

    pub(super) fn parallelism() -> usize {
        super::web_parallelism()
    }

    /// A worker's entry, which the glue's threads part calls once the
    /// module runs on it: the job [`spawn`] posted.
    #[wasm_bindgen]
    pub fn __viso_thread(job: u32) {
        // SAFETY: `job` is the box `spawn` leaked and posted to this worker
        // alone, and the worker calls this once.
        let job = unsafe { Box::from_raw(job as usize as *mut Job) };
        job();
    }
}

/// `navigator.hardwareConcurrency`, on the page or in a worker.
#[cfg(all(target_arch = "wasm32", target_os = "unknown"))]
fn web_parallelism() -> usize {
    let navigator = js_sys::Reflect::get(&js_sys::global(), &"navigator".into());
    navigator
        .and_then(|n| js_sys::Reflect::get(&n, &"hardwareConcurrency".into()))
        .ok()
        .and_then(|n| n.as_f64())
        .map_or(1, |n| n as usize)
}

/// The instructions the calling thread has retired so far, as the CPU
/// counts them: work, not time, so a CI gate holds it within a small band
/// on one machine. `None` where the OS gives no per-thread count (Windows,
/// the web) or denies it (Linux under a strict `perf_event_paranoid`, a
/// container without the PMU).
///
/// - macOS and iOS read the thread's fixed counters (`thread_selfcounts`).
/// - Linux and Android open a user-space instruction counter on the thread
///   (`perf_event_open`) the first time it asks, then read it.
pub fn instructions() -> Option<u64> {
    counted::instructions()
}

#[cfg(any(target_os = "macos", target_os = "ios"))]
mod counted {
    unsafe extern "C" {
        /// libsystem_kernel: the calling thread's counters of `kind`; kind
        /// 1 is instructions then cycles.
        fn thread_selfcounts(kind: i32, buf: *mut u64, size: usize) -> i32;
    }

    pub(super) fn instructions() -> Option<u64> {
        let mut counts = [0u64; 2];
        // SAFETY: `counts` has room for the two counters kind 1 writes.
        let failed = unsafe { thread_selfcounts(1, counts.as_mut_ptr(), size_of_val(&counts)) };
        (failed == 0 && counts[0] != 0).then_some(counts[0])
    }
}

#[cfg(any(target_os = "linux", target_os = "android"))]
mod counted {
    use std::cell::Cell;

    /// `perf_event_attr` as of its first version (64 bytes), which every
    /// kernel takes.
    #[repr(C)]
    struct Attr {
        kind: u32,
        size: u32,
        config: u64,
        sample_period: u64,
        sample_type: u64,
        read_format: u64,
        flags: u64,
        wakeup_events: u32,
        bp_type: u32,
        config1: u64,
    }

    const PERF_TYPE_HARDWARE: u32 = 0;
    const PERF_COUNT_HW_INSTRUCTIONS: u64 = 1;
    const EXCLUDE_KERNEL: u64 = 1 << 5;
    const EXCLUDE_HV: u64 = 1 << 6;
    const PERF_FLAG_FD_CLOEXEC: libc::c_ulong = 1 << 3;

    thread_local! {
        /// The thread's counter: -2 before it is opened, -1 when it cannot be.
        static COUNTER: Cell<i32> = const { Cell::new(-2) };
    }

    #[allow(
        clippy::useless_conversion,
        reason = "`c_long` is 32 bits on 32-bit targets"
    )]
    fn open() -> i32 {
        let attr = Attr {
            kind: PERF_TYPE_HARDWARE,
            size: size_of::<Attr>() as u32,
            config: PERF_COUNT_HW_INSTRUCTIONS,
            sample_period: 0,
            sample_type: 0,
            read_format: 0,
            flags: EXCLUDE_KERNEL | EXCLUDE_HV,
            wakeup_events: 0,
            bp_type: 0,
            config1: 0,
        };
        // SAFETY: `attr` is a valid first-version attribute block for the
        // call; pid 0 and cpu -1 count the calling thread on any CPU.
        let fd = unsafe {
            libc::syscall(
                libc::SYS_perf_event_open,
                &raw const attr,
                0 as libc::pid_t,
                -1 as libc::c_int,
                -1 as libc::c_int,
                PERF_FLAG_FD_CLOEXEC,
            )
        };
        i32::try_from(fd).unwrap_or(-1).max(-1)
    }

    pub(super) fn instructions() -> Option<u64> {
        COUNTER.with(|counter| {
            if counter.get() == -2 {
                counter.set(open());
            }
            let fd = counter.get();
            if fd < 0 {
                return None;
            }
            let mut count = 0u64;
            // SAFETY: reads the counter's 8-byte value into `count`.
            let n = unsafe { libc::read(fd, (&raw mut count).cast(), 8) };
            (n == 8).then_some(count)
        })
    }
}

#[cfg(not(any(
    target_os = "macos",
    target_os = "ios",
    target_os = "linux",
    target_os = "android"
)))]
mod counted {
    pub(super) fn instructions() -> Option<u64> {
        None
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::Arc;
    use std::sync::mpsc;

    #[cfg(any(target_os = "macos", target_os = "linux"))]
    #[test]
    fn a_thread_counts_the_instructions_it_retires() {
        // Linux counts where perf events are open to the process: not in
        // every container.
        let Some(before) = instructions() else {
            #[cfg(target_os = "macos")]
            panic!("macOS counts a thread's instructions");
            #[cfg(target_os = "linux")]
            return;
        };
        let mut x = 0u64;
        for i in 0..1_000_000u64 {
            x = std::hint::black_box(x.wrapping_add(i));
        }
        let after = instructions().unwrap();
        assert!(after - before >= 1_000_000, "{before} → {after}");
        let other = std::thread::spawn(instructions).join().unwrap().unwrap();
        assert!(other < after - before, "another thread counts its own");
    }

    #[test]
    fn a_thread_runs_its_job_and_a_lock_outlives_a_poisoning() {
        let (done, ran) = mpsc::channel();
        spawn("viso-test".to_owned(), move || {
            let _ = done.send(std::thread::current().name().map(str::to_owned));
        })
        .unwrap();
        assert_eq!(ran.recv().unwrap().as_deref(), Some("viso-test"));
        assert!(parallelism() >= 1);

        let shared = Arc::new(Mutex::new(1));
        let poisoner = Arc::clone(&shared);
        let _ = std::thread::spawn(move || {
            let _guard = poisoner.lock().unwrap();
            panic!("poisons");
        })
        .join();
        *lock(&shared) += 1;
        assert_eq!(*lock(&shared), 2);
    }

    #[test]
    fn a_thread_goes_to_the_background_and_comes_back() {
        let (done, ran) = mpsc::channel();
        spawn("viso-urgency".to_owned(), move || {
            let down = set_urgency(Urgency::Background);
            let up = set_urgency(Urgency::Interactive);
            let _ = done.send((down, up));
        })
        .unwrap();
        let (down, up) = ran.recv().unwrap();
        // Where the OS takes it one way it takes it the other.
        assert_eq!(down, up);
        if cfg!(any(
            target_os = "macos",
            target_os = "ios",
            target_os = "windows"
        )) {
            assert!(down);
        }
    }
}
