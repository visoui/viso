//! An Objective-C exception no Objective-C code catches, ended as an
//! Objective-C app ends one: handed to the handler the app set with
//! `NSSetUncaughtExceptionHandler`, such as a crash reporter's, then logged
//! and aborted. Without this, the Rust frames between the throw and the run
//! loop would abort at once on the foreign exception, and no handler would
//! hear of it.

use std::ffi::c_void;
use std::panic::AssertUnwindSafe;

use objc2::exception::Exception;
use objc2::rc::Retained;

unsafe extern "C-unwind" {
    fn NSGetUncaughtExceptionHandler() -> *mut c_void;
}

type Handler = unsafe extern "C-unwind" fn(*mut c_void);

/// Runs `f`, ending the app as above if an Objective-C exception escapes it.
/// A Rust panic passes through unchanged.
pub(crate) fn uncaught_ends_app<R>(f: impl FnOnce() -> R) -> R {
    match objc2::exception::catch(AssertUnwindSafe(f)) {
        Ok(value) => value,
        Err(exception) => end(exception),
    }
}

fn end(exception: Option<Retained<Exception>>) -> ! {
    if let Some(exception) = &exception {
        // SAFETY: Foundation's getter, which only reads the handler set.
        let handler = unsafe { NSGetUncaughtExceptionHandler() };
        if !handler.is_null() {
            // SAFETY: what Foundation stores is a handler of this type, which
            // it calls with the exception as it would for one it caught.
            unsafe {
                let handler = std::mem::transmute::<*mut c_void, Handler>(handler);
                handler(Retained::as_ptr(exception).cast_mut().cast());
            }
        }
        eprintln!("*** Terminating app due to uncaught exception {exception:?}");
    }
    std::process::abort()
}
