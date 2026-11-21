//! OpenXR headsets on the GLES or the Vulkan backend.
//!
//! [`Xr::new`] opens a session on the headset the device's runtime knows,
//! bound to a GLES backend's EGL context; [`Xr::new_vulkan`] opens one with
//! a Vulkan backend whose instance and device the runtime makes
//! (`XR_KHR_vulkan_enable2`), and hands the backend back. Each loop,
//! [`Xr::begin_frame`] waits for the runtime's next frame and hands back
//! each eye: its pose, its off-centre frustum, the
//! [`Camera`](viso_render::scene3d::Camera) through both, and the swapchain
//! image to draw it into, an ordinary texture of the backend. Draw the
//! scene into each with a renderer made for [`Xr::format`], or both at once
//! into [`XrFrame::views`] where the device draws two views a pass, then
//! [`Xr::end_frame`] shows them.
//!
//! Where the runtime takes depth (`XR_KHR_composition_layer_depth`), each
//! eye has a depth image too ([`Eye::depth`]): the renderer draws the
//! scene's depth into it, and the compositor reprojects by it.
//!
//! A [`Panel`] is a flat rectangle in the world showing a view drawn into
//! its own image ([`Xr::add_panel`]), composited as a quad of its own so it
//! stays sharp. The controllers' aim rays and the hands' pointing and
//! pinching touch it: [`Xr::panel_events`] are the pointer moves, presses
//! and releases at its pixels, and [`Xr::aim`] where each pointer meets it.
//!
//! [`Xr::input`] holds the controllers (poses, trigger, grip, thumbstick,
//! buttons) of the common profiles and, where the runtime tracks them, the
//! hands' joints; [`Xr::vibrate`] pulses a controller. Passthrough is the
//! runtime's camera layer (`XR_FB_passthrough`) or the display's own
//! blending ([`Xr::set_passthrough`]).
//!
//! The loader is opened at run time: a build runs where no runtime is, and
//! [`Xr::new`] tells it so. Off Linux and Android only the pose and panel
//! maths is here.

pub mod input;
pub mod panel;
pub mod pose;

#[cfg(any(target_os = "linux", target_os = "android"))]
mod actions;
#[cfg(any(target_os = "linux", target_os = "android"))]
mod graphics;
#[cfg(any(target_os = "linux", target_os = "android"))]
mod session;
#[cfg(any(target_os = "linux", target_os = "android"))]
#[allow(clippy::all)]
mod sys;
#[cfg(all(test, not(any(target_os = "linux", target_os = "android"))))]
#[path = "sys.rs"]
#[allow(clippy::all, unused)]
mod sys;

pub use input::{Controller, Hand, HandJoints, Input, JOINTS, Joint};
pub use panel::{Aim, Hit, Panel, PanelEvent, PanelId, PanelPointers, PointerKind, ray_along};
pub use pose::{Fov, Pose, depth_distances, eye_camera};
pub use viso_math::Ray;

#[cfg(any(target_os = "linux", target_os = "android"))]
pub use graphics::XrBackend;
#[cfg(any(target_os = "linux", target_os = "android"))]
pub use session::{
    AndroidContext, Eye, PanelTarget, Passthrough, SessionState, Tracking, Xr, XrError, XrFrame,
    XrOptions,
};
