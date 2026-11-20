//! A headset session on the GLES backend: the runtime's loader opened at
//! run time, an instance and session bound to the backend's EGL context, a
//! swapchain per eye whose images the renderer draws into as textures, the
//! frame loop the runtime paces, and the composition: the eyes' projection
//! layer over the passthrough's.

use std::collections::HashSet;
use std::ffi::{CString, c_char, c_void};
use std::fmt;

use viso_gpu::{Gles3Backend, GpuBackend, TextureFormat, TextureId};
use viso_render::scene3d::Camera;

use crate::input::{Actions, Hand, Input, xr_pose};
use crate::pose::{Fov, Pose, eye_camera};
use crate::sys::*;

/// What went wrong opening or running a session.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum XrError {
    /// No OpenXR loader on the device, or not a working one.
    Loader(String),
    /// The runtime knows no headset: none is plugged in or switched on yet.
    NoHeadset,
    /// The runtime lacks an extension or format a session needs.
    Missing(&'static str),
    /// A runtime call failed with this `XrResult`.
    Call { call: &'static str, result: i32 },
}

impl fmt::Display for XrError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            XrError::Loader(e) => write!(f, "no OpenXR loader: {e}"),
            XrError::NoHeadset => f.write_str("no headset"),
            XrError::Missing(what) => write!(f, "the OpenXR runtime lacks {what}"),
            XrError::Call { call, result } => write!(f, "{call} failed: XrResult {result}"),
        }
    }
}

impl std::error::Error for XrError {}

/// `r`, a success code, or the error `call` failed with.
pub(crate) fn check(call: &'static str, r: XrResult) -> Result<XrResult, XrError> {
    if r >= 0 {
        Ok(r)
    } else {
        Err(XrError::Call { call, result: r })
    }
}

/// Where the session's origin is.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum Tracking {
    /// Room scale: the origin on the floor at the play area's centre (the
    /// local space where the runtime has no stage).
    #[default]
    Stage,
    /// Seated: the origin where the head was when the session began.
    Local,
}

/// The JVM and the activity the Android loader finds the runtime through.
#[derive(Debug, Clone, Copy)]
pub struct AndroidContext {
    pub vm: *mut c_void,
    pub activity: *mut c_void,
}

/// What a session asks of the runtime.
#[derive(Debug, Clone)]
pub struct XrOptions {
    pub app_name: String,
    pub tracking: Tracking,
    /// Track the hands' joints (`XR_EXT_hand_tracking`) where the runtime
    /// can.
    pub hands: bool,
    /// Make passthrough available ([`Xr::set_passthrough`]).
    pub passthrough: bool,
    /// The eyes' near plane, in metres.
    pub near: f32,
    /// On Android, required.
    pub android: Option<AndroidContext>,
}

impl Default for XrOptions {
    fn default() -> XrOptions {
        XrOptions {
            app_name: "Viso".into(),
            tracking: Tracking::Stage,
            hands: true,
            passthrough: true,
            near: 0.05,
            android: None,
        }
    }
}

/// The session's lifecycle, as the runtime moves it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SessionState {
    /// Waiting for the headset to be ready.
    Idle,
    /// Running, its frames not shown yet.
    Synchronized,
    /// Shown, without input (a system menu over it).
    Visible,
    /// Shown, with input.
    Focused,
    /// Ended by the runtime or [`Xr::request_exit`]: close the session.
    Exiting,
}

/// How the passthrough shows.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Passthrough {
    /// None on this device.
    Unavailable,
    /// The camera's picture as a layer under the eyes' (`XR_FB_passthrough`).
    Layer,
    /// The world through the display's alpha (`ALPHA_BLEND`).
    AlphaBlend,
    /// The world through an additive display (`ADDITIVE`): black is clear.
    Additive,
}

/// One eye of a frame: where it is, what it sees, the texture to draw it
/// into.
#[derive(Debug, Clone, Copy)]
pub struct Eye {
    pub pose: Pose,
    pub fov: Fov,
    /// The camera at `pose` through `fov`.
    pub camera: Camera,
    /// This frame's swapchain image, `size` texels, in [`Xr::format`].
    pub target: TextureId,
    pub size: [u32; 2],
}

/// A frame the runtime will show: draw each eye into its target, then hand
/// it to [`Xr::end_frame`].
#[derive(Debug, Clone)]
pub struct XrFrame {
    /// When the frame is predicted to be shown, in the runtime's clock,
    /// nanoseconds.
    pub time: i64,
    /// The time between frames, nanoseconds.
    pub period: i64,
    pub eyes: Vec<Eye>,
    /// The eyes' targets as the two layers of one array, where the device
    /// draws two views a pass: [`Renderer::render_views_to_texture`] draws
    /// a stereo frame into both at once. Each eye's `target` is its layer.
    ///
    /// [`Renderer::render_views_to_texture`]: viso_render::Renderer::render_views_to_texture
    pub views: Option<TextureId>,
}

/// A swapchain, an eye's or both eyes' as the layers of an array, and its
/// images as the backend's textures.
struct Chain {
    swapchain: XrSwapchain,
    width: u32,
    height: u32,
    /// One, or two: a layer an eye.
    layers: u32,
    images: Vec<TextureId>,
}

/// A headset session.
pub struct Xr {
    fns: Fns,
    instance: XrInstance,
    session: XrSession,
    space: XrSpace,
    chains: Vec<Chain>,
    /// How many eyes the headset shows.
    eyes: usize,
    format: TextureFormat,
    blend_modes: Vec<i32>,
    actions: Actions,
    input: Input,
    passthrough: Passthrough,
    fb: Option<(XrPassthroughFB, XrPassthroughLayerFB)>,
    passthrough_on: bool,
    state: i32,
    running: bool,
    exiting: bool,
    near: f32,
    _loader: libloading::Library,
}

#[cfg(target_os = "android")]
const LOADERS: &[&str] = &["libopenxr_loader.so"];
#[cfg(not(target_os = "android"))]
const LOADERS: &[&str] = &["libopenxr_loader.so.1", "libopenxr_loader.so"];

/// `name`'s entry point before there is an instance.
fn global(
    get: PFN_xrGetInstanceProcAddr,
    name: &str,
) -> Result<unsafe extern "system" fn(), XrError> {
    let c = CString::new(name).expect("no NUL");
    let mut f: PFN_xrVoidFunction = None;
    // SAFETY: `c` is NUL-terminated; `f` is written by the loader.
    unsafe { get(NULL_HANDLE, c.as_ptr(), &mut f) };
    f.ok_or_else(|| XrError::Loader(format!("no {name}")))
}

/// Each extension's name the runtime offers.
fn extensions(get: PFN_xrGetInstanceProcAddr) -> Result<HashSet<String>, XrError> {
    type Enumerate = unsafe extern "system" fn(
        *const c_char,
        u32,
        *mut u32,
        *mut XrExtensionProperties,
    ) -> XrResult;
    // SAFETY: the loader's entry point of this name has this signature.
    let enumerate: Enumerate = unsafe {
        core::mem::transmute::<unsafe extern "system" fn(), Enumerate>(global(
            get,
            "xrEnumerateInstanceExtensionProperties",
        )?)
    };
    let mut n = 0;
    // SAFETY: a count query: no layer name, no output array.
    check("xrEnumerateInstanceExtensionProperties", unsafe {
        enumerate(core::ptr::null(), 0, &mut n, core::ptr::null_mut())
    })?;
    let blank = XrExtensionProperties {
        ty: XR_TYPE_EXTENSION_PROPERTIES,
        next: core::ptr::null_mut(),
        extensionName: [0; XR_MAX_EXTENSION_NAME_SIZE],
        extensionVersion: 0,
    };
    let mut props = vec![blank; n as usize];
    // SAFETY: `props` holds `n` typed entries.
    check("xrEnumerateInstanceExtensionProperties", unsafe {
        enumerate(core::ptr::null(), n, &mut n, props.as_mut_ptr())
    })?;
    Ok(props[..n as usize]
        .iter()
        .map(|p| from_c_name(&p.extensionName))
        .collect())
}

/// Each element a two-call enumeration yields, `blank` filling the array.
fn enumerate<T: Copy>(
    call: &'static str,
    blank: T,
    mut f: impl FnMut(u32, &mut u32, *mut T) -> XrResult,
) -> Result<Vec<T>, XrError> {
    let mut n = 0;
    check(call, f(0, &mut n, core::ptr::null_mut()))?;
    let mut out = vec![blank; n as usize];
    check(call, f(n, &mut n, out.as_mut_ptr()))?;
    out.truncate(n as usize);
    Ok(out)
}

fn xr_fov(f: &XrFovf) -> Fov {
    Fov {
        left: f.angleLeft,
        right: f.angleRight,
        down: f.angleDown,
        up: f.angleUp,
    }
}

impl Xr {
    /// A session on the headset the runtime knows, drawn with `gpu`.
    pub fn new(gpu: &mut Gles3Backend, options: &XrOptions) -> Result<Xr, XrError> {
        let mut errors = Vec::new();
        let loader = LOADERS
            .iter()
            // SAFETY: the OpenXR loader runs no initialiser with
            // requirements on its caller.
            .find_map(|name| match unsafe { libloading::Library::new(name) } {
                Ok(l) => Some(l),
                Err(e) => {
                    errors.push(e.to_string());
                    None
                }
            })
            .ok_or_else(|| XrError::Loader(errors.join("; ")))?;
        // SAFETY: the loader exports this entry point with this signature.
        let get: PFN_xrGetInstanceProcAddr = unsafe {
            *loader
                .get::<PFN_xrGetInstanceProcAddr>(b"xrGetInstanceProcAddr\0")
                .map_err(|e| XrError::Loader(e.to_string()))?
        };
        if let Some(a) = options.android {
            type Init = unsafe extern "system" fn(*const XrLoaderInitInfoAndroidKHR) -> XrResult;
            // SAFETY: the loader's entry point of this name has this
            // signature.
            let init: Init = unsafe {
                core::mem::transmute::<unsafe extern "system" fn(), Init>(global(
                    get,
                    "xrInitializeLoaderKHR",
                )?)
            };
            let info = XrLoaderInitInfoAndroidKHR {
                ty: XR_TYPE_LOADER_INIT_INFO_ANDROID_KHR,
                next: core::ptr::null(),
                applicationVM: a.vm,
                applicationContext: a.activity,
            };
            // SAFETY: `info` carries the caller's VM and activity.
            check("xrInitializeLoaderKHR", unsafe { init(&info) })?;
        }
        let offered = extensions(get)?;
        let mut wanted: Vec<&'static str> = vec!["XR_KHR_opengl_es_enable"];
        if cfg!(target_os = "android") {
            wanted.push("XR_KHR_android_create_instance");
        } else {
            wanted.push("XR_MNDX_egl_enable");
        }
        if let Some(w) = wanted.iter().find(|w| !offered.contains(**w)) {
            return Err(XrError::Missing(w));
        }
        let hand_ext = options.hands && offered.contains("XR_EXT_hand_tracking");
        let fb_ext = options.passthrough && offered.contains("XR_FB_passthrough");
        if hand_ext {
            wanted.push("XR_EXT_hand_tracking");
        }
        if fb_ext {
            wanted.push("XR_FB_passthrough");
        }
        let names: Vec<CString> = wanted
            .iter()
            .map(|w| CString::new(*w).expect("no NUL"))
            .collect();
        let pointers: Vec<*const c_char> = names.iter().map(|n| n.as_ptr()).collect();
        let android = options.android.map(|a| XrInstanceCreateInfoAndroidKHR {
            ty: XR_TYPE_INSTANCE_CREATE_INFO_ANDROID_KHR,
            next: core::ptr::null(),
            applicationVM: a.vm,
            applicationActivity: a.activity,
        });
        let info = XrInstanceCreateInfo {
            ty: XR_TYPE_INSTANCE_CREATE_INFO,
            next: android.as_ref().map_or(core::ptr::null(), |a| {
                (a as *const XrInstanceCreateInfoAndroidKHR).cast()
            }),
            createFlags: 0,
            applicationInfo: XrApplicationInfo {
                applicationName: c_name(&options.app_name),
                applicationVersion: 1,
                engineName: c_name("Viso"),
                engineVersion: 1,
                apiVersion: xr_make_version(1, 0, 0),
            },
            enabledApiLayerCount: 0,
            enabledApiLayerNames: core::ptr::null(),
            enabledExtensionCount: pointers.len() as u32,
            enabledExtensionNames: pointers.as_ptr(),
        };
        type Create =
            unsafe extern "system" fn(*const XrInstanceCreateInfo, *mut XrInstance) -> XrResult;
        // SAFETY: the loader's entry point of this name has this signature.
        let create: Create = unsafe {
            core::mem::transmute::<unsafe extern "system" fn(), Create>(global(
                get,
                "xrCreateInstance",
            )?)
        };
        let mut instance = NULL_HANDLE;
        // SAFETY: `info` and the names it points at outlive the call.
        check("xrCreateInstance", unsafe { create(&info, &mut instance) })?;
        // SAFETY: `instance` was just made through `get`.
        let fns = match unsafe { Fns::load(get, instance, OPTIONAL) } {
            Ok(f) => f,
            Err(name) => {
                return Err(XrError::Loader(format!("no {name}")));
            }
        };
        // From here the instance is destroyed on failure.
        let mut partial = Partial {
            fns,
            instance,
            session: NULL_HANDLE,
        };
        let system_info = XrSystemGetInfo {
            ty: XR_TYPE_SYSTEM_GET_INFO,
            next: core::ptr::null(),
            formFactor: XR_FORM_FACTOR_HEAD_MOUNTED_DISPLAY,
        };
        let mut system = 0;
        // SAFETY: `system_info` is filled in; `system` is written.
        match unsafe { (fns.xrGetSystem)(instance, &system_info, &mut system) } {
            XR_ERROR_FORM_FACTOR_UNAVAILABLE => return Err(XrError::NoHeadset),
            r => check("xrGetSystem", r)?,
        };
        let mut passthrough_props = XrSystemPassthroughPropertiesFB {
            ty: XR_TYPE_SYSTEM_PASSTHROUGH_PROPERTIES_FB,
            next: core::ptr::null(),
            supportsPassthrough: 0,
        };
        let mut hand_props = XrSystemHandTrackingPropertiesEXT {
            ty: XR_TYPE_SYSTEM_HAND_TRACKING_PROPERTIES_EXT,
            next: if fb_ext {
                (&mut passthrough_props as *mut XrSystemPassthroughPropertiesFB).cast()
            } else {
                core::ptr::null_mut()
            },
            supportsHandTracking: 0,
        };
        let mut props = XrSystemProperties {
            ty: XR_TYPE_SYSTEM_PROPERTIES,
            next: if hand_ext {
                (&mut hand_props as *mut XrSystemHandTrackingPropertiesEXT).cast()
            } else if fb_ext {
                (&mut passthrough_props as *mut XrSystemPassthroughPropertiesFB).cast()
            } else {
                core::ptr::null_mut()
            },
            systemId: 0,
            vendorId: 0,
            systemName: [0; XR_MAX_SYSTEM_NAME_SIZE],
            graphicsProperties: XrSystemGraphicsProperties::default(),
            trackingProperties: XrSystemTrackingProperties::default(),
        };
        // SAFETY: `props` and the chain it carries are typed as the
        // extensions enabled declare them and outlive the call.
        check("xrGetSystemProperties", unsafe {
            (fns.xrGetSystemProperties)(instance, system, &mut props)
        })?;
        let hands = hand_ext && hand_props.supportsHandTracking != 0;
        let fb = fb_ext && passthrough_props.supportsPassthrough != 0;
        let view_blank = XrViewConfigurationView {
            ty: XR_TYPE_VIEW_CONFIGURATION_VIEW,
            next: core::ptr::null_mut(),
            recommendedImageRectWidth: 0,
            maxImageRectWidth: 0,
            recommendedImageRectHeight: 0,
            maxImageRectHeight: 0,
            recommendedSwapchainSampleCount: 0,
            maxSwapchainSampleCount: 0,
        };
        let stereo = XR_VIEW_CONFIGURATION_TYPE_PRIMARY_STEREO;
        let views = enumerate(
            "xrEnumerateViewConfigurationViews",
            view_blank,
            |cap, n, out| {
                // SAFETY: `out` holds `cap` typed entries, or is null for a count.
                unsafe {
                    (fns.xrEnumerateViewConfigurationViews)(instance, system, stereo, cap, n, out)
                }
            },
        )?;
        let blend_modes = enumerate("xrEnumerateEnvironmentBlendModes", 0, |cap, n, out| {
            // SAFETY: as above.
            unsafe { (fns.xrEnumerateEnvironmentBlendModes)(instance, system, stereo, cap, n, out) }
        })?;
        let mut requirements = XrGraphicsRequirementsOpenGLESKHR {
            ty: XR_TYPE_GRAPHICS_REQUIREMENTS_OPENGL_ES_KHR,
            next: core::ptr::null_mut(),
            minApiVersionSupported: 0,
            maxApiVersionSupported: 0,
        };
        // A runtime asks for the requirements to be read before a session.
        // SAFETY: `requirements` is written.
        let _ = unsafe {
            (fns.xrGetOpenGLESGraphicsRequirementsKHR)(instance, system, &mut requirements)
        };
        let egl = gpu.egl_binding();
        let mndx = XrGraphicsBindingEGLMNDX {
            ty: XR_TYPE_GRAPHICS_BINDING_EGL_MNDX,
            next: core::ptr::null(),
            getProcAddress: egl.get_proc_address,
            display: egl.display,
            config: egl.config,
            context: egl.context,
        };
        let android_binding = XrGraphicsBindingOpenGLESAndroidKHR {
            ty: XR_TYPE_GRAPHICS_BINDING_OPENGL_ES_ANDROID_KHR,
            next: core::ptr::null(),
            display: egl.display,
            config: egl.config,
            context: egl.context,
        };
        let session_info = XrSessionCreateInfo {
            ty: XR_TYPE_SESSION_CREATE_INFO,
            next: if cfg!(target_os = "android") {
                (&android_binding as *const XrGraphicsBindingOpenGLESAndroidKHR).cast()
            } else {
                (&mndx as *const XrGraphicsBindingEGLMNDX).cast()
            },
            createFlags: 0,
            systemId: system,
        };
        let mut session = NULL_HANDLE;
        // SAFETY: the binding names the backend's live display, config and
        // context, current on this thread.
        let made = unsafe { (fns.xrCreateSession)(instance, &session_info, &mut session) };
        gpu.forget_current();
        check("xrCreateSession", made)?;
        partial.session = session;
        let space = {
            let make = |kind: i32| {
                let info = XrReferenceSpaceCreateInfo {
                    ty: XR_TYPE_REFERENCE_SPACE_CREATE_INFO,
                    next: core::ptr::null(),
                    referenceSpaceType: kind,
                    poseInReferenceSpace: XrPosef::default(),
                };
                let mut s = NULL_HANDLE;
                // SAFETY: `info` is filled in; `s` is written.
                let r = unsafe { (fns.xrCreateReferenceSpace)(session, &info, &mut s) };
                check("xrCreateReferenceSpace", r).map(|_| s)
            };
            match options.tracking {
                Tracking::Stage => make(XR_REFERENCE_SPACE_TYPE_STAGE)
                    .or_else(|_| make(XR_REFERENCE_SPACE_TYPE_LOCAL))?,
                Tracking::Local => make(XR_REFERENCE_SPACE_TYPE_LOCAL)?,
            }
        };
        let formats = enumerate("xrEnumerateSwapchainFormats", 0i64, |cap, n, out| {
            // SAFETY: `out` holds `cap` entries, or is null for a count.
            unsafe { (fns.xrEnumerateSwapchainFormats)(session, cap, n, out) }
        })?;
        let (gl_format, format) = if formats.contains(&GL_SRGB8_ALPHA8) {
            (GL_SRGB8_ALPHA8, TextureFormat::Rgba8UnormSrgb)
        } else if formats.contains(&GL_RGBA8) {
            (GL_RGBA8, TextureFormat::Rgba8Unorm)
        } else {
            return Err(XrError::Missing("an RGBA8 swapchain format"));
        };
        // A swapchain of `width × height` images of `layers` layers.
        let chain = |gpu: &mut Gles3Backend, width: u32, height: u32, layers: u32| {
            let info = XrSwapchainCreateInfo {
                ty: XR_TYPE_SWAPCHAIN_CREATE_INFO,
                next: core::ptr::null(),
                createFlags: 0,
                usageFlags: XR_SWAPCHAIN_USAGE_COLOR_ATTACHMENT_BIT
                    | XR_SWAPCHAIN_USAGE_SAMPLED_BIT,
                format: gl_format,
                sampleCount: 1,
                width,
                height,
                faceCount: 1,
                arraySize: layers,
                mipCount: 1,
            };
            let mut swapchain = NULL_HANDLE;
            gpu.egl_binding();
            // SAFETY: `info` is filled in; the backend's context is current.
            let made = unsafe { (fns.xrCreateSwapchain)(session, &info, &mut swapchain) };
            gpu.forget_current();
            check("xrCreateSwapchain", made)?;
            let blank = XrSwapchainImageOpenGLESKHR {
                ty: XR_TYPE_SWAPCHAIN_IMAGE_OPENGL_ES_KHR,
                next: core::ptr::null_mut(),
                image: 0,
            };
            let images = enumerate("xrEnumerateSwapchainImages", blank, |cap, n, out| {
                // SAFETY: `out` holds `cap` GLES image entries, the type a
                // GLES session's swapchain enumerates.
                unsafe { (fns.xrEnumerateSwapchainImages)(swapchain, cap, n, out) }
            })?;
            let images = images
                .iter()
                .map(|i| match layers {
                    1 => gpu.adopt_gl_texture(i.image, width, height, format),
                    _ => gpu.adopt_gl_texture_array(i.image, width, height, format, layers),
                })
                .collect();
            Ok::<_, XrError>(Chain {
                swapchain,
                width,
                height,
                layers,
                images,
            })
        };
        let size = |v: &XrViewConfigurationView| {
            (v.recommendedImageRectWidth, v.recommendedImageRectHeight)
        };
        // Both eyes in one array where the device draws them in one pass
        // and the runtime makes one; else a swapchain an eye.
        let shared = gpu.caps().multiview && views.len() == 2 && size(&views[0]) == size(&views[1]);
        let one = if shared {
            let (w, h) = size(&views[0]);
            chain(gpu, w, h, 2).ok()
        } else {
            None
        };
        let chains = match one {
            Some(chain) => vec![chain],
            None => views
                .iter()
                .map(|v| {
                    let (w, h) = size(v);
                    chain(gpu, w, h, 1)
                })
                .collect::<Result<_, _>>()?,
        };
        let actions = Actions::new(&fns, instance, session, hands)?;
        let passthrough_layer = if fb {
            let info = XrPassthroughCreateInfoFB {
                ty: XR_TYPE_PASSTHROUGH_CREATE_INFO_FB,
                next: core::ptr::null(),
                flags: 0,
            };
            let mut p = NULL_HANDLE;
            // SAFETY: `info` is filled in; `p` is written.
            check("xrCreatePassthroughFB", unsafe {
                (fns.xrCreatePassthroughFB)(session, &info, &mut p)
            })?;
            let info = XrPassthroughLayerCreateInfoFB {
                ty: XR_TYPE_PASSTHROUGH_LAYER_CREATE_INFO_FB,
                next: core::ptr::null(),
                passthrough: p,
                flags: 0,
                purpose: XR_PASSTHROUGH_LAYER_PURPOSE_RECONSTRUCTION_FB,
            };
            let mut layer = NULL_HANDLE;
            // SAFETY: as above.
            check("xrCreatePassthroughLayerFB", unsafe {
                (fns.xrCreatePassthroughLayerFB)(session, &info, &mut layer)
            })?;
            Some((p, layer))
        } else {
            None
        };
        let passthrough = if passthrough_layer.is_some() {
            Passthrough::Layer
        } else if !options.passthrough {
            Passthrough::Unavailable
        } else if blend_modes.contains(&XR_ENVIRONMENT_BLEND_MODE_ALPHA_BLEND) {
            Passthrough::AlphaBlend
        } else if blend_modes.contains(&XR_ENVIRONMENT_BLEND_MODE_ADDITIVE) {
            Passthrough::Additive
        } else {
            Passthrough::Unavailable
        };
        std::mem::forget(partial);
        Ok(Xr {
            fns,
            instance,
            session,
            space,
            chains,
            eyes: views.len(),
            format,
            blend_modes,
            actions,
            input: Input::default(),
            passthrough,
            fb: passthrough_layer,
            passthrough_on: false,
            state: XR_SESSION_STATE_IDLE,
            running: false,
            exiting: false,
            near: options.near,
            _loader: loader,
        })
    }

    /// The eyes' targets' format: a renderer drawing into them is made
    /// for it.
    pub fn format(&self) -> TextureFormat {
        self.format
    }

    /// Each eye's target size.
    pub fn eye_sizes(&self) -> Vec<[u32; 2]> {
        (0..self.eyes)
            .map(|k| {
                let c = &self.chains[self.chain_of(k).0];
                [c.width, c.height]
            })
            .collect()
    }

    /// The chain eye `k` is drawn into, and its layer there.
    fn chain_of(&self, k: usize) -> (usize, u32) {
        match self.chains.as_slice() {
            [one] if one.layers > 1 => (0, k as u32),
            _ => (k, 0),
        }
    }

    /// The controllers and hands as of the last [`Xr::begin_frame`].
    pub fn input(&self) -> &Input {
        &self.input
    }

    pub fn state(&self) -> SessionState {
        match self.state {
            _ if self.exiting => SessionState::Exiting,
            XR_SESSION_STATE_SYNCHRONIZED => SessionState::Synchronized,
            XR_SESSION_STATE_VISIBLE => SessionState::Visible,
            XR_SESSION_STATE_FOCUSED => SessionState::Focused,
            XR_SESSION_STATE_EXITING | XR_SESSION_STATE_LOSS_PENDING => SessionState::Exiting,
            _ => SessionState::Idle,
        }
    }

    /// How this device shows passthrough, if at all.
    pub fn passthrough(&self) -> Passthrough {
        self.passthrough
    }

    /// Shows the world around the user behind the eyes' layer, or stops,
    /// where the device can; whether it shows. With it on, what the eyes
    /// draw clear (alpha 0, or black on an additive display) shows the
    /// world: clear the targets so.
    pub fn set_passthrough(&mut self, on: bool) -> bool {
        if self.passthrough == Passthrough::Unavailable {
            return false;
        }
        if let Some((p, layer)) = self.fb
            && on != self.passthrough_on
        {
            // SAFETY: the passthrough and its layer are this session's.
            let r = unsafe {
                if on {
                    let r = (self.fns.xrPassthroughStartFB)(p);
                    if r >= 0 {
                        (self.fns.xrPassthroughLayerResumeFB)(layer)
                    } else {
                        r
                    }
                } else {
                    (self.fns.xrPassthroughPauseFB)(p)
                }
            };
            if r < 0 {
                return self.passthrough_on;
            }
        }
        self.passthrough_on = on;
        on
    }

    /// A haptic pulse on `hand`'s controller: `amplitude` 0 to 1 for
    /// `seconds`, at `frequency` Hz or the runtime's own.
    pub fn vibrate(
        &mut self,
        hand: Hand,
        amplitude: f32,
        seconds: f32,
        frequency: Option<f32>,
    ) -> Result<(), XrError> {
        self.actions
            .vibrate(&self.fns, self.session, hand, amplitude, seconds, frequency)
    }

    /// Stops `hand`'s haptic pulse.
    pub fn stop_vibration(&mut self, hand: Hand) {
        self.actions.stop(&self.fns, self.session, hand);
    }

    /// Asks the runtime to end the session: the state goes to
    /// [`SessionState::Exiting`].
    pub fn request_exit(&mut self) {
        if self.running {
            // SAFETY: the session is this one's, running.
            let _ = unsafe { (self.fns.xrRequestExitSession)(self.session) };
        } else {
            self.exiting = true;
        }
    }

    /// Takes the runtime's events: the session starts when the headset is
    /// ready and stops when it asks.
    fn poll(&mut self) -> Result<(), XrError> {
        loop {
            let mut event = XrEventDataBuffer {
                ty: XR_TYPE_EVENT_DATA_BUFFER,
                next: core::ptr::null(),
                varying: [0; 4000],
            };
            // SAFETY: `event` is the buffer the call fills.
            let r = unsafe { (self.fns.xrPollEvent)(self.instance, &mut event) };
            if check("xrPollEvent", r)? == XR_EVENT_UNAVAILABLE {
                return Ok(());
            }
            match event.ty {
                XR_TYPE_EVENT_DATA_SESSION_STATE_CHANGED => {
                    // SAFETY: an event of this type is laid out as this
                    // structure, which the buffer is larger than.
                    let changed = unsafe {
                        &*(&event as *const XrEventDataBuffer)
                            .cast::<XrEventDataSessionStateChanged>()
                    };
                    self.state = changed.state;
                    match changed.state {
                        XR_SESSION_STATE_READY => {
                            let info = XrSessionBeginInfo {
                                ty: XR_TYPE_SESSION_BEGIN_INFO,
                                next: core::ptr::null(),
                                primaryViewConfigurationType:
                                    XR_VIEW_CONFIGURATION_TYPE_PRIMARY_STEREO,
                            };
                            // SAFETY: the session is this one's, ready.
                            check("xrBeginSession", unsafe {
                                (self.fns.xrBeginSession)(self.session, &info)
                            })?;
                            self.running = true;
                        }
                        XR_SESSION_STATE_STOPPING => {
                            // SAFETY: the session is this one's, running.
                            check("xrEndSession", unsafe {
                                (self.fns.xrEndSession)(self.session)
                            })?;
                            self.running = false;
                        }
                        XR_SESSION_STATE_EXITING | XR_SESSION_STATE_LOSS_PENDING => {
                            self.running = false;
                            self.exiting = true;
                        }
                        _ => {}
                    }
                }
                XR_TYPE_EVENT_DATA_INSTANCE_LOSS_PENDING => {
                    self.running = false;
                    self.exiting = true;
                }
                _ => {}
            }
        }
    }

    /// Waits for the runtime's next frame and opens it: the input read and
    /// each eye's pose, camera and target, to draw then hand to
    /// [`Xr::end_frame`]. `None` while the session does not run or the
    /// runtime shows nothing this frame (it is ended already); call again
    /// next loop.
    pub fn begin_frame(&mut self, gpu: &mut Gles3Backend) -> Result<Option<XrFrame>, XrError> {
        self.poll()?;
        if !self.running {
            return Ok(None);
        }
        let fns = self.fns;
        let wait = XrFrameWaitInfo {
            ty: XR_TYPE_FRAME_WAIT_INFO,
            next: core::ptr::null(),
        };
        let mut state = XrFrameState {
            ty: XR_TYPE_FRAME_STATE,
            next: core::ptr::null_mut(),
            predictedDisplayTime: 0,
            predictedDisplayPeriod: 0,
            shouldRender: 0,
        };
        // SAFETY: the session is running; `state` is written.
        check("xrWaitFrame", unsafe {
            (fns.xrWaitFrame)(self.session, &wait, &mut state)
        })?;
        let begin = XrFrameBeginInfo {
            ty: XR_TYPE_FRAME_BEGIN_INFO,
            next: core::ptr::null(),
        };
        gpu.egl_binding();
        // SAFETY: a frame was waited for.
        let r = unsafe { (fns.xrBeginFrame)(self.session, &begin) };
        gpu.forget_current();
        check("xrBeginFrame", r)?;
        let time = state.predictedDisplayTime;
        self.actions
            .sync(&fns, self.session, self.space, time, &mut self.input);
        let views = if state.shouldRender != 0 {
            self.views(time)?
        } else {
            None
        };
        let Some(views) = views else {
            self.submit(gpu, time, &[])?;
            return Ok(None);
        };
        let mut acquired = Vec::with_capacity(self.chains.len());
        gpu.egl_binding();
        for chain in &self.chains {
            let mut index = 0;
            let acquire = XrSwapchainImageAcquireInfo {
                ty: XR_TYPE_SWAPCHAIN_IMAGE_ACQUIRE_INFO,
                next: core::ptr::null(),
            };
            let wait = XrSwapchainImageWaitInfo {
                ty: XR_TYPE_SWAPCHAIN_IMAGE_WAIT_INFO,
                next: core::ptr::null(),
                timeout: XR_INFINITE_DURATION,
            };
            // SAFETY: the swapchain is this session's; `index` is written.
            let r = unsafe {
                let r = (fns.xrAcquireSwapchainImage)(chain.swapchain, &acquire, &mut index);
                if r >= 0 {
                    (fns.xrWaitSwapchainImage)(chain.swapchain, &wait)
                } else {
                    r
                }
            };
            if r < 0 {
                gpu.forget_current();
                return Err(XrError::Call {
                    call: "xrAcquireSwapchainImage",
                    result: r,
                });
            }
            acquired.push(chain.images[index as usize]);
        }
        gpu.forget_current();
        let eyes = views
            .iter()
            .enumerate()
            .map(|(k, v)| {
                let (c, layer) = self.chain_of(k);
                let chain = &self.chains[c];
                let pose = xr_pose(&v.pose);
                let fov = xr_fov(&v.fov);
                Eye {
                    pose,
                    fov,
                    camera: eye_camera(pose, fov, self.near),
                    target: if chain.layers > 1 {
                        gpu.texture_layer(acquired[c], layer)
                    } else {
                        acquired[c]
                    },
                    size: [chain.width, chain.height],
                }
            })
            .collect();
        let views = (self.chains.len() == 1 && self.chains[0].layers > 1).then(|| acquired[0]);
        Ok(Some(XrFrame {
            time,
            period: state.predictedDisplayPeriod,
            eyes,
            views,
        }))
    }

    /// The eyes' views at `time`, `None` while the head is not tracked.
    fn views(&self, time: XrTime) -> Result<Option<Vec<XrView>>, XrError> {
        let info = XrViewLocateInfo {
            ty: XR_TYPE_VIEW_LOCATE_INFO,
            next: core::ptr::null(),
            viewConfigurationType: XR_VIEW_CONFIGURATION_TYPE_PRIMARY_STEREO,
            displayTime: time,
            space: self.space,
        };
        let mut state = XrViewState {
            ty: XR_TYPE_VIEW_STATE,
            next: core::ptr::null_mut(),
            viewStateFlags: 0,
        };
        let blank = XrView {
            ty: XR_TYPE_VIEW,
            next: core::ptr::null_mut(),
            pose: XrPosef::default(),
            fov: XrFovf::default(),
        };
        let mut views = vec![blank; self.eyes];
        let mut n = 0;
        // SAFETY: `views` holds one typed entry per eye.
        check("xrLocateViews", unsafe {
            (self.fns.xrLocateViews)(
                self.session,
                &info,
                &mut state,
                views.len() as u32,
                &mut n,
                views.as_mut_ptr(),
            )
        })?;
        let valid = XR_VIEW_STATE_ORIENTATION_VALID_BIT;
        Ok((state.viewStateFlags & valid == valid && n as usize == views.len()).then_some(views))
    }

    /// Shows `frame`, each eye drawn into its target.
    pub fn end_frame(&mut self, gpu: &mut Gles3Backend, frame: XrFrame) -> Result<(), XrError> {
        let fns = self.fns;
        gpu.egl_binding();
        let release = XrSwapchainImageReleaseInfo {
            ty: XR_TYPE_SWAPCHAIN_IMAGE_RELEASE_INFO,
            next: core::ptr::null(),
        };
        for chain in &self.chains {
            // SAFETY: the image was acquired in `begin_frame`.
            let _ = unsafe { (fns.xrReleaseSwapchainImage)(chain.swapchain, &release) };
        }
        let views: Vec<XrCompositionLayerProjectionView> = frame
            .eyes
            .iter()
            .enumerate()
            .map(|(k, eye)| {
                let (c, layer) = self.chain_of(k);
                let chain = &self.chains[c];
                let (p, q) = (eye.pose.position, eye.pose.orientation.to_vec4());
                XrCompositionLayerProjectionView {
                    ty: XR_TYPE_COMPOSITION_LAYER_PROJECTION_VIEW,
                    next: core::ptr::null(),
                    pose: XrPosef {
                        orientation: XrQuaternionf {
                            x: q.x,
                            y: q.y,
                            z: q.z,
                            w: q.w,
                        },
                        position: XrVector3f {
                            x: p.x,
                            y: p.y,
                            z: p.z,
                        },
                    },
                    fov: XrFovf {
                        angleLeft: eye.fov.left,
                        angleRight: eye.fov.right,
                        angleUp: eye.fov.up,
                        angleDown: eye.fov.down,
                    },
                    subImage: XrSwapchainSubImage {
                        swapchain: chain.swapchain,
                        imageRect: XrRect2Di {
                            offset: XrOffset2Di { x: 0, y: 0 },
                            extent: XrExtent2Di {
                                width: chain.width as i32,
                                height: chain.height as i32,
                            },
                        },
                        imageArrayIndex: layer,
                    },
                }
            })
            .collect();
        let r = self.submit(gpu, frame.time, &views);
        gpu.forget_current();
        r
    }

    /// Ends the frame at `time` with the eyes' `views`, none for an
    /// empty frame.
    fn submit(
        &mut self,
        gpu: &mut Gles3Backend,
        time: XrTime,
        views: &[XrCompositionLayerProjectionView],
    ) -> Result<(), XrError> {
        let through = self.passthrough_on;
        let projection = XrCompositionLayerProjection {
            ty: XR_TYPE_COMPOSITION_LAYER_PROJECTION,
            next: core::ptr::null(),
            layerFlags: if through {
                XR_COMPOSITION_LAYER_BLEND_TEXTURE_SOURCE_ALPHA_BIT
            } else {
                0
            },
            space: self.space,
            viewCount: views.len() as u32,
            views: views.as_ptr(),
        };
        let passthrough = self.fb.map(|(_, layer)| XrCompositionLayerPassthroughFB {
            ty: XR_TYPE_COMPOSITION_LAYER_PASSTHROUGH_FB,
            next: core::ptr::null(),
            flags: XR_COMPOSITION_LAYER_BLEND_TEXTURE_SOURCE_ALPHA_BIT,
            space: NULL_HANDLE,
            layerHandle: layer,
        });
        let mut layers: Vec<*const XrCompositionLayerBaseHeader> = Vec::with_capacity(2);
        if through && let Some(p) = &passthrough {
            layers.push((p as *const XrCompositionLayerPassthroughFB).cast());
        }
        if !views.is_empty() {
            layers.push((&projection as *const XrCompositionLayerProjection).cast());
        }
        let blend = match self.passthrough {
            Passthrough::AlphaBlend if through => XR_ENVIRONMENT_BLEND_MODE_ALPHA_BLEND,
            Passthrough::Additive if through => XR_ENVIRONMENT_BLEND_MODE_ADDITIVE,
            _ if self.blend_modes.contains(&XR_ENVIRONMENT_BLEND_MODE_OPAQUE) => {
                XR_ENVIRONMENT_BLEND_MODE_OPAQUE
            }
            _ => self
                .blend_modes
                .first()
                .copied()
                .unwrap_or(XR_ENVIRONMENT_BLEND_MODE_OPAQUE),
        };
        let info = XrFrameEndInfo {
            ty: XR_TYPE_FRAME_END_INFO,
            next: core::ptr::null(),
            displayTime: time,
            environmentBlendMode: blend,
            layerCount: layers.len() as u32,
            layers: layers.as_ptr(),
        };
        gpu.egl_binding();
        // SAFETY: the layers and the views they point at outlive the call;
        // the backend's context is current.
        let r = unsafe { (self.fns.xrEndFrame)(self.session, &info) };
        gpu.forget_current();
        check("xrEndFrame", r)?;
        Ok(())
    }

    /// Ends the session and lets go of the eyes' textures in `gpu`.
    pub fn close(self, gpu: &mut Gles3Backend) {
        for chain in &self.chains {
            for &t in &chain.images {
                gpu.destroy_texture(t);
            }
        }
        gpu.egl_binding();
        drop(self);
        gpu.forget_current();
    }
}

impl Drop for Xr {
    fn drop(&mut self) {
        let fns = &self.fns;
        self.actions.destroy(fns);
        // SAFETY: each handle is this session's, destroyed once, children
        // before their parents.
        unsafe {
            if let Some((p, layer)) = self.fb {
                (fns.xrDestroyPassthroughLayerFB)(layer);
                (fns.xrDestroyPassthroughFB)(p);
            }
            for chain in &self.chains {
                (fns.xrDestroySwapchain)(chain.swapchain);
            }
            (fns.xrDestroySpace)(self.space);
            if self.running {
                (fns.xrEndSession)(self.session);
            }
            (fns.xrDestroySession)(self.session);
            (fns.xrDestroyInstance)(self.instance);
        }
    }
}

/// An instance, and its session once there is one, destroyed if
/// [`Xr::new`] gives up partway.
struct Partial {
    fns: Fns,
    instance: XrInstance,
    session: XrSession,
}

impl Drop for Partial {
    fn drop(&mut self) {
        // SAFETY: the handles are the ones `Xr::new` made; destroying the
        // session or instance destroys what was made from them.
        unsafe {
            if self.session != NULL_HANDLE {
                (self.fns.xrDestroySession)(self.session);
            }
            (self.fns.xrDestroyInstance)(self.instance);
        }
    }
}
