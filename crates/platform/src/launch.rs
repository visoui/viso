//! The variables an app was launched with, by name: what the launcher
//! passes an app the way the platform passes it.
//!
//! - The desktop and iOS: the process environment (`simctl launch` sets the
//!   app's environment on the simulator).
//! - Android: the string extras of the intent that started the activity.
//! - The web: the members of the page's `visoLaunch` object, which the page
//!   sets before the app loads.

/// The launch variable `name`, if the app was launched with it.
pub fn launch_var(name: &str) -> Option<String> {
    #[cfg(target_os = "android")]
    {
        crate::backend::android::launch_var(name)
    }
    #[cfg(all(target_arch = "wasm32", target_os = "unknown"))]
    {
        crate::backend::web::launch_var(name)
    }
    #[cfg(not(any(
        target_os = "android",
        all(target_arch = "wasm32", target_os = "unknown")
    )))]
    {
        std::env::var(name).ok()
    }
}

/// Tells the platform the app's run has ended and left the process as it
/// found it: the framework reset what it keeps per run, so a later launch
/// may run in this process as the first did. On Android, finishing the
/// activity then keeps the process, and the next launch is a warm start;
/// elsewhere nothing changes. A run a request to terminate ended ends the
/// process here, as the request would have ([`crate::termination`]).
pub fn run_ended() {
    #[cfg(target_os = "android")]
    crate::backend::android::run_ended();
    crate::watchdog::end_run();
    crate::termination::finish();
}

#[cfg(test)]
mod tests {
    #[test]
    fn a_desktop_launch_variable_is_the_environment() {
        assert_eq!(super::launch_var("VISO_NO_SUCH_LAUNCH_VARIABLE"), None);
        assert_eq!(
            super::launch_var("PATH"),
            std::env::var("PATH").ok(),
            "the process environment"
        );
    }
}
