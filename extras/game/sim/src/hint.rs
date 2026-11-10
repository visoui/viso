//! Android's performance hint (ADPF): a session for the simulation thread
//! that reports each tick's work against the tick's budget, so the system
//! raises the clocks before a tick runs late and lowers them when ticks
//! finish early. `APerformanceHint` is NDK API 33; it is looked up in
//! `libandroid.so` at run time, so an older device runs without it.
//!
//! Elsewhere it is nothing.

use core::time::Duration;

/// A hint session for the calling thread, or nothing where there is none.
pub(crate) struct PerformanceHint {
    #[cfg(target_os = "android")]
    session: android::Session,
}

impl PerformanceHint {
    /// A session for the calling thread aiming at `target` a tick; `None`
    /// off Android or below API 33.
    pub(crate) fn open(target: Duration) -> Option<PerformanceHint> {
        #[cfg(target_os = "android")]
        {
            android::Session::open(target).map(|session| PerformanceHint { session })
        }
        #[cfg(not(target_os = "android"))]
        {
            let _ = target;
            None
        }
    }

    /// Reports a tick that took `work`.
    pub(crate) fn report(&mut self, work: Duration) {
        #[cfg(target_os = "android")]
        self.session.report(work);
        #[cfg(not(target_os = "android"))]
        let _ = work;
    }

    /// Aims at `target` a tick from now on: the tick rate changed.
    pub(crate) fn retarget(&mut self, target: Duration) {
        #[cfg(target_os = "android")]
        self.session.retarget(target);
        #[cfg(not(target_os = "android"))]
        let _ = target;
    }
}

#[cfg(target_os = "android")]
mod android {
    use core::ffi::{c_char, c_int, c_void};
    use core::time::Duration;

    const RTLD_NOW: c_int = 2;

    unsafe extern "C" {
        fn dlopen(filename: *const c_char, flag: c_int) -> *mut c_void;
        fn dlsym(handle: *mut c_void, symbol: *const c_char) -> *mut c_void;
        fn gettid() -> i32;
    }

    type GetManager = unsafe extern "C" fn() -> *mut c_void;
    type CreateSession = unsafe extern "C" fn(*mut c_void, *const i32, usize, i64) -> *mut c_void;
    type Report = unsafe extern "C" fn(*mut c_void, i64) -> c_int;
    type Close = unsafe extern "C" fn(*mut c_void);

    /// An open `APerformanceHintSession` and the functions to talk to it.
    pub(super) struct Session {
        session: *mut c_void,
        report: Report,
        update: Report,
        close: Close,
    }

    // SAFETY: the session is the simulation thread's alone; it is never
    // shared, only moved with the thread's state.
    unsafe impl Send for Session {}

    fn nanos(d: Duration) -> i64 {
        i64::try_from(d.as_nanos()).unwrap_or(i64::MAX).max(1)
    }

    impl Session {
        pub(super) fn open(target: Duration) -> Option<Session> {
            // SAFETY: `dlopen` and `dlsym` take NUL-terminated names and
            // return null when the library or symbol is missing; each symbol
            // found is the NDK function of the signature it is cast to
            // (`android/performance_hint.h`, API 33).
            unsafe {
                let lib = dlopen(c"libandroid.so".as_ptr(), RTLD_NOW);
                if lib.is_null() {
                    return None;
                }
                let find = |name: &core::ffi::CStr| {
                    let f = dlsym(lib, name.as_ptr());
                    (!f.is_null()).then_some(f)
                };
                let manager: GetManager =
                    core::mem::transmute(find(c"APerformanceHint_getManager")?);
                let create: CreateSession =
                    core::mem::transmute(find(c"APerformanceHint_createSession")?);
                let report: Report =
                    core::mem::transmute(find(c"APerformanceHint_reportActualWorkDuration")?);
                let update: Report =
                    core::mem::transmute(find(c"APerformanceHint_updateTargetWorkDuration")?);
                let close: Close = core::mem::transmute(find(c"APerformanceHint_closeSession")?);
                let manager = manager();
                if manager.is_null() {
                    return None;
                }
                let tid = gettid();
                let session = create(manager, &tid, 1, nanos(target));
                (!session.is_null()).then_some(Session {
                    session,
                    report,
                    update,
                    close,
                })
            }
        }

        pub(super) fn report(&mut self, work: Duration) {
            // SAFETY: the session is open until drop; the call takes it and a
            // positive duration.
            unsafe {
                (self.report)(self.session, nanos(work));
            }
        }

        pub(super) fn retarget(&mut self, target: Duration) {
            // SAFETY: as `report`.
            unsafe {
                (self.update)(self.session, nanos(target));
            }
        }
    }

    impl Drop for Session {
        fn drop(&mut self) {
            // SAFETY: the session is open and closed once, here.
            unsafe { (self.close)(self.session) }
        }
    }
}
