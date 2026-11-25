//! The platform web views, each a `Browser`:
//!
//! - `new(events, settings)`: a web view reporting through `events`, not
//!   yet in a window; `None` where there is none;
//! - `place(place)`: put it where its node is, or hide it;
//! - `load`, `reload`, `stop`, `go(delta)` and `eval(script, done)`;
//! - dropped: taken out of its window and let go.

#[cfg(target_os = "macos")]
mod apple;
#[cfg(target_os = "macos")]
pub(crate) use apple::Browser;

#[cfg(target_os = "ios")]
mod ios;
#[cfg(target_os = "ios")]
pub(crate) use ios::Browser;

#[cfg(all(target_arch = "wasm32", target_os = "unknown"))]
mod web;
#[cfg(all(target_arch = "wasm32", target_os = "unknown"))]
pub(crate) use web::Browser;

#[cfg(target_os = "linux")]
mod linux;
#[cfg(target_os = "linux")]
pub(crate) use linux::Browser;

#[cfg(windows)]
mod windows;
#[cfg(windows)]
pub(crate) use windows::Browser;

#[cfg(target_os = "android")]
mod android;
#[cfg(target_os = "android")]
pub(crate) use android::Browser;

#[cfg(not(any(
    target_os = "macos",
    target_os = "ios",
    target_os = "android",
    target_os = "linux",
    windows,
    all(target_arch = "wasm32", target_os = "unknown")
)))]
mod unsupported;
#[cfg(not(any(
    target_os = "macos",
    target_os = "ios",
    target_os = "android",
    target_os = "linux",
    windows,
    all(target_arch = "wasm32", target_os = "unknown")
)))]
pub(crate) use unsupported::Browser;
