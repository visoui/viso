//! A request to terminate from outside the app — SIGINT (Ctrl-C), SIGTERM
//! and SIGHUP on Unix; the console's Ctrl-C, Ctrl-Break, close, logoff and
//! shutdown on Windows — taken as the app's own quit: the loop is woken, the
//! run ends as when its last window closes (what the views persisted made
//! durable, devices and threads dropped), and only then does the process end
//! the way the request would have ended it.
//!
//! A second request ends the process at once, unless it comes within
//! [`GRACE`] of the first: a terminal's Ctrl-C reaches the whole process
//! group, so a launcher that forwards its own interrupt as SIGTERM delivers
//! two for one keypress.
//!
//! A disposition the app was started with set to ignore (`nohup`, a
//! background job) stays ignored. Mobile and the web have no such request:
//! [`watch`] does nothing there.

use std::sync::Mutex;
use std::sync::atomic::{AtomicI32, Ordering};
use std::time::Duration;

use crate::LoopWaker;

/// How soon after the first a second request still counts as the same one.
pub const GRACE: Duration = Duration::from_millis(250);

/// The first request's signal (Unix) or control event + 1 (Windows); 0
/// while none came.
static REQUESTED: AtomicI32 = AtomicI32::new(0);

/// Who to wake when a request comes: the current run's loop.
static WAKER: Mutex<Option<LoopWaker>> = Mutex::new(None);

/// Whether a request to terminate came: the loop ends its run.
#[inline]
pub fn requested() -> bool {
    REQUESTED.load(Ordering::Relaxed) != 0
}

#[cfg_attr(
    not(any(windows, all(unix, not(any(target_os = "android", target_os = "ios"))))),
    allow(dead_code)
)]
fn wake() {
    if let Ok(waker) = WAKER.lock()
        && let Some(waker) = waker.as_ref()
    {
        waker.wake();
    }
}

/// Take requests to terminate as quits of this run, waking `waker`'s loop
/// for one. Installed once per process; a later run only replaces the waker.
pub fn watch(waker: LoopWaker) {
    if let Ok(mut slot) = WAKER.lock() {
        *slot = Some(waker);
    }
    imp::install();
}

/// The run ended: if a request ended it, end the process as the request
/// would have — by the same signal on Unix, so the parent sees how it ended.
pub fn finish() {
    if let Ok(mut slot) = WAKER.lock() {
        *slot = None;
    }
    let code = REQUESTED.load(Ordering::Relaxed);
    if code != 0 {
        imp::end(code);
    }
}

#[cfg(all(unix, not(any(target_os = "android", target_os = "ios"))))]
mod imp {
    use std::sync::Once;
    use std::sync::atomic::{AtomicI32, Ordering};
    use std::time::Instant;

    use super::{GRACE, REQUESTED};

    const SIGNALS: [libc::c_int; 3] = [libc::SIGINT, libc::SIGTERM, libc::SIGHUP];

    /// The pipe's write end, which the handler hands each signal to.
    static PIPE: AtomicI32 = AtomicI32::new(-1);

    #[cfg(any(target_os = "linux", target_os = "android"))]
    unsafe fn errno() -> *mut libc::c_int {
        // SAFETY: the calling thread's errno cell.
        unsafe { libc::__errno_location() }
    }
    #[cfg(any(target_os = "macos", target_os = "freebsd", target_os = "dragonfly"))]
    unsafe fn errno() -> *mut libc::c_int {
        // SAFETY: the calling thread's errno cell.
        unsafe { libc::__error() }
    }
    #[cfg(any(target_os = "openbsd", target_os = "netbsd"))]
    unsafe fn errno() -> *mut libc::c_int {
        // SAFETY: the calling thread's errno cell.
        unsafe { libc::__errno() }
    }

    /// Async-signal-safe: an atomic and a `write`, errno kept for the
    /// interrupted code.
    extern "C" fn on_signal(signal: libc::c_int) {
        let _ = REQUESTED.compare_exchange(0, signal, Ordering::Relaxed, Ordering::Relaxed);
        let fd = PIPE.load(Ordering::Relaxed);
        if fd >= 0 {
            let byte = signal as u8;
            // SAFETY: `write` and the errno cell are async-signal-safe; the
            // byte outlives the call.
            unsafe {
                let saved = *errno();
                libc::write(fd, (&raw const byte).cast(), 1);
                *errno() = saved;
            }
        }
    }

    pub(super) fn install() {
        static ONCE: Once = Once::new();
        ONCE.call_once(|| {
            let mut fds = [0 as libc::c_int; 2];
            // SAFETY: `fds` has room for the two descriptors `pipe` writes.
            if unsafe { libc::pipe(fds.as_mut_ptr()) } != 0 {
                return;
            }
            // SAFETY: plain calls on the two descriptors just made; the
            // write end never blocks the handler, neither leaks into a child.
            unsafe {
                for fd in fds {
                    libc::fcntl(fd, libc::F_SETFD, libc::FD_CLOEXEC);
                }
                let flags = libc::fcntl(fds[1], libc::F_GETFL);
                libc::fcntl(fds[1], libc::F_SETFL, flags | libc::O_NONBLOCK);
            }
            PIPE.store(fds[1], Ordering::Relaxed);
            let read = fds[0];
            let spawned = std::thread::Builder::new()
                .name("viso-termination".into())
                .stack_size(64 * 1024)
                .spawn(move || relay(read));
            if spawned.is_err() {
                return;
            }
            for signal in SIGNALS {
                // SAFETY: `action` is zeroed plain data with its handler,
                // mask and flags set; `old` receives the disposition before.
                unsafe {
                    let mut old: libc::sigaction = std::mem::zeroed();
                    libc::sigaction(signal, std::ptr::null(), &mut old);
                    if old.sa_sigaction == libc::SIG_IGN {
                        continue;
                    }
                    let mut action: libc::sigaction = std::mem::zeroed();
                    action.sa_sigaction =
                        on_signal as extern "C" fn(libc::c_int) as libc::sighandler_t;
                    action.sa_flags = libc::SA_RESTART;
                    libc::sigemptyset(&mut action.sa_mask);
                    libc::sigaction(signal, &action, std::ptr::null_mut());
                }
            }
        });
    }

    /// Wakes the loop for the first signal; ends the process on one that
    /// comes after [`GRACE`].
    fn relay(read: libc::c_int) {
        let mut first: Option<Instant> = None;
        loop {
            let mut byte = 0u8;
            // SAFETY: reads one byte into `byte`, from the pipe this thread
            // owns the read end of.
            let n = unsafe { libc::read(read, (&raw mut byte).cast(), 1) };
            if n == 0 {
                return;
            }
            if n < 0 {
                if std::io::Error::last_os_error().kind() == std::io::ErrorKind::Interrupted {
                    continue;
                }
                return;
            }
            match first {
                None => {
                    first = Some(Instant::now());
                    super::wake();
                }
                Some(at) if at.elapsed() >= GRACE => end(libc::c_int::from(byte)),
                Some(_) => {}
            }
        }
    }

    /// End the process by `signal`, its handler put back to the default.
    pub(super) fn end(signal: i32) {
        // SAFETY: plain calls; the default disposition ends the process.
        unsafe {
            libc::signal(signal, libc::SIG_DFL);
            libc::kill(libc::getpid(), signal);
        }
        std::process::exit(128 + signal);
    }
}

#[cfg(windows)]
mod imp {
    use std::sync::Once;
    use std::sync::atomic::{AtomicU64, Ordering};
    use std::time::Instant;

    use windows::Win32::System::Console::{CTRL_BREAK_EVENT, CTRL_C_EVENT, SetConsoleCtrlHandler};
    use windows_core::BOOL;

    use super::{GRACE, REQUESTED};

    /// What a console process ended by Ctrl-C exits with.
    const STATUS_CONTROL_C_EXIT: i32 = 0xC000_013Au32 as i32;

    /// Nanoseconds after [`EPOCH`] the first event came, + 1.
    static FIRST: AtomicU64 = AtomicU64::new(0);

    fn epoch() -> Instant {
        static EPOCH: std::sync::OnceLock<Instant> = std::sync::OnceLock::new();
        *EPOCH.get_or_init(Instant::now)
    }

    /// Runs on a thread the console starts for the event.
    unsafe extern "system" fn on_control(event: u32) -> BOOL {
        let now = epoch().elapsed().as_nanos() as u64 + 1;
        if REQUESTED
            .compare_exchange(0, event as i32 + 1, Ordering::Relaxed, Ordering::Relaxed)
            .is_ok()
        {
            FIRST.store(now, Ordering::Relaxed);
            super::wake();
        } else if now.saturating_sub(FIRST.load(Ordering::Relaxed)) >= GRACE.as_nanos() as u64 {
            // The default handler ends the process.
            return BOOL::from(false);
        }
        if event != CTRL_C_EVENT && event != CTRL_BREAK_EVENT {
            // Close, logoff and shutdown end the process once this returns:
            // the run ends first, within the console's few seconds.
            std::thread::sleep(std::time::Duration::from_secs(10));
        }
        BOOL::from(true)
    }

    pub(super) fn install() {
        static ONCE: Once = Once::new();
        ONCE.call_once(|| {
            let _ = epoch();
            // SAFETY: the handler is a function for the process's lifetime.
            let _ = unsafe { SetConsoleCtrlHandler(Some(on_control), true) };
        });
    }

    pub(super) fn end(_code: i32) {
        std::process::exit(STATUS_CONTROL_C_EXIT);
    }
}

#[cfg(not(any(windows, all(unix, not(any(target_os = "android", target_os = "ios"))))))]
mod imp {
    pub(super) fn install() {}
    pub(super) fn end(_code: i32) {}
}

#[cfg(all(test, any(target_os = "macos", target_os = "linux")))]
mod tests {
    use std::sync::Arc;
    use std::sync::atomic::{AtomicU32, Ordering};
    use std::time::{Duration, Instant};

    #[test]
    fn a_sigterm_wakes_the_loop_and_is_remembered() {
        let woken = Arc::new(AtomicU32::new(0));
        let seen = woken.clone();
        super::watch(crate::LoopWaker::new(move || {
            seen.fetch_add(1, Ordering::Relaxed);
        }));
        assert!(!super::requested());
        // SAFETY: a plain call; the handler just installed takes it.
        unsafe { libc::kill(libc::getpid(), libc::SIGTERM) };
        let start = Instant::now();
        while woken.load(Ordering::Relaxed) == 0 && start.elapsed() < Duration::from_secs(5) {
            std::thread::sleep(Duration::from_millis(1));
        }
        assert!(super::requested(), "the request is remembered");
        assert_eq!(woken.load(Ordering::Relaxed), 1, "the loop is woken once");
    }
}
