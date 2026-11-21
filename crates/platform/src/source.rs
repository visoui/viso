//! Loop sources: a file descriptor (Unix) or waitable handle (Windows) a UI
//! task waits on, woken by the loop's own wait with no thread of Viso's.
//!
//! A [`Readiness`] future resolves once its descriptor is ready for its
//! [`Interest`]. Its first poll asks the descriptor directly, so data that is
//! already there costs no registration. Otherwise it arms a one-shot watch
//! and waits for the wake:
//!
//! - Linux and Android keep every watch in one process-wide epoll set, and
//!   the BSDs and Apple targets in one kqueue. The set is itself one
//!   descriptor, which each backend's wait includes once: the X11, Wayland
//!   and KMS loops add it to their `poll(2)` or epoll, Android adds it to the
//!   loop thread's `ALooper`, and Apple targets read it through a dispatch
//!   source. When it turns ready, [`dispatch`] wakes the tasks whose watches
//!   fired.
//! - Windows waits on the handle through the system thread pool
//!   (`RegisterWaitForSingleObject`). A socket is waited on through the event
//!   `WSAEventSelect` ties to it.
//! - The Web has no descriptors: a `Readiness` there fails with
//!   `Unsupported`.
//!
//! A wake only says the descriptor may be ready. The future then asks the
//! descriptor again, so a spurious wake costs one `poll(2)` and a re-arm.
//! Dropping the future disarms its watch.

use std::future::Future;
use std::io;
use std::pin::Pin;
use std::task::{Context, Poll};

/// What a [`Readiness`] waits for.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Interest {
    /// Data to read, or the far end closed.
    Readable,
    /// Room to write.
    Writable,
}

/// The descriptor a [`Readiness`] waits on: a file descriptor on Unix, a
/// waitable handle on Windows (which has only the one interest: signalled).
#[cfg(unix)]
pub type Source = std::os::fd::RawFd;
/// The descriptor a [`Readiness`] waits on: a file descriptor on Unix, a
/// waitable handle on Windows (which has only the one interest: signalled).
#[cfg(windows)]
pub type Source = std::os::windows::io::RawHandle;
/// The descriptor a [`Readiness`] waits on; the Web has none.
#[cfg(not(any(unix, windows)))]
pub type Source = i32;

/// A future that resolves once `source` is ready for `interest`.
///
/// It borrows nothing: the caller keeps the descriptor open while the
/// future lives, and drops the future before closing it.
pub fn readiness(source: Source, interest: Interest) -> Readiness {
    Readiness {
        source,
        interest,
        armed: None,
    }
}

/// See [`readiness`].
#[must_use = "a Readiness waits only when awaited"]
pub struct Readiness {
    source: Source,
    interest: Interest,
    armed: Option<imp::Armed>,
}

impl Future for Readiness {
    type Output = io::Result<()>;

    fn poll(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<io::Result<()>> {
        let this = &mut *self;
        match imp::ready_now(this.source, this.interest) {
            Ok(true) => {
                if let Some(armed) = this.armed.take() {
                    imp::disarm(armed);
                }
                return Poll::Ready(Ok(()));
            }
            Ok(false) => {}
            Err(e) => return Poll::Ready(Err(e)),
        }
        match imp::arm(this.source, this.interest, cx.waker(), this.armed.take()) {
            Ok(armed) => {
                this.armed = Some(armed);
                Poll::Pending
            }
            Err(e) => Poll::Ready(Err(e)),
        }
    }
}

impl Drop for Readiness {
    fn drop(&mut self) {
        if let Some(armed) = self.armed.take() {
            imp::disarm(armed);
        }
    }
}

/// The set's descriptor, for a backend whose wait includes it; `None` until
/// the first watch makes the set, and on targets that wait otherwise.
pub fn set_fd() -> Option<i32> {
    imp::set_fd()
}

/// Wake the tasks whose watches fired, without blocking. A backend calls it
/// after its wait returns; with no watch armed it costs one atomic load.
pub fn dispatch() {
    imp::dispatch();
}

#[cfg(unix)]
fn poll_now(fd: Source, interest: Interest) -> io::Result<bool> {
    let events = match interest {
        Interest::Readable => libc::POLLIN,
        Interest::Writable => libc::POLLOUT,
    };
    let mut p = libc::pollfd {
        fd,
        events,
        revents: 0,
    };
    // SAFETY: one live, initialized `pollfd`, a zero timeout.
    let n = unsafe { libc::poll(&mut p, 1, 0) };
    if n < 0 {
        let e = io::Error::last_os_error();
        return if e.kind() == io::ErrorKind::Interrupted {
            Ok(false)
        } else {
            Err(e)
        };
    }
    if p.revents & libc::POLLNVAL != 0 {
        return Err(io::Error::from_raw_os_error(libc::EBADF));
    }
    Ok(p.revents & (events | libc::POLLHUP | libc::POLLERR) != 0)
}

/// The watches of a kernel set (epoll or kqueue), shared by every thread: the
/// set may be read on a dispatch thread.
#[cfg(any(
    target_os = "linux",
    target_os = "android",
    target_os = "macos",
    target_os = "ios",
    target_os = "freebsd",
    target_os = "openbsd",
    target_os = "netbsd",
    target_os = "dragonfly"
))]
mod watches {
    use std::sync::Mutex;
    use std::sync::atomic::{AtomicUsize, Ordering};
    use std::task::Waker;

    use super::{Interest, Source};

    pub(super) struct Watch {
        pub(super) fd: Source,
        pub(super) interest: Interest,
        pub(super) token: u64,
        pub(super) waker: Waker,
    }

    pub(super) static WATCHES: Mutex<Vec<Watch>> = Mutex::new(Vec::new());
    /// The watches armed, read by `dispatch` before it takes the lock.
    pub(super) static ARMED: AtomicUsize = AtomicUsize::new(0);
    static NEXT: AtomicUsize = AtomicUsize::new(1);

    pub(super) fn token() -> u64 {
        NEXT.fetch_add(1, Ordering::Relaxed) as u64
    }

    /// Replace the watch `old` (if any) by one on `fd` for `interest`,
    /// returning the new watch's token.
    pub(super) fn put(fd: Source, interest: Interest, old: Option<u64>, waker: &Waker) -> u64 {
        let mut list = crate::thread::lock(&WATCHES);
        if let Some(old) = old {
            list.retain(|w| w.token != old);
        }
        let token = token();
        list.push(Watch {
            fd,
            interest,
            token,
            waker: waker.clone(),
        });
        ARMED.store(list.len(), Ordering::Release);
        token
    }

    /// Remove the watch `token`; the interests still watched on its fd.
    pub(super) fn take(token: u64) -> Option<(Source, bool, bool)> {
        let mut list = crate::thread::lock(&WATCHES);
        let at = list.iter().position(|w| w.token == token)?;
        let fd = list.swap_remove(at).fd;
        ARMED.store(list.len(), Ordering::Release);
        Some(interests(&list, fd))
    }

    /// The fd and whether it is still watched for reading and for writing.
    pub(super) fn interests(list: &[Watch], fd: Source) -> (Source, bool, bool) {
        let read = list
            .iter()
            .any(|w| w.fd == fd && w.interest == Interest::Readable);
        let write = list
            .iter()
            .any(|w| w.fd == fd && w.interest == Interest::Writable);
        (fd, read, write)
    }

    /// Take the wakers of the watches on `fd` that `fired` names.
    pub(super) fn fire(
        list: &mut Vec<Watch>,
        fd: Source,
        fired: impl Fn(Interest) -> bool,
        out: &mut Vec<Waker>,
    ) {
        let mut i = 0;
        while i < list.len() {
            if list[i].fd == fd && fired(list[i].interest) {
                out.push(list.swap_remove(i).waker);
            } else {
                i += 1;
            }
        }
        ARMED.store(list.len(), Ordering::Release);
    }

    pub(super) fn armed() -> bool {
        ARMED.load(Ordering::Acquire) > 0
    }
}

#[cfg(any(target_os = "linux", target_os = "android"))]
mod imp {
    use std::io;
    use std::os::fd::RawFd;
    use std::sync::OnceLock;
    use std::task::Waker;

    use super::watches::{self, WATCHES};
    use super::{Interest, Source};

    pub(super) type Armed = u64;

    static SET: OnceLock<io::Result<RawFd>> = OnceLock::new();

    fn set() -> io::Result<RawFd> {
        match SET.get_or_init(|| {
            // SAFETY: creating a fresh epoll set; the flag is valid.
            let fd = unsafe { libc::epoll_create1(libc::EPOLL_CLOEXEC) };
            if fd < 0 {
                return Err(io::Error::last_os_error());
            }
            #[cfg(target_os = "android")]
            super::android::attach(fd);
            Ok(fd)
        }) {
            Ok(fd) => Ok(*fd),
            Err(e) => Err(io::Error::new(e.kind(), e.to_string())),
        }
    }

    pub(super) fn set_fd() -> Option<i32> {
        SET.get().and_then(|r| r.as_ref().ok().copied())
    }

    pub(super) fn ready_now(fd: Source, interest: Interest) -> io::Result<bool> {
        super::poll_now(fd, interest)
    }

    /// Point the set's entry for `fd` at the interests still watched on it.
    fn update(set: RawFd, fd: Source, read: bool, write: bool) -> io::Result<()> {
        let mut events = libc::EPOLLONESHOT as u32;
        if read {
            events |= (libc::EPOLLIN | libc::EPOLLRDHUP) as u32;
        }
        if write {
            events |= libc::EPOLLOUT as u32;
        }
        let mut ev = libc::epoll_event {
            events,
            u64: fd as u64,
        };
        if !read && !write {
            // SAFETY: removing `fd` from a live epoll set; the event is
            // ignored for a delete.
            unsafe { libc::epoll_ctl(set, libc::EPOLL_CTL_DEL, fd, &mut ev) };
            return Ok(());
        }
        // SAFETY: `ev` is a live, initialized event for a live set.
        let modified = unsafe { libc::epoll_ctl(set, libc::EPOLL_CTL_MOD, fd, &mut ev) };
        if modified == 0 {
            return Ok(());
        }
        // SAFETY: as above, adding instead.
        if unsafe { libc::epoll_ctl(set, libc::EPOLL_CTL_ADD, fd, &mut ev) } == 0 {
            Ok(())
        } else {
            Err(io::Error::last_os_error())
        }
    }

    pub(super) fn arm(
        fd: Source,
        interest: Interest,
        waker: &Waker,
        old: Option<Armed>,
    ) -> io::Result<Armed> {
        let set = set()?;
        let token = watches::put(fd, interest, old, waker);
        let (_, read, write) = {
            let list = crate::thread::lock(&WATCHES);
            watches::interests(&list, fd)
        };
        if let Err(e) = update(set, fd, read, write) {
            disarm(token);
            return Err(e);
        }
        Ok(token)
    }

    pub(super) fn disarm(token: Armed) {
        if let (Some((fd, read, write)), Some(set)) = (watches::take(token), set_fd()) {
            let _ = update(set, fd, read, write);
        }
    }

    pub(super) fn dispatch() {
        let Some(set) = set_fd().filter(|_| watches::armed()) else {
            return;
        };
        let mut events = [libc::epoll_event { events: 0, u64: 0 }; 32];
        // SAFETY: waiting with a zero timeout into a live local array of its
        // length.
        let n = unsafe { libc::epoll_wait(set, events.as_mut_ptr(), events.len() as i32, 0) };
        let mut wake = Vec::new();
        {
            let mut list = crate::thread::lock(&WATCHES);
            for ev in &events[..usize::try_from(n).unwrap_or(0)] {
                let fd = ev.u64 as RawFd;
                let bits = ev.events;
                let broken = bits & (libc::EPOLLERR | libc::EPOLLHUP) as u32 != 0;
                watches::fire(
                    &mut list,
                    fd,
                    |interest| {
                        broken
                            || match interest {
                                Interest::Readable => {
                                    bits & (libc::EPOLLIN | libc::EPOLLRDHUP) as u32 != 0
                                }
                                Interest::Writable => bits & libc::EPOLLOUT as u32 != 0,
                            }
                    },
                    &mut wake,
                );
                // One-shot: what is still watched on the fd is armed again.
                let (_, read, write) = watches::interests(&list, fd);
                let _ = update(set, fd, read, write);
            }
        }
        for waker in wake {
            waker.wake();
        }
    }
}

/// Adds the process's watch set, once one is open, to the calling thread's
/// looper: each run's loop thread has a looper of its own, and the set made
/// in an earlier run must wake this one.
#[cfg(target_os = "android")]
pub(crate) fn attach_to_loop() {
    if let Some(fd) = imp::set_fd() {
        android::attach(fd);
    }
}

#[cfg(target_os = "android")]
mod android {
    use std::ffi::{c_int, c_void};

    #[repr(C)]
    struct ALooper {
        _opaque: [u8; 0],
    }

    const ALOOPER_EVENT_INPUT: c_int = 1;

    type Callback = unsafe extern "C" fn(fd: c_int, events: c_int, data: *mut c_void) -> c_int;

    #[link(name = "android")]
    unsafe extern "C" {
        fn ALooper_forThread() -> *mut ALooper;
        fn ALooper_addFd(
            looper: *mut ALooper,
            fd: c_int,
            ident: c_int,
            events: c_int,
            callback: Callback,
            data: *mut c_void,
        ) -> c_int;
    }

    unsafe extern "C" fn on_ready(_fd: c_int, _events: c_int, _data: *mut c_void) -> c_int {
        super::dispatch();
        // Keep the callback registered.
        1
    }

    /// Add the set to the calling thread's looper: the first watch is armed
    /// by a task the loop thread polls, so that is the loop's looper.
    pub(super) fn attach(fd: c_int) {
        // SAFETY: the looper of the calling thread, or null; adding a live
        // descriptor with a callback that lives for the process.
        unsafe {
            let looper = ALooper_forThread();
            if !looper.is_null() {
                ALooper_addFd(
                    looper,
                    fd,
                    0,
                    ALOOPER_EVENT_INPUT,
                    on_ready,
                    std::ptr::null_mut(),
                );
            }
        }
    }
}

#[cfg(any(
    target_os = "macos",
    target_os = "ios",
    target_os = "freebsd",
    target_os = "openbsd",
    target_os = "netbsd",
    target_os = "dragonfly"
))]
mod imp {
    use std::io;
    use std::os::fd::RawFd;
    use std::sync::OnceLock;
    use std::task::Waker;

    use super::watches::{self, WATCHES};
    use super::{Interest, Source};

    pub(super) type Armed = u64;

    static SET: OnceLock<io::Result<RawFd>> = OnceLock::new();

    fn set() -> io::Result<RawFd> {
        match SET.get_or_init(|| {
            // SAFETY: creating a fresh kqueue.
            let fd = unsafe { libc::kqueue() };
            if fd < 0 {
                return Err(io::Error::last_os_error());
            }
            #[cfg(any(target_os = "macos", target_os = "ios"))]
            super::apple::attach(fd);
            Ok(fd)
        }) {
            Ok(fd) => Ok(*fd),
            Err(e) => Err(io::Error::new(e.kind(), e.to_string())),
        }
    }

    pub(super) fn set_fd() -> Option<i32> {
        if cfg!(any(target_os = "macos", target_os = "ios")) {
            // A dispatch source reads it; no loop includes it.
            return None;
        }
        SET.get().and_then(|r| r.as_ref().ok().copied())
    }

    pub(super) fn ready_now(fd: Source, interest: Interest) -> io::Result<bool> {
        super::poll_now(fd, interest)
    }

    fn filter(interest: Interest) -> i16 {
        match interest {
            Interest::Readable => libc::EVFILT_READ,
            Interest::Writable => libc::EVFILT_WRITE,
        }
    }

    fn change(set: RawFd, fd: Source, interest: Interest, flags: u16) -> io::Result<()> {
        // SAFETY: an all-zero kevent is a valid value to fill.
        let mut ev: libc::kevent = unsafe { std::mem::zeroed() };
        ev.ident = fd as _;
        ev.filter = filter(interest) as _;
        ev.flags = flags as _;
        // SAFETY: one live change and no event list, so the call does not
        // wait.
        let n = unsafe { libc::kevent(set, &ev, 1, std::ptr::null_mut(), 0, std::ptr::null()) };
        if n < 0 {
            Err(io::Error::last_os_error())
        } else {
            Ok(())
        }
    }

    pub(super) fn arm(
        fd: Source,
        interest: Interest,
        waker: &Waker,
        old: Option<Armed>,
    ) -> io::Result<Armed> {
        let set = set()?;
        let token = watches::put(fd, interest, old, waker);
        if let Err(e) = change(set, fd, interest, libc::EV_ADD | libc::EV_ONESHOT) {
            watches::take(token);
            return Err(e);
        }
        Ok(token)
    }

    pub(super) fn disarm(token: Armed) {
        let interest = {
            let list = crate::thread::lock(&WATCHES);
            list.iter()
                .find(|w| w.token == token)
                .map(|w| (w.fd, w.interest))
        };
        let Some((fd, interest)) = interest else {
            return;
        };
        watches::take(token);
        let still = {
            let list = crate::thread::lock(&WATCHES);
            list.iter().any(|w| w.fd == fd && w.interest == interest)
        };
        if !still && let Some(Ok(set)) = SET.get() {
            // Already fired (one-shot) or the fd closed: nothing to delete.
            let _ = change(*set, fd, interest, libc::EV_DELETE);
        }
    }

    pub(super) fn dispatch() {
        let Some(Ok(set)) = SET.get().filter(|_| watches::armed()) else {
            return;
        };
        // SAFETY: an all-zero kevent array is valid to fill.
        let mut events: [libc::kevent; 32] = unsafe { std::mem::zeroed() };
        let zero = libc::timespec {
            tv_sec: 0,
            tv_nsec: 0,
        };
        // SAFETY: no changes, a live event array of its length, a zero
        // timeout.
        let n = unsafe {
            libc::kevent(
                *set,
                std::ptr::null(),
                0,
                events.as_mut_ptr(),
                events.len() as _,
                &zero,
            )
        };
        let mut wake = Vec::new();
        {
            let mut list = crate::thread::lock(&WATCHES);
            for ev in &events[..usize::try_from(n).unwrap_or(0)] {
                let fd = ev.ident as RawFd;
                let filter = ev.filter;
                watches::fire(&mut list, fd, |i| self::filter(i) == filter, &mut wake);
            }
        }
        for waker in wake {
            waker.wake();
        }
    }
}

#[cfg(any(target_os = "macos", target_os = "ios"))]
mod apple {
    use std::ffi::c_void;

    #[repr(C)]
    struct DispatchObject {
        _opaque: [u8; 0],
    }

    #[repr(C)]
    struct SourceType {
        _opaque: [u8; 0],
    }

    type Source = *mut DispatchObject;
    type Queue = *mut DispatchObject;
    type Function = extern "C" fn(*mut c_void);

    unsafe extern "C" {
        static _dispatch_source_type_read: SourceType;
        fn dispatch_get_global_queue(identifier: isize, flags: usize) -> Queue;
        fn dispatch_source_create(
            kind: *const SourceType,
            handle: usize,
            mask: usize,
            queue: Queue,
        ) -> Source;
        fn dispatch_source_set_event_handler_f(source: Source, handler: Function);
        fn dispatch_resume(object: Source);
    }

    /// `QOS_CLASS_USER_INITIATED`: a ready descriptor resumes a waiting task.
    const QUEUE_QOS: isize = 0x19;

    extern "C" fn on_ready(_context: *mut c_void) {
        super::dispatch();
    }

    /// Read the kqueue through a dispatch source on a global queue: it fires
    /// whenever the kqueue holds events, on whichever thread the system picks,
    /// and the wakers it wakes reach the loop from there.
    pub(super) fn attach(kq: i32) {
        // SAFETY: a read source over a live descriptor that lives for the
        // process, on a global queue; the handler takes no context.
        unsafe {
            let queue = dispatch_get_global_queue(QUEUE_QOS, 0);
            let source = dispatch_source_create(
                &raw const _dispatch_source_type_read,
                kq as usize,
                0,
                queue,
            );
            if source.is_null() {
                return;
            }
            dispatch_source_set_event_handler_f(source, on_ready);
            dispatch_resume(source);
        }
    }
}

#[cfg(windows)]
mod imp {
    use std::ffi::c_void;
    use std::io;
    use std::task::Waker;

    use windows::Win32::Foundation::{HANDLE, INVALID_HANDLE_VALUE, WAIT_OBJECT_0};
    use windows::Win32::System::Threading::{
        INFINITE, RegisterWaitForSingleObject, UnregisterWaitEx, WT_EXECUTEINWAITTHREAD,
        WT_EXECUTEONLYONCE, WaitForSingleObject,
    };

    use super::{Interest, Source};

    /// A registered wait and the waker it owns.
    pub(super) struct Armed {
        wait: HANDLE,
        waker: *mut Waker,
    }

    unsafe extern "system" fn on_signalled(context: *mut c_void, _timed_out: bool) {
        // SAFETY: `context` is the waker `arm` leaked, freed only after
        // `UnregisterWaitEx` has waited this callback out.
        let waker = unsafe { &*context.cast::<Waker>() };
        waker.wake_by_ref();
    }

    pub(super) fn set_fd() -> Option<i32> {
        None
    }

    pub(super) fn ready_now(source: Source, _interest: Interest) -> io::Result<bool> {
        // SAFETY: a zero-timeout wait on the caller's handle.
        let r = unsafe { WaitForSingleObject(HANDLE(source), 0) };
        Ok(r == WAIT_OBJECT_0)
    }

    pub(super) fn arm(
        source: Source,
        _interest: Interest,
        waker: &Waker,
        old: Option<Armed>,
    ) -> io::Result<Armed> {
        if let Some(old) = old {
            disarm(old);
        }
        let waker = Box::into_raw(Box::new(waker.clone()));
        let mut wait = HANDLE::default();
        // SAFETY: `wait` is written on success; the callback and its context
        // outlive the wait, which `disarm` unregisters before freeing.
        let ok = unsafe {
            RegisterWaitForSingleObject(
                &mut wait,
                HANDLE(source),
                Some(on_signalled),
                Some(waker.cast_const().cast()),
                INFINITE,
                WT_EXECUTEONLYONCE | WT_EXECUTEINWAITTHREAD,
            )
        };
        if let Err(e) = ok {
            // SAFETY: the box leaked above; no wait was registered with it.
            drop(unsafe { Box::from_raw(waker) });
            return Err(io::Error::other(e));
        }
        Ok(Armed { wait, waker })
    }

    pub(super) fn disarm(armed: Armed) {
        // SAFETY: unregistering a live wait, blocking until a callback in
        // flight returns, after which nothing reads the waker.
        unsafe {
            let _ = UnregisterWaitEx(armed.wait, Some(INVALID_HANDLE_VALUE));
            drop(Box::from_raw(armed.waker));
        }
    }

    pub(super) fn dispatch() {}
}

#[cfg(not(any(unix, windows)))]
mod imp {
    use std::io;
    use std::task::Waker;

    use super::{Interest, Source};

    pub(super) type Armed = ();

    fn unsupported() -> io::Error {
        io::Error::new(io::ErrorKind::Unsupported, "this target has no descriptors")
    }

    pub(super) fn set_fd() -> Option<i32> {
        None
    }

    pub(super) fn ready_now(_source: Source, _interest: Interest) -> io::Result<bool> {
        Err(unsupported())
    }

    pub(super) fn arm(
        _source: Source,
        _interest: Interest,
        _waker: &Waker,
        _old: Option<Armed>,
    ) -> io::Result<Armed> {
        Err(unsupported())
    }

    pub(super) fn disarm(_armed: Armed) {}

    pub(super) fn dispatch() {}
}

#[cfg(all(test, unix))]
mod tests {
    use super::*;
    use std::os::fd::{AsRawFd, FromRawFd, OwnedFd};
    use std::sync::Arc;
    use std::sync::mpsc;
    use std::task::{Wake, Waker};
    use std::time::Duration;

    struct Signal(mpsc::Sender<()>);

    impl Wake for Signal {
        fn wake(self: Arc<Self>) {
            let _ = self.0.send(());
        }
    }

    fn pipe() -> (OwnedFd, OwnedFd) {
        let mut fds = [0; 2];
        // SAFETY: a writable pair, filled on success.
        assert_eq!(unsafe { libc::pipe(fds.as_mut_ptr()) }, 0);
        // SAFETY: two fresh descriptors nothing else owns.
        unsafe { (OwnedFd::from_raw_fd(fds[0]), OwnedFd::from_raw_fd(fds[1])) }
    }

    fn write_one(fd: &OwnedFd) {
        // SAFETY: one byte from a live local to a live descriptor.
        let n = unsafe { libc::write(fd.as_raw_fd(), b"x".as_ptr().cast(), 1) };
        assert_eq!(n, 1);
    }

    #[test]
    fn data_already_there_is_ready_on_the_first_poll() {
        let (read, write) = pipe();
        write_one(&write);
        let (tx, _rx) = mpsc::channel();
        let waker = Waker::from(Arc::new(Signal(tx)));
        let mut cx = Context::from_waker(&waker);
        let mut ready = std::pin::pin!(readiness(read.as_raw_fd(), Interest::Readable));
        assert!(matches!(ready.as_mut().poll(&mut cx), Poll::Ready(Ok(()))));
        let mut room = std::pin::pin!(readiness(write.as_raw_fd(), Interest::Writable));
        assert!(matches!(room.as_mut().poll(&mut cx), Poll::Ready(Ok(()))));
    }

    #[test]
    fn a_write_later_wakes_the_waiting_task() {
        let (read, write) = pipe();
        let (tx, rx) = mpsc::channel();
        let waker = Waker::from(Arc::new(Signal(tx)));
        let mut cx = Context::from_waker(&waker);
        let mut ready = std::pin::pin!(readiness(read.as_raw_fd(), Interest::Readable));
        assert!(ready.as_mut().poll(&mut cx).is_pending());
        std::thread::spawn(move || {
            std::thread::sleep(Duration::from_millis(20));
            write_one(&write);
            write
        });
        // Apple targets dispatch on their own; elsewhere a loop's wait would
        // see the set turn readable and dispatch, as this does.
        let start = std::time::Instant::now();
        loop {
            dispatch();
            if rx.recv_timeout(Duration::from_millis(5)).is_ok() {
                break;
            }
            assert!(start.elapsed() < Duration::from_secs(5), "never woken");
        }
        assert!(matches!(ready.as_mut().poll(&mut cx), Poll::Ready(Ok(()))));
    }

    #[test]
    fn a_dropped_readiness_is_not_woken() {
        let (read, write) = pipe();
        let (tx, rx) = mpsc::channel();
        let waker = Waker::from(Arc::new(Signal(tx)));
        let mut cx = Context::from_waker(&waker);
        {
            let mut ready = std::pin::pin!(readiness(read.as_raw_fd(), Interest::Readable));
            assert!(ready.as_mut().poll(&mut cx).is_pending());
        }
        write_one(&write);
        for _ in 0..10 {
            dispatch();
            std::thread::sleep(Duration::from_millis(2));
        }
        assert!(rx.try_recv().is_err());
    }

    #[test]
    fn a_closed_descriptor_fails() {
        // A number no descriptor can have: every open one is below the
        // limit. One just closed would do only until a test on another
        // thread opened one in its place.
        let mut limit = libc::rlimit {
            rlim_cur: 0,
            rlim_max: 0,
        };
        // SAFETY: `limit` is a live, writable rlimit.
        assert_eq!(
            unsafe { libc::getrlimit(libc::RLIMIT_NOFILE, &mut limit) },
            0
        );
        let fd = i32::try_from(limit.rlim_cur).unwrap_or(i32::MAX);
        let (tx, _rx) = mpsc::channel();
        let waker = Waker::from(Arc::new(Signal(tx)));
        let mut cx = Context::from_waker(&waker);
        let mut ready = std::pin::pin!(readiness(fd, Interest::Readable));
        assert!(matches!(ready.as_mut().poll(&mut cx), Poll::Ready(Err(_))));
    }
}
