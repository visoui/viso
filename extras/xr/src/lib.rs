//! OpenXR headsets on the GLES backend.
//!
//! [`Xr::new`] opens a session on the headset the device's runtime knows,
//! bound to the backend's EGL context. Each loop, [`Xr::begin_frame`] waits
//! for the runtime's next frame and hands back each eye: its pose, its
//! off-centre frustum, the [`Camera`](viso_render::scene3d::Camera) through
//! both, and the swapchain image to draw it into, an ordinary texture of
//! the backend. Draw the scene into each with a renderer made for
//! [`Xr::format`], or both at once into [`XrFrame::views`] where the device
//! draws two views a pass, then [`Xr::end_frame`] shows them.
//!
//! [`Xr::input`] holds the controllers (poses, trigger, grip, thumbstick,
//! buttons) of the common profiles and, where the runtime tracks them, the
//! hands' joints; [`Xr::vibrate`] pulses a controller. Passthrough is the
//! runtime's camera layer (`XR_FB_passthrough`) or the display's own
//! blending ([`Xr::set_passthrough`]).
//!
//! The loader is opened at run time: a build runs where no runtime is, and
//! [`Xr::new`] tells it so. Off Linux and Android only the pose maths is
//! here.

pub mod pose;

#[cfg(any(target_os = "linux", target_os = "android"))]
mod input;
#[cfg(any(target_os = "linux", target_os = "android"))]
mod session;
#[cfg(any(target_os = "linux", target_os = "android"))]
#[allow(clippy::all)]
mod sys;
#[cfg(all(test, not(any(target_os = "linux", target_os = "android"))))]
#[path = "sys.rs"]
#[allow(clippy::all, unused)]
mod sys;

pub use pose::{Fov, Pose, eye_camera};

#[cfg(any(target_os = "linux", target_os = "android"))]
pub use input::{Controller, Hand, HandJoints, Input, JOINTS, Joint};
#[cfg(any(target_os = "linux", target_os = "android"))]
pub use session::{
    AndroidContext, Eye, Passthrough, SessionState, Tracking, Xr, XrError, XrFrame, XrOptions,
};
