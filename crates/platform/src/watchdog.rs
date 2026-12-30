//! The UI thread's watchdog: one thread beside the loop that notices a
//! stall — the loop inside one event (a handler, a frame) for longer than a
//! threshold — and prints the loop thread's stack as it stands then, and
//! that samples the process's resident memory for the memory budget.
//!
//! The loop marks each event it handles with [`enter`] and [`leave`]: two
//! relaxed atomic stores, no clock. The watchdog looks every quarter of the
//! threshold; an event still running after as many looks as make up the
//! threshold is a stall. Its stack is taken once per stall:
//!
//! - macOS suspends the thread, reads its registers and walks its frame
//!   pointers (always kept on Apple targets), then resumes it; nothing is
//!   allocated while it is stopped.
//! - Linux signals the thread, whose handler walks its own frame pointers
//!   from the interrupted context into a fixed buffer (async-signal-safe).
//!   A build without frame pointers gives the interrupted frame and what a
//!   walk can trust of the rest.
//! - Windows suspends the thread, reads its context and unwinds it with the
//!   image's unwind tables (x86-64), then resumes it.
//!
//! Each frame prints as `image+offset` (with the exported symbol where the
//! image names one), the form `atos -o <image> -l <base>` and
//! `addr2line -e <image>` take; when the loop goes on, a second line says
//! how long it was stuck.
//!
//! The memory side samples the OS's count of the process's memory (the
//! physical footprint on Apple targets, the resident set on Linux, private
//! bytes on Windows) every half second into [`resident`], and wakes the loop
//! when it crosses the limit it was given.

use std::sync::atomic::{AtomicBool, AtomicU64, AtomicUsize, Ordering};
use std::sync::{Mutex, Once};
use std::time::{Duration, Instant};

use crate::LoopWaker;

/// The loop is inside an event.
static BUSY: AtomicBool = AtomicBool::new(false);
/// Events entered so far: the watchdog tells one long event from many.
static ENTERED: AtomicUsize = AtomicUsize::new(0);
/// The last resident sample, `0` before the first.
static RESIDENT: AtomicU64 = AtomicU64::new(0);
/// The resident memory is over its limit.
static OVER: AtomicBool = AtomicBool::new(false);
/// The resident memory went over its limit since [`crossed_resident_limit`]
/// last read it.
static CROSSED: AtomicBool = AtomicBool::new(false);

/// What the watchdog watches, set by [`start`].
struct Config {
    stall: Option<Duration>,
    resident_limit: Option<u64>,
    waker: Option<LoopWaker>,
}

static CONFIG: Mutex<Config> = Mutex::new(Config {
    stall: None,
    resident_limit: None,
    waker: None,
});

/// How often the resident memory is sampled.
const SAMPLE: Duration = Duration::from_millis(500);

/// The loop begins handling an event.
#[inline]
pub fn enter() {
    ENTERED.fetch_add(1, Ordering::Relaxed);
    BUSY.store(true, Ordering::Relaxed);
}

/// The loop is done with the event.
#[inline]
pub fn leave() {
    BUSY.store(false, Ordering::Relaxed);
}

/// The process's memory as the last sample found it, in bytes.
pub fn resident() -> Option<u64> {
    match RESIDENT.load(Ordering::Relaxed) {
        0 => None,
        bytes => Some(bytes),
    }
}

/// Whether the last sample was over the limit [`start`] was given.
pub fn over_resident_limit() -> bool {
    OVER.load(Ordering::Relaxed)
}

/// Whether the resident memory went over the limit since the last call: once
/// per crossing, however long it stays over.
pub fn crossed_resident_limit() -> bool {
    CROSSED.swap(false, Ordering::Relaxed)
}

/// Watch the calling thread — the loop's — for stalls longer than `stall`,
/// and the process's memory against `resident_limit`, waking `waker` when
/// it goes over. With neither, nothing starts; a later call replaces what
/// is watched (the thread is started once per process).
pub fn start(stall: Option<Duration>, resident_limit: Option<u64>, waker: LoopWaker) {
    {
        let mut config = crate::thread::lock(&CONFIG);
        config.stall = stall.filter(|d| !d.is_zero());
        config.resident_limit = resident_limit;
        config.waker = Some(waker);
        if config.stall.is_none() && config.resident_limit.is_none() {
            return;
        }
    }
    static STARTED: Once = Once::new();
    STARTED.call_once(|| {
        let Some(target) = sample::Target::current() else {
            return;
        };
        let _ = std::thread::Builder::new()
            .name("viso-watchdog".into())
            .stack_size(256 * 1024)
            .spawn(move || watch(target));
    });
}

/// Forget the waker of the run that ended.
pub fn end_run() {
    crate::thread::lock(&CONFIG).waker = None;
}

fn watch(target: sample::Target) {
    let mut since_sample = Duration::MAX;
    // The event seen busy, and how long it has been.
    let mut stuck: Option<(usize, Duration, bool)> = None;
    loop {
        let (stall, limit) = {
            let c = crate::thread::lock(&CONFIG);
            (c.stall, c.resident_limit)
        };
        let tick = stall.map_or(SAMPLE, |s| {
            (s / 4).max(Duration::from_millis(5)).min(SAMPLE)
        });
        std::thread::sleep(tick);

        if let Some(threshold) = stall {
            let busy = BUSY.load(Ordering::Relaxed);
            let entered = ENTERED.load(Ordering::Relaxed);
            stuck = match stuck {
                Some((at, held, reported)) if busy && at == entered => {
                    let held = held + tick;
                    if !reported && held >= threshold {
                        report(&target, held, threshold);
                    }
                    Some((at, held, reported || held >= threshold))
                }
                Some((_, held, true)) => {
                    eprintln!(
                        "[viso] the UI thread went on after about {} ms",
                        (held + tick).as_millis()
                    );
                    busy.then_some((entered, Duration::ZERO, false))
                }
                _ => busy.then_some((entered, Duration::ZERO, false)),
            };
        }

        since_sample = since_sample.saturating_add(tick);
        if since_sample >= SAMPLE {
            since_sample = Duration::ZERO;
            if let Some(bytes) = memory::resident() {
                RESIDENT.store(bytes, Ordering::Relaxed);
                let over = limit.is_some_and(|limit| bytes > limit);
                if over && !OVER.swap(true, Ordering::Relaxed) {
                    CROSSED.store(true, Ordering::Relaxed);
                    if let Some(waker) = &crate::thread::lock(&CONFIG).waker {
                        waker.wake();
                    }
                } else if !over {
                    OVER.store(false, Ordering::Relaxed);
                }
            }
        }
    }
}

/// The deepest stack printed.
const DEPTH: usize = 64;

fn report(target: &sample::Target, held: Duration, threshold: Duration) {
    let started = Instant::now();
    let mut frames = [0usize; DEPTH];
    let n = target.sample(&mut frames);
    let took = started.elapsed();
    let mut text = format!(
        "[viso] warning: the UI thread has been in one event for {} ms (stall threshold {} ms)",
        held.as_millis(),
        threshold.as_millis()
    );
    if n == 0 {
        text.push_str("; its stack could not be read on this target\n");
    } else {
        text.push_str(&format!("; its stack, read in {} µs:\n", took.as_micros()));
        for (at, &pc) in frames[..n].iter().enumerate() {
            text.push_str(&format!("  #{at:<2} {pc:#018x} {}\n", symbol::describe(pc)));
        }
    }
    eprint!("{text}");
}

#[cfg(any(
    target_os = "macos",
    target_os = "ios",
    target_os = "linux",
    target_os = "android"
))]
mod symbol {
    use std::ffi::CStr;

    /// `image+offset`, and the exported symbol the image names there.
    pub(super) fn describe(pc: usize) -> String {
        // SAFETY: `info` is plain data `dladdr` fills; its strings are the
        // loader's, valid while the image is loaded.
        unsafe {
            let mut info: libc::Dl_info = std::mem::zeroed();
            if libc::dladdr(pc as *const libc::c_void, &mut info) == 0 || info.dli_fname.is_null() {
                return "?".to_owned();
            }
            let image = CStr::from_ptr(info.dli_fname).to_string_lossy();
            let image = image.rsplit('/').next().unwrap_or(&image).to_owned();
            let offset = pc.wrapping_sub(info.dli_fbase as usize);
            if info.dli_sname.is_null() {
                return format!("{image}+{offset:#x}");
            }
            let name = CStr::from_ptr(info.dli_sname).to_string_lossy();
            let into = pc.wrapping_sub(info.dli_saddr as usize);
            format!("{image}+{offset:#x} ({name}+{into})")
        }
    }
}

#[cfg(windows)]
mod symbol {
    use windows::Win32::Foundation::HMODULE;
    use windows::Win32::System::LibraryLoader::{
        GET_MODULE_HANDLE_EX_FLAG_FROM_ADDRESS, GET_MODULE_HANDLE_EX_FLAG_UNCHANGED_REFCOUNT,
        GetModuleFileNameW, GetModuleHandleExW,
    };
    use windows::core::PCWSTR;

    /// `module+offset`.
    pub(super) fn describe(pc: usize) -> String {
        let mut module = HMODULE::default();
        // SAFETY: looks up the module holding `pc` without taking a
        // reference; `module` receives it.
        let found = unsafe {
            GetModuleHandleExW(
                GET_MODULE_HANDLE_EX_FLAG_FROM_ADDRESS
                    | GET_MODULE_HANDLE_EX_FLAG_UNCHANGED_REFCOUNT,
                PCWSTR(pc as *const u16),
                &mut module,
            )
        };
        if found.is_err() {
            return "?".to_owned();
        }
        let mut name = [0u16; 260];
        // SAFETY: `name` has room for the length passed.
        let len = unsafe { GetModuleFileNameW(Some(module), &mut name) } as usize;
        let path = String::from_utf16_lossy(&name[..len]);
        let image = path.rsplit('\\').next().unwrap_or(&path).to_owned();
        format!("{image}+{:#x}", pc.wrapping_sub(module.0 as usize))
    }
}

#[cfg(not(any(
    windows,
    target_os = "macos",
    target_os = "ios",
    target_os = "linux",
    target_os = "android"
)))]
mod symbol {
    pub(super) fn describe(_pc: usize) -> String {
        "?".to_owned()
    }
}

/// Walks a frame-pointer chain from `fp` within `[low, high)`, after the
/// frame at `pc`, into `out`; returns how many it wrote. Every read is
/// checked against the bounds first, and the chain must climb.
///
/// # Safety
/// `[low, high)` is readable memory (the thread's stack).
#[cfg(any(
    target_os = "macos",
    target_os = "ios",
    all(
        any(target_os = "linux", target_os = "android"),
        any(target_arch = "x86_64", target_arch = "aarch64")
    )
))]
unsafe fn walk(pc: usize, mut fp: usize, low: usize, high: usize, out: &mut [usize]) -> usize {
    // The address bits of a user pointer, above them what pointer
    // authentication signs into a return address: macOS and iOS give a
    // process 47 bits, Linux 48.
    #[cfg(any(target_os = "macos", target_os = "ios"))]
    const MASK: usize = 0x0000_7fff_ffff_ffff;
    #[cfg(not(any(target_os = "macos", target_os = "ios")))]
    const MASK: usize = 0x0000_ffff_ffff_ffff;
    let word = size_of::<usize>();
    let mut n = 0;
    if n < out.len() {
        out[n] = pc & MASK;
        n += 1;
    }
    while n < out.len() && fp >= low && fp.is_multiple_of(word) && fp + 2 * word <= high {
        // SAFETY: both words lie within the readable stack (checked above).
        let (next, ret) = unsafe {
            (
                std::ptr::read_volatile(fp as *const usize),
                std::ptr::read_volatile((fp + word) as *const usize),
            )
        };
        let ret = ret & MASK;
        if ret == 0 {
            break;
        }
        // A return address points past the call: one byte back is in it.
        out[n] = ret - 1;
        n += 1;
        if next <= fp {
            break;
        }
        fp = next;
    }
    n
}

#[cfg(any(target_os = "macos", target_os = "ios"))]
mod sample {
    type Port = u32;

    unsafe extern "C" {
        fn thread_suspend(thread: Port) -> i32;
        fn thread_resume(thread: Port) -> i32;
        fn thread_get_state(thread: Port, flavor: i32, state: *mut u32, count: *mut u32) -> i32;
        fn pthread_get_stackaddr_np(thread: libc::pthread_t) -> *mut libc::c_void;
        fn pthread_get_stacksize_np(thread: libc::pthread_t) -> usize;
    }

    /// The loop thread: its Mach port and the top and size of its stack.
    pub(super) struct Target {
        port: Port,
        high: usize,
        size: usize,
    }

    impl Target {
        pub(super) fn current() -> Option<Target> {
            // SAFETY: plain queries about the calling thread.
            unsafe {
                let me = libc::pthread_self();
                Some(Target {
                    port: libc::pthread_mach_thread_np(me),
                    high: pthread_get_stackaddr_np(me) as usize,
                    size: pthread_get_stacksize_np(me),
                })
            }
        }

        /// The thread's stack, deepest frame first; how many frames.
        pub(super) fn sample(&self, out: &mut [usize]) -> usize {
            // Registers: pc, frame pointer, stack pointer.
            #[cfg(target_arch = "aarch64")]
            const FLAVOR: i32 = 6; // ARM_THREAD_STATE64
            #[cfg(target_arch = "x86_64")]
            const FLAVOR: i32 = 4; // x86_THREAD_STATE64
            let mut state = [0u64; 34];
            let mut count = (size_of_val(&state) / 4) as u32;
            // SAFETY: the port names a thread of this process; while it is
            // suspended this thread allocates nothing and reads only its
            // stack, within bounds, and resumes it on every path.
            unsafe {
                if thread_suspend(self.port) != 0 {
                    return 0;
                }
                let got =
                    thread_get_state(self.port, FLAVOR, state.as_mut_ptr().cast(), &mut count);
                let n = if got == 0 {
                    #[cfg(target_arch = "aarch64")]
                    let (pc, fp, sp) = (state[32] as usize, state[29] as usize, state[31] as usize);
                    #[cfg(target_arch = "x86_64")]
                    let (pc, fp, sp) = (state[16] as usize, state[6] as usize, state[7] as usize);
                    let low = sp.max(self.high.saturating_sub(self.size));
                    super::walk(pc, fp, low, self.high, out)
                } else {
                    0
                };
                thread_resume(self.port);
                n
            }
        }
    }
}

#[cfg(all(
    any(target_os = "linux", target_os = "android"),
    any(target_arch = "x86_64", target_arch = "aarch64")
))]
mod sample {
    use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
    use std::time::{Duration, Instant};

    use super::DEPTH;

    /// What the handler hands back: the frames, how many, and whether done.
    static FRAMES: [AtomicUsize; DEPTH] = [const { AtomicUsize::new(0) }; DEPTH];
    static COUNT: AtomicUsize = AtomicUsize::new(0);
    static DONE: AtomicBool = AtomicBool::new(false);
    /// The target's stack bounds, for the handler.
    static LOW: AtomicUsize = AtomicUsize::new(0);
    static HIGH: AtomicUsize = AtomicUsize::new(0);

    pub(super) struct Target {
        thread: libc::pthread_t,
        signal: libc::c_int,
    }

    // SAFETY: a `pthread_t` names the thread from any thread.
    unsafe impl Send for Target {}

    // The kernel's arm64 `ucontext` keeps its registers after a 128-byte
    // signal mask; a `libc` that lays it out otherwise reads other words.
    #[cfg(all(target_os = "android", target_arch = "aarch64"))]
    const _: () = assert!(core::mem::offset_of!(libc::ucontext_t, uc_mcontext) == 176);

    extern "C" fn on_signal(_: libc::c_int, _: *mut libc::siginfo_t, context: *mut libc::c_void) {
        // SAFETY: the kernel hands the handler the interrupted context; the
        // walk reads only the stack within the bounds stored before.
        unsafe {
            let uc = &*context.cast::<libc::ucontext_t>();
            #[cfg(target_arch = "x86_64")]
            let (pc, fp, sp) = (
                uc.uc_mcontext.gregs[libc::REG_RIP as usize] as usize,
                uc.uc_mcontext.gregs[libc::REG_RBP as usize] as usize,
                uc.uc_mcontext.gregs[libc::REG_RSP as usize] as usize,
            );
            #[cfg(target_arch = "aarch64")]
            let (pc, fp, sp) = (
                uc.uc_mcontext.pc as usize,
                uc.uc_mcontext.regs[29] as usize,
                uc.uc_mcontext.sp as usize,
            );
            let mut frames = [0usize; DEPTH];
            let low = sp.max(LOW.load(Ordering::Relaxed));
            let n = super::walk(pc, fp, low, HIGH.load(Ordering::Relaxed), &mut frames);
            for (slot, &pc) in FRAMES.iter().zip(&frames[..n]) {
                slot.store(pc, Ordering::Relaxed);
            }
            COUNT.store(n, Ordering::Relaxed);
        }
        DONE.store(true, Ordering::Release);
    }

    impl Target {
        pub(super) fn current() -> Option<Target> {
            // SAFETY: plain queries about the calling thread; the attribute
            // block is initialized by the call and destroyed after.
            unsafe {
                let me = libc::pthread_self();
                let mut attr: libc::pthread_attr_t = std::mem::zeroed();
                if libc::pthread_getattr_np(me, &mut attr) == 0 {
                    let mut base = std::ptr::null_mut();
                    let mut size = 0;
                    if libc::pthread_attr_getstack(&attr, &mut base, &mut size) == 0 {
                        LOW.store(base as usize, Ordering::Relaxed);
                        HIGH.store(base as usize + size, Ordering::Relaxed);
                    }
                    libc::pthread_attr_destroy(&mut attr);
                }
                let signal = libc::SIGRTMIN() + 3;
                let mut action: libc::sigaction = std::mem::zeroed();
                action.sa_sigaction = on_signal
                    as extern "C" fn(libc::c_int, *mut libc::siginfo_t, *mut libc::c_void)
                    as libc::sighandler_t;
                action.sa_flags = libc::SA_SIGINFO | libc::SA_RESTART;
                libc::sigemptyset(&mut action.sa_mask);
                if libc::sigaction(signal, &action, std::ptr::null_mut()) != 0 {
                    return None;
                }
                Some(Target { thread: me, signal })
            }
        }

        pub(super) fn sample(&self, out: &mut [usize]) -> usize {
            DONE.store(false, Ordering::Release);
            // SAFETY: the thread is the loop's, alive for the process.
            if unsafe { libc::pthread_kill(self.thread, self.signal) } != 0 {
                return 0;
            }
            let start = Instant::now();
            while !DONE.load(Ordering::Acquire) {
                if start.elapsed() > Duration::from_millis(100) {
                    return 0;
                }
                std::thread::sleep(Duration::from_micros(200));
            }
            let n = COUNT.load(Ordering::Relaxed).min(out.len());
            for (out, slot) in out.iter_mut().zip(&FRAMES[..n]) {
                *out = slot.load(Ordering::Relaxed);
            }
            n
        }
    }
}

#[cfg(windows)]
mod sample {
    use windows::Win32::Foundation::{CloseHandle, HANDLE};
    use windows::Win32::System::Diagnostics::Debug::{CONTEXT, GetThreadContext};
    use windows::Win32::System::Threading::{
        GetCurrentThreadId, OpenThread, ResumeThread, SuspendThread, THREAD_GET_CONTEXT,
        THREAD_QUERY_INFORMATION, THREAD_SUSPEND_RESUME,
    };

    pub(super) struct Target(HANDLE);

    // SAFETY: a thread handle may be used from any thread.
    unsafe impl Send for Target {}

    /// `CONTEXT` must be 16-byte aligned.
    #[repr(C, align(16))]
    struct Aligned(CONTEXT);

    impl Target {
        pub(super) fn current() -> Option<Target> {
            // SAFETY: opens the calling thread with the rights the sample
            // needs; the handle is kept for the process.
            unsafe {
                OpenThread(
                    THREAD_SUSPEND_RESUME | THREAD_GET_CONTEXT | THREAD_QUERY_INFORMATION,
                    false,
                    GetCurrentThreadId(),
                )
            }
            .ok()
            .map(Target)
        }

        pub(super) fn sample(&self, out: &mut [usize]) -> usize {
            // SAFETY: the handle names the loop thread; while it is
            // suspended this thread allocates nothing, and it is resumed on
            // every path.
            unsafe {
                if SuspendThread(self.0) == u32::MAX {
                    return 0;
                }
                let mut context: Aligned = std::mem::zeroed();
                #[cfg(target_arch = "x86_64")]
                {
                    use windows::Win32::System::Diagnostics::Debug::{
                        CONTEXT_CONTROL_AMD64, CONTEXT_INTEGER_AMD64,
                    };
                    // The unwinder finds a frame through the nonvolatile
                    // registers too, `Rbp` first of all.
                    context.0.ContextFlags = CONTEXT_CONTROL_AMD64 | CONTEXT_INTEGER_AMD64;
                }
                #[cfg(target_arch = "aarch64")]
                {
                    context.0.ContextFlags =
                        windows::Win32::System::Diagnostics::Debug::CONTEXT_CONTROL_ARM64;
                }
                let n = if GetThreadContext(self.0, &mut context.0).is_ok() {
                    unwind(&mut context.0, out)
                } else {
                    0
                };
                ResumeThread(self.0);
                n
            }
        }
    }

    #[cfg(target_arch = "x86_64")]
    unsafe fn unwind(context: &mut CONTEXT, out: &mut [usize]) -> usize {
        use windows::Win32::System::Diagnostics::Debug::{
            RtlLookupFunctionEntry, RtlVirtualUnwind, UNW_FLAG_NHANDLER,
        };
        let mut n = 0;
        while n < out.len() && context.Rip != 0 {
            out[n] = context.Rip as usize;
            n += 1;
            let mut base = 0u64;
            // SAFETY: looks up the unwind data of the image holding `Rip`.
            let entry = unsafe { RtlLookupFunctionEntry(context.Rip, &mut base, None) };
            if entry.is_null() {
                // Only the innermost frame can be a leaf function; further out,
                // code without unwind data (generated code) ends the walk.
                if n > 1 {
                    break;
                }
                // A leaf function: its return address is on top of the stack.
                // SAFETY: `Rsp` points into the suspended thread's stack.
                context.Rip = unsafe { std::ptr::read_volatile(context.Rsp as *const u64) };
                context.Rsp += 8;
                continue;
            }
            let mut data = std::ptr::null_mut();
            let mut frame = 0u64;
            // SAFETY: `entry` and `base` describe the function at `Rip`; the
            // context is the suspended thread's, unwound in place.
            unsafe {
                RtlVirtualUnwind(
                    UNW_FLAG_NHANDLER,
                    base,
                    context.Rip,
                    entry,
                    context,
                    &mut data,
                    &mut frame,
                    None,
                );
            }
        }
        n
    }

    #[cfg(not(target_arch = "x86_64"))]
    unsafe fn unwind(context: &mut CONTEXT, out: &mut [usize]) -> usize {
        // The interrupted frame alone.
        #[cfg(target_arch = "aarch64")]
        if let Some(slot) = out.first_mut() {
            *slot = context.Pc as usize;
            return 1;
        }
        let _ = (context, out);
        0
    }

    impl Drop for Target {
        fn drop(&mut self) {
            // SAFETY: the handle is owned and closed once.
            let _ = unsafe { CloseHandle(self.0) };
        }
    }
}

#[cfg(not(any(
    windows,
    target_os = "macos",
    target_os = "ios",
    all(
        any(target_os = "linux", target_os = "android"),
        any(target_arch = "x86_64", target_arch = "aarch64")
    )
)))]
mod sample {
    pub(super) struct Target;

    impl Target {
        pub(super) fn current() -> Option<Target> {
            Some(Target)
        }

        pub(super) fn sample(&self, _out: &mut [usize]) -> usize {
            0
        }
    }
}

mod memory {
    // libSystem's on macOS and iOS both; `libc` declares it for macOS alone.
    #[cfg(any(target_os = "macos", target_os = "ios"))]
    unsafe extern "C" {
        fn proc_pid_rusage(
            pid: libc::c_int,
            flavor: libc::c_int,
            buffer: *mut libc::rusage_info_t,
        ) -> libc::c_int;
    }

    /// The process's memory as the OS counts it, in bytes.
    #[cfg(any(target_os = "macos", target_os = "ios"))]
    pub(super) fn resident() -> Option<u64> {
        // SAFETY: `info` is plain data `proc_pid_rusage` fills for this
        // process, the layout of the flavor asked for.
        unsafe {
            let mut info: libc::rusage_info_v4 = std::mem::zeroed();
            let got = proc_pid_rusage(libc::getpid(), libc::RUSAGE_INFO_V4, (&raw mut info).cast());
            (got == 0).then_some(info.ri_phys_footprint)
        }
    }

    #[cfg(any(target_os = "linux", target_os = "android"))]
    pub(super) fn resident() -> Option<u64> {
        let statm = std::fs::read_to_string("/proc/self/statm").ok()?;
        let pages: u64 = statm.split_whitespace().nth(1)?.parse().ok()?;
        // SAFETY: a plain query.
        let page = unsafe { libc::sysconf(libc::_SC_PAGESIZE) };
        Some(pages * u64::try_from(page).ok()?)
    }

    #[cfg(windows)]
    pub(super) fn resident() -> Option<u64> {
        use windows::Win32::System::ProcessStatus::{
            GetProcessMemoryInfo, PROCESS_MEMORY_COUNTERS, PROCESS_MEMORY_COUNTERS_EX,
        };
        use windows::Win32::System::Threading::GetCurrentProcess;
        let mut counters = PROCESS_MEMORY_COUNTERS_EX {
            cb: size_of::<PROCESS_MEMORY_COUNTERS_EX>() as u32,
            ..Default::default()
        };
        // SAFETY: `counters` is the extended block, its size set.
        let ok = unsafe {
            GetProcessMemoryInfo(
                GetCurrentProcess(),
                (&raw mut counters).cast::<PROCESS_MEMORY_COUNTERS>(),
                counters.cb,
            )
        };
        ok.is_ok().then_some(counters.PrivateUsage as u64)
    }

    #[cfg(not(any(
        target_os = "macos",
        target_os = "ios",
        target_os = "linux",
        target_os = "android",
        windows
    )))]
    pub(super) fn resident() -> Option<u64> {
        None
    }
}

#[cfg(all(test, any(target_os = "macos", target_os = "linux")))]
mod tests {
    use super::*;

    #[test]
    fn a_stalled_thread_s_stack_is_read_through_its_frames() {
        let (tx, rx) = std::sync::mpsc::channel();
        let (stop_tx, stop_rx) = std::sync::mpsc::channel::<()>();
        let stalled = std::thread::spawn(move || {
            #[inline(never)]
            fn spin(stop: &std::sync::mpsc::Receiver<()>) {
                while stop.try_recv().is_err() {
                    std::hint::spin_loop();
                }
            }
            tx.send(sample::Target::current().unwrap()).unwrap();
            spin(&stop_rx);
        });
        let target = rx.recv().unwrap();
        std::thread::sleep(Duration::from_millis(20));
        let mut frames = [0usize; DEPTH];
        let n = target.sample(&mut frames);
        stop_tx.send(()).unwrap();
        stalled.join().unwrap();
        let text: Vec<String> = frames[..n].iter().map(|&pc| symbol::describe(pc)).collect();
        // macOS keeps frame pointers in everything, so the walk reaches the
        // thread's start; elsewhere a library built without them ends it.
        #[cfg(target_os = "macos")]
        {
            assert!(n >= 3, "the interrupted frame and its callers: {n}");
            assert!(
                text.iter().any(|f| f.contains("libsystem_pthread")),
                "the walk reaches the thread's start: {text:?}"
            );
        }
        #[cfg(not(target_os = "macos"))]
        {
            assert!(n >= 1, "the interrupted frame: {n}");
            assert!(
                text[0].contains('+'),
                "the frame is named in its image: {text:?}"
            );
        }
    }

    #[test]
    fn the_process_memory_is_counted() {
        let bytes = memory::resident().expect("the system counts the footprint");
        assert!(bytes > 1 << 20, "{bytes}");
    }
}

#[cfg(all(test, windows, target_arch = "x86_64"))]
mod windows_tests {
    use super::*;
    use std::sync::atomic::AtomicBool;

    // Spins until `*stop`, in a frame only `rbp` finds: the stack grows past
    // the prologue, as in a function calling `alloca`.
    std::arch::global_asm!(
        ".globl viso_watchdog_test_spin",
        ".seh_proc viso_watchdog_test_spin",
        "viso_watchdog_test_spin:",
        "push rbp",
        ".seh_pushreg rbp",
        "sub rsp, 32",
        ".seh_stackalloc 32",
        "mov rbp, rsp",
        ".seh_setframe rbp, 0",
        ".seh_endprologue",
        "sub rsp, 64",
        "2:",
        "pause",
        "cmp byte ptr [rcx], 0",
        "je 2b",
        "lea rsp, [rbp + 32]",
        "pop rbp",
        "ret",
        ".seh_endproc",
    );

    unsafe extern "C" {
        fn viso_watchdog_test_spin(stop: *const AtomicBool);
    }

    #[test]
    fn a_stack_is_read_through_a_frame_only_its_frame_pointer_finds() {
        static STOP: AtomicBool = AtomicBool::new(false);
        let (tx, rx) = std::sync::mpsc::channel();
        let stalled = std::thread::spawn(move || {
            tx.send(sample::Target::current().unwrap()).unwrap();
            // SAFETY: reads the flag, a static, until it is set.
            unsafe { viso_watchdog_test_spin(&STOP) };
        });
        let target = rx.recv().unwrap();
        std::thread::sleep(Duration::from_millis(20));
        let mut frames = [0usize; DEPTH];
        let n = target.sample(&mut frames);
        STOP.store(true, Ordering::Relaxed);
        stalled.join().unwrap();
        let spin = viso_watchdog_test_spin as *const () as usize;
        assert!(
            (spin..spin + 64).contains(&frames[0]),
            "the thread spins in the framed function"
        );
        let text: Vec<String> = frames[..n].iter().map(|&pc| symbol::describe(pc)).collect();
        assert!(
            text.iter().any(|f| f.to_lowercase().contains("ntdll")),
            "the walk reaches the thread's start: {text:?}"
        );
    }
}
