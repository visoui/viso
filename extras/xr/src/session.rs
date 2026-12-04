//! A headset session on the GLES or the Vulkan backend: the runtime's
//! loader opened at run time, an instance and a session bound to the
//! backend's graphics (its EGL context, or the Vulkan instance and device
//! the runtime made for it), a swapchain per eye whose images the renderer
//! draws into as textures, with a depth swapchain beside each where the
//! runtime takes depth, a swapchain per panel, the frame loop the runtime
//! paces, and the composition: the passthrough's layer, the eyes'
//! projection layer, then each panel's quad.

use std::collections::HashSet;
use std::ffi::{CString, c_char, c_void};
use std::fmt;
use std::marker::PhantomData;

use viso_gpu::{Gles3Backend, TextureFormat, TextureId, VulkanBackend};
use viso_math::Vec2;
use viso_render::scene3d::Camera;

use crate::actions::{Actions, xr_pose};
use crate::graphics::{RuntimeHost, XrBackend};
use crate::input::{Hand, Input};
use crate::panel::{Aim, Panel, PanelEvent, PanelId, PanelPointers};
use crate::pose::{Fov, Pose, depth_distances, eye_camera};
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
    /// The graphics device the session draws with did not open.
    Graphics(String),
}

impl fmt::Display for XrError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            XrError::Loader(e) => write!(f, "no OpenXR loader: {e}"),
            XrError::NoHeadset => f.write_str("no headset"),
            XrError::Missing(what) => write!(f, "the OpenXR runtime lacks {what}"),
            XrError::Call { call, result } => write!(f, "{call} failed: XrResult {result}"),
            XrError::Graphics(e) => write!(f, "no graphics device for the session: {e}"),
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
    /// Hand each eye's depth to the compositor
    /// (`XR_KHR_composition_layer_depth`) where the runtime takes it:
    /// [`Eye::depth`] is then the image to draw it into.
    pub depth: bool,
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
            depth: true,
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

/// One eye of a frame: where it is, what it sees, the textures to draw it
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
    /// This frame's depth image, a [`TextureFormat::Depth32Float`] render
    /// target as large as `target`, where the runtime takes depth: draw
    /// the scene's depth into it
    /// ([`Renderer::render_to_texture_with_depth`]) and say so in
    /// `depth_drawn`.
    ///
    /// [`Renderer::render_to_texture_with_depth`]: viso_render::Renderer::render_to_texture_with_depth
    pub depth: Option<TextureId>,
    /// Set once `depth` holds the eye's depth, reversed as `camera` draws
    /// it: the compositor is handed it with the frame.
    pub depth_drawn: bool,
}

/// A panel to draw this frame: its image, `size` texels, in
/// [`Xr::format`], its first row the panel's top. The runtime shows the
/// last one drawn until it is asked for again ([`Xr::redraw_panel`]).
#[derive(Debug, Clone, Copy)]
pub struct PanelTarget {
    pub panel: PanelId,
    pub target: TextureId,
    pub size: [u32; 2],
}

/// A frame the runtime will show: draw each eye and each panel into its
/// target, then hand it to [`Xr::end_frame`].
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
    /// The eyes' depths as the two layers of one array, beside `views`
    /// ([`Renderer::render_views_to_texture_with_depth`]); each eye's
    /// `depth` is its layer.
    ///
    /// [`Renderer::render_views_to_texture_with_depth`]: viso_render::Renderer::render_views_to_texture_with_depth
    pub views_depth: Option<TextureId>,
    /// The panels to draw this frame: new ones and those asked to redraw.
    pub panels: Vec<PanelTarget>,
}

/// A swapchain, an eye's or both eyes' as the layers of an array, or a
/// panel's, and its images as the backend's textures.
struct Chain {
    swapchain: XrSwapchain,
    width: u32,
    height: u32,
    /// One, or two: a layer an eye.
    layers: u32,
    images: Vec<TextureId>,
    /// The image acquired this frame.
    acquired: Option<TextureId>,
}

/// The eyes' color swapchain, and their depth one where there is one.
struct EyeChain {
    color: Chain,
    depth: Option<Chain>,
}

/// A panel and its swapchain.
struct PanelChain {
    panel: Panel,
    chain: Chain,
    /// Its image is to be drawn again at the next frame.
    redraw: bool,
    /// An image of it has been released: the quad shows it.
    shown: bool,
    /// Removed during a frame: let go of at its end.
    removed: bool,
}

/// A headset session drawn with the backend `G`: [`Gles3Backend`]
/// ([`Xr::new`]) or [`VulkanBackend`] ([`Xr::new_vulkan`]).
pub struct Xr<G: XrBackend = Gles3Backend> {
    fns: Fns,
    instance: XrInstance,
    session: XrSession,
    space: XrSpace,
    chains: Vec<EyeChain>,
    /// How many eyes the headset shows.
    eyes: usize,
    format: TextureFormat,
    /// The runtime's color format, which a panel's swapchain is made in.
    runtime_format: i64,
    blend_modes: Vec<i32>,
    actions: Actions,
    input: Input,
    pointers: PanelPointers,
    events: Vec<PanelEvent>,
    panels: Vec<Option<PanelChain>>,
    passthrough: Passthrough,
    fb: Option<(XrPassthroughFB, XrPassthroughLayerFB)>,
    passthrough_on: bool,
    state: i32,
    running: bool,
    exiting: bool,
    near: f32,
    _backend: PhantomData<fn(&mut G)>,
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

fn xr_posef(pose: Pose) -> XrPosef {
    let (p, q) = (pose.position, pose.orientation.to_vec4());
    XrPosef {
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
    }
}

/// The whole of `chain`'s images, layer `layer`.
fn sub_image(chain: &Chain, layer: u32) -> XrSwapchainSubImage {
    XrSwapchainSubImage {
        swapchain: chain.swapchain,
        imageRect: XrRect2Di {
            offset: XrOffset2Di { x: 0, y: 0 },
            extent: XrExtent2Di {
                width: chain.width as i32,
                height: chain.height as i32,
            },
        },
        imageArrayIndex: layer,
    }
}

/// The loader, opened and initialised for `options`, and its
/// `xrGetInstanceProcAddr`.
fn open_loader(
    options: &XrOptions,
) -> Result<(libloading::Library, PFN_xrGetInstanceProcAddr), XrError> {
    let mut errors = Vec::new();
    let loader = LOADERS
        .iter()
        // SAFETY: the OpenXR loader runs no initialiser with requirements
        // on its caller.
        .find_map(|&name| match unsafe { libloading::Library::new(name) } {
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
        // SAFETY: the loader's entry point of this name has this signature.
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
    Ok((loader, get))
}

/// An instance on the headset's system, what it offers, and the views it
/// shows, before there is a session.
struct Opened {
    fns: Fns,
    instance: XrInstance,
    system: XrSystemId,
    hands: bool,
    fb: bool,
    depth: bool,
    views: Vec<XrViewConfigurationView>,
    blend_modes: Vec<i32>,
}

/// An instance, and its session once there is one, destroyed if a
/// session gives up opening partway.
struct Partial {
    fns: Fns,
    instance: XrInstance,
    session: XrSession,
}

impl Drop for Partial {
    fn drop(&mut self) {
        // SAFETY: the handles are the ones the opening made; destroying the
        // session or instance destroys what was made from them.
        unsafe {
            if self.session != NULL_HANDLE {
                (self.fns.xrDestroySession)(self.session);
            }
            (self.fns.xrDestroyInstance)(self.instance);
        }
    }
}

/// An instance with `graphics` (the extensions binding the backend's
/// graphics) and what `options` asks for where offered, on the headset.
fn open_instance(
    get: PFN_xrGetInstanceProcAddr,
    options: &XrOptions,
    graphics: &[&'static str],
) -> Result<(Opened, Partial), XrError> {
    let offered = extensions(get)?;
    let mut wanted: Vec<&'static str> = graphics.to_vec();
    if cfg!(target_os = "android") {
        wanted.push("XR_KHR_android_create_instance");
    }
    if let Some(w) = wanted.iter().find(|w| !offered.contains(**w)) {
        return Err(XrError::Missing(w));
    }
    let hand_ext = options.hands && offered.contains("XR_EXT_hand_tracking");
    let fb_ext = options.passthrough && offered.contains("XR_FB_passthrough");
    let depth = options.depth && offered.contains("XR_KHR_composition_layer_depth");
    for (on, name) in [
        (hand_ext, "XR_EXT_hand_tracking"),
        (fb_ext, "XR_FB_passthrough"),
        (depth, "XR_KHR_composition_layer_depth"),
    ] {
        if on {
            wanted.push(name);
        }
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
            // SAFETY: the instance was just made, and nothing from it.
            let destroy = unsafe { Fns::load(get, instance, &[]) };
            if let Ok(f) = destroy {
                // SAFETY: as above.
                unsafe { (f.xrDestroyInstance)(instance) };
            }
            return Err(XrError::Loader(format!("no {name}")));
        }
    };
    // From here the instance is destroyed on failure.
    let partial = Partial {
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
    // SAFETY: `props` and the chain it carries are typed as the extensions
    // enabled declare them and outlive the call.
    check("xrGetSystemProperties", unsafe {
        (fns.xrGetSystemProperties)(instance, system, &mut props)
    })?;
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
    let opened = Opened {
        fns,
        instance,
        system,
        hands: hand_ext && hand_props.supportsHandTracking != 0,
        fb: fb_ext && passthrough_props.supportsPassthrough != 0,
        depth,
        views,
        blend_modes,
    };
    Ok((opened, partial))
}

/// `swapchain`'s images: GL texture names or `VkImage`s.
fn swapchain_images(fns: &Fns, swapchain: XrSwapchain, vulkan: bool) -> Result<Vec<u64>, XrError> {
    let call = "xrEnumerateSwapchainImages";
    if vulkan {
        let blank = XrSwapchainImageVulkanKHR {
            ty: XR_TYPE_SWAPCHAIN_IMAGE_VULKAN_KHR,
            next: core::ptr::null_mut(),
            image: 0,
        };
        let images = enumerate(call, blank, |cap, n, out| {
            // SAFETY: `out` holds `cap` Vulkan image entries, the type a
            // Vulkan session's swapchain enumerates.
            unsafe { (fns.xrEnumerateSwapchainImages)(swapchain, cap, n, out.cast()) }
        })?;
        Ok(images.iter().map(|i| i.image).collect())
    } else {
        let blank = XrSwapchainImageOpenGLESKHR {
            ty: XR_TYPE_SWAPCHAIN_IMAGE_OPENGL_ES_KHR,
            next: core::ptr::null_mut(),
            image: 0,
        };
        let images = enumerate(call, blank, |cap, n, out| {
            // SAFETY: `out` holds `cap` GLES image entries, the type a GLES
            // session's swapchain enumerates.
            unsafe { (fns.xrEnumerateSwapchainImages)(swapchain, cap, n, out.cast()) }
        })?;
        Ok(images.iter().map(|i| u64::from(i.image)).collect())
    }
}

/// A swapchain of `width × height` images of `layers` layers in the
/// runtime's `format` (the backend's `as_format`), color or depth.
#[allow(clippy::too_many_arguments)]
fn make_chain<G: XrBackend>(
    gpu: &mut G,
    fns: &Fns,
    session: XrSession,
    (format, as_format): (i64, TextureFormat),
    width: u32,
    height: u32,
    layers: u32,
    depth: bool,
) -> Result<Chain, XrError> {
    let usage = if depth {
        XR_SWAPCHAIN_USAGE_DEPTH_STENCIL_ATTACHMENT_BIT
    } else {
        XR_SWAPCHAIN_USAGE_COLOR_ATTACHMENT_BIT | XR_SWAPCHAIN_USAGE_SAMPLED_BIT
    };
    let info = XrSwapchainCreateInfo {
        ty: XR_TYPE_SWAPCHAIN_CREATE_INFO,
        next: core::ptr::null(),
        createFlags: 0,
        // Read back for verification too.
        usageFlags: usage | XR_SWAPCHAIN_USAGE_TRANSFER_SRC_BIT,
        format,
        sampleCount: 1,
        width,
        height,
        faceCount: 1,
        arraySize: layers,
        mipCount: 1,
    };
    let mut swapchain = NULL_HANDLE;
    gpu.enter();
    // SAFETY: `info` is filled in; the backend's graphics are ready.
    let made = unsafe { (fns.xrCreateSwapchain)(session, &info, &mut swapchain) };
    gpu.leave();
    check("xrCreateSwapchain", made)?;
    let images = match swapchain_images(fns, swapchain, G::VULKAN) {
        Ok(images) => images,
        Err(e) => {
            // SAFETY: the swapchain was just made, and nothing uses it.
            unsafe { (fns.xrDestroySwapchain)(swapchain) };
            return Err(e);
        }
    };
    let images = images
        .into_iter()
        .map(|image| gpu.adopt(image, width, height, as_format, layers))
        .collect();
    Ok(Chain {
        swapchain,
        width,
        height,
        layers,
        images,
        acquired: None,
    })
}

/// Acquires and waits for `chain`'s next image; the texture over it.
fn acquire(fns: &Fns, chain: &mut Chain) -> Result<TextureId, XrError> {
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
    check("xrAcquireSwapchainImage", unsafe {
        (fns.xrAcquireSwapchainImage)(chain.swapchain, &acquire, &mut index)
    })?;
    let image = chain.images[index as usize];
    chain.acquired = Some(image);
    // SAFETY: an image of it was just acquired.
    check("xrWaitSwapchainImage", unsafe {
        (fns.xrWaitSwapchainImage)(chain.swapchain, &wait)
    })?;
    Ok(image)
}

/// Lets go of `chain`'s textures in `gpu` and destroys it.
fn drop_chain<G: XrBackend>(fns: &Fns, gpu: &mut G, chain: &Chain) {
    for &t in &chain.images {
        gpu.destroy_texture(t);
    }
    gpu.enter();
    // SAFETY: the swapchain is the session's, none of its images acquired,
    // destroyed once.
    unsafe { (fns.xrDestroySwapchain)(chain.swapchain) };
    gpu.leave();
}

/// Releases `chain`'s acquired image, if any; whether there was one.
fn release(fns: &Fns, chain: &mut Chain) -> bool {
    if chain.acquired.take().is_none() {
        return false;
    }
    let info = XrSwapchainImageReleaseInfo {
        ty: XR_TYPE_SWAPCHAIN_IMAGE_RELEASE_INFO,
        next: core::ptr::null(),
    };
    // SAFETY: an image of it was acquired.
    let _ = unsafe { (fns.xrReleaseSwapchainImage)(chain.swapchain, &info) };
    true
}

impl Xr<Gles3Backend> {
    /// A session on the headset the runtime knows, drawn with `gpu`.
    pub fn new(gpu: &mut Gles3Backend, options: &XrOptions) -> Result<Xr, XrError> {
        let (loader, get) = open_loader(options)?;
        // Off Android the EGL context binds through Monado's extension.
        let graphics: &[&'static str] = if cfg!(target_os = "android") {
            &["XR_KHR_opengl_es_enable"]
        } else {
            &["XR_KHR_opengl_es_enable", "XR_MNDX_egl_enable"]
        };
        let (opened, partial) = open_instance(get, options, graphics)?;
        let fns = opened.fns;
        let mut requirements = XrGraphicsRequirementsOpenGLESKHR {
            ty: XR_TYPE_GRAPHICS_REQUIREMENTS_OPENGL_ES_KHR,
            next: core::ptr::null_mut(),
            minApiVersionSupported: 0,
            maxApiVersionSupported: 0,
        };
        // A runtime asks for the requirements to be read before a session.
        // SAFETY: `requirements` is written.
        let _ = unsafe {
            (fns.xrGetOpenGLESGraphicsRequirementsKHR)(
                opened.instance,
                opened.system,
                &mut requirements,
            )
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
        let android = XrGraphicsBindingOpenGLESAndroidKHR {
            ty: XR_TYPE_GRAPHICS_BINDING_OPENGL_ES_ANDROID_KHR,
            next: core::ptr::null(),
            display: egl.display,
            config: egl.config,
            context: egl.context,
        };
        let binding: *const c_void = if cfg!(target_os = "android") {
            (&android as *const XrGraphicsBindingOpenGLESAndroidKHR).cast()
        } else {
            (&mndx as *const XrGraphicsBindingEGLMNDX).cast()
        };
        Xr::finish(loader, gpu, opened, partial, binding, options)
    }
}

impl Xr<VulkanBackend> {
    /// A session on the headset the runtime knows, drawn with a Vulkan
    /// backend on the instance and device the runtime makes for it
    /// (`XR_KHR_vulkan_enable2`), handed back with it.
    ///
    /// The session uses the device: close it ([`Xr::close`]) before the
    /// backend is dropped.
    pub fn new_vulkan(options: &XrOptions) -> Result<(Xr<VulkanBackend>, VulkanBackend), XrError> {
        let (loader, get) = open_loader(options)?;
        let (opened, partial) = open_instance(get, options, &["XR_KHR_vulkan_enable2"])?;
        let fns = opened.fns;
        let mut requirements = XrGraphicsRequirementsVulkanKHR {
            ty: XR_TYPE_GRAPHICS_REQUIREMENTS_VULKAN_KHR,
            next: core::ptr::null_mut(),
            minApiVersionSupported: 0,
            maxApiVersionSupported: 0,
        };
        // Read before the runtime makes the instance, as it asks.
        // SAFETY: `requirements` is written.
        check("xrGetVulkanGraphicsRequirements2KHR", unsafe {
            (fns.xrGetVulkanGraphicsRequirements2KHR)(
                opened.instance,
                opened.system,
                &mut requirements,
            )
        })?;
        let mut host = RuntimeHost {
            fns: &fns,
            instance: opened.instance,
            system: opened.system,
        };
        let mut gpu = VulkanBackend::open_with(&mut host).map_err(XrError::Graphics)?;
        let b = gpu.vulkan_binding();
        let binding = XrGraphicsBindingVulkanKHR {
            ty: XR_TYPE_GRAPHICS_BINDING_VULKAN_KHR,
            next: core::ptr::null(),
            instance: b.instance,
            physicalDevice: b.physical_device,
            device: b.device,
            queueFamilyIndex: b.queue_family,
            queueIndex: b.queue_index,
        };
        // `partial` goes with `finish`'s failure, before the device does.
        let xr = Xr::finish(
            loader,
            &mut gpu,
            opened,
            partial,
            (&binding as *const XrGraphicsBindingVulkanKHR).cast(),
            options,
        )?;
        Ok((xr, gpu))
    }
}

impl<G: XrBackend> Xr<G> {
    /// The session on `opened`'s system bound through `binding`, its
    /// space, swapchains, actions and passthrough. On failure `partial`
    /// goes first, then the loader it calls into: parameters are dropped
    /// last to first.
    fn finish(
        loader: libloading::Library,
        gpu: &mut G,
        opened: Opened,
        mut partial: Partial,
        binding: *const c_void,
        options: &XrOptions,
    ) -> Result<Xr<G>, XrError> {
        let Opened {
            fns,
            instance,
            system,
            hands,
            fb,
            depth,
            views,
            blend_modes,
        } = opened;
        let session_info = XrSessionCreateInfo {
            ty: XR_TYPE_SESSION_CREATE_INFO,
            next: binding,
            createFlags: 0,
            systemId: system,
        };
        let mut session = NULL_HANDLE;
        gpu.enter();
        // SAFETY: the binding names the backend's live graphics (its
        // context current on this thread, or its instance, device and
        // queue).
        let made = unsafe { (fns.xrCreateSession)(instance, &session_info, &mut session) };
        gpu.leave();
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
        let color = *G::COLOR_FORMATS
            .iter()
            .find(|(f, _)| formats.contains(f))
            .ok_or(XrError::Missing("an RGBA8 sRGB swapchain format"))?;
        let depth_format = (depth && formats.contains(&G::DEPTH_FORMAT))
            .then_some((G::DEPTH_FORMAT, TextureFormat::Depth32Float));
        let size = |v: &XrViewConfigurationView| {
            (v.recommendedImageRectWidth, v.recommendedImageRectHeight)
        };
        // An eye's (or both eyes') color swapchain and its depth one,
        // where the runtime takes depth and makes one.
        let eye_chain = |gpu: &mut G, (w, h): (u32, u32), layers: u32| {
            let color = make_chain(gpu, &fns, session, color, w, h, layers, false)?;
            let depth = depth_format
                .and_then(|f| make_chain(gpu, &fns, session, f, w, h, layers, true).ok());
            Ok::<_, XrError>(EyeChain { color, depth })
        };
        // Both eyes in one array where the device draws them in one pass
        // and the runtime makes one; else a swapchain an eye.
        let shared = gpu.caps().multiview && views.len() == 2 && size(&views[0]) == size(&views[1]);
        let one = if shared {
            eye_chain(gpu, size(&views[0]), 2).ok()
        } else {
            None
        };
        let chains = match one {
            Some(chain) => vec![chain],
            None => views
                .iter()
                .map(|v| eye_chain(gpu, size(v), 1))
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
            format: color.1,
            runtime_format: color.0,
            blend_modes,
            actions,
            input: Input::default(),
            pointers: PanelPointers::default(),
            events: Vec::new(),
            panels: Vec::new(),
            passthrough,
            fb: passthrough_layer,
            passthrough_on: false,
            state: XR_SESSION_STATE_IDLE,
            running: false,
            exiting: false,
            near: options.near,
            _backend: PhantomData,
            _loader: loader,
        })
    }

    /// The format of the eyes' and panels' targets: a renderer drawing
    /// into them is made for it.
    pub fn format(&self) -> TextureFormat {
        self.format
    }

    /// Each eye's target size.
    pub fn eye_sizes(&self) -> Vec<[u32; 2]> {
        (0..self.eyes)
            .map(|k| {
                let c = &self.chains[self.chain_of(k).0].color;
                [c.width, c.height]
            })
            .collect()
    }

    /// Whether the eyes hand the compositor their depth: each frame's
    /// [`Eye::depth`] is then an image to draw it into.
    pub fn takes_depth(&self) -> bool {
        self.chains.iter().all(|c| c.depth.is_some())
    }

    /// The chain eye `k` is drawn into, and its layer there.
    fn chain_of(&self, k: usize) -> (usize, u32) {
        match self.chains.as_slice() {
            [one] if one.color.layers > 1 => (0, k as u32),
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

    /// Adds `panel` to the world: a quad of its own the compositor shows
    /// over the eyes' layer, its image drawn at the next frame
    /// ([`XrFrame::panels`]) and whenever asked again
    /// ([`Xr::redraw_panel`]).
    pub fn add_panel(&mut self, gpu: &mut G, panel: Panel) -> Result<PanelId, XrError> {
        let [w, h] = panel.pixels.map(|n| n.max(1));
        let chain = make_chain(
            gpu,
            &self.fns,
            self.session,
            (self.runtime_format, self.format),
            w,
            h,
            1,
            false,
        )?;
        let id = PanelId(self.panels.len() as u32);
        self.panels.push(Some(PanelChain {
            panel: Panel {
                pixels: [w, h],
                ..panel
            },
            chain,
            redraw: true,
            shown: false,
            removed: false,
        }));
        Ok(id)
    }

    /// The panel `id`, while it is there.
    pub fn panel(&self, id: PanelId) -> Option<&Panel> {
        self.live_panel(id).map(|p| &p.panel)
    }

    /// Moves panel `id` to `pose`.
    pub fn set_panel_pose(&mut self, id: PanelId, pose: Pose) {
        if let Some(p) = self.live_panel_mut(id) {
            p.panel.pose = pose;
        }
    }

    /// Makes panel `id` `size` metres wide and tall, its image as it was.
    pub fn set_panel_size(&mut self, id: PanelId, size: Vec2) {
        if let Some(p) = self.live_panel_mut(id) {
            p.panel.size = size;
        }
    }

    /// Asks for panel `id` to be drawn at the next frame: what it shows
    /// changed.
    pub fn redraw_panel(&mut self, id: PanelId) {
        if let Some(p) = self.live_panel_mut(id) {
            p.redraw = true;
        }
    }

    /// Takes panel `id` out of the world and lets go of its image's
    /// textures in `gpu`; during a frame, at its end.
    pub fn remove_panel(&mut self, gpu: &mut G, id: PanelId) {
        let k = id.0 as usize;
        let Some(Some(p)) = self.panels.get_mut(k) else {
            return;
        };
        if p.chain.acquired.is_some() {
            p.removed = true;
        } else if let Some(p) = self.panels[k].take() {
            drop_chain(&self.fns, gpu, &p.chain);
        }
    }

    fn live_panel(&self, id: PanelId) -> Option<&PanelChain> {
        self.panels
            .get(id.0 as usize)?
            .as_ref()
            .filter(|p| !p.removed)
    }

    fn live_panel_mut(&mut self, id: PanelId) -> Option<&mut PanelChain> {
        self.panels
            .get_mut(id.0 as usize)?
            .as_mut()
            .filter(|p| !p.removed)
    }

    /// The pointer events on the panels as of the last
    /// [`Xr::begin_frame`], for the views they show.
    pub fn panel_events(&self) -> &[PanelEvent] {
        &self.events
    }

    /// `hand`'s pointer as of the last [`Xr::begin_frame`]: its ray, and
    /// the panel it points at and where, to draw a laser and a cursor.
    pub fn aim(&self, hand: Hand) -> Option<&Aim> {
        self.pointers.aim(hand)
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

    /// Waits for the runtime's next frame and opens it: the input and the
    /// panels' pointers read, and each eye's pose, camera and targets and
    /// each panel to draw, to draw then hand to [`Xr::end_frame`]. `None`
    /// while the session does not run or the runtime shows nothing this
    /// frame (it is ended already); call again next loop.
    ///
    /// Draw the frame with no window frame of `gpu` open: what draws into
    /// the runtime's images is then submitted as it is encoded, before the
    /// images are handed back.
    pub fn begin_frame(&mut self, gpu: &mut G) -> Result<Option<XrFrame>, XrError> {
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
        gpu.enter();
        // SAFETY: a frame was waited for.
        let r = unsafe { (fns.xrBeginFrame)(self.session, &begin) };
        gpu.leave();
        check("xrBeginFrame", r)?;
        let time = state.predictedDisplayTime;
        self.actions
            .sync(&fns, self.session, self.space, time, &mut self.input);
        self.events.clear();
        let panels = self
            .panels
            .iter()
            .enumerate()
            .filter_map(|(k, p)| Some((PanelId(k as u32), &p.as_ref()?.panel)));
        self.pointers.update(&self.input, panels, &mut self.events);
        let views = if state.shouldRender != 0 {
            self.views(time)?
        } else {
            None
        };
        let Some(views) = views else {
            self.submit(gpu, time, &[])?;
            return Ok(None);
        };
        gpu.enter();
        let acquired = self.acquire_all(&fns);
        gpu.leave();
        if let Err(e) = acquired {
            // Hand back what was acquired before the failure.
            self.release_all(gpu);
            return Err(e);
        }
        let eyes = views
            .iter()
            .enumerate()
            .map(|(k, v)| {
                let (c, layer) = self.chain_of(k);
                let chain = &self.chains[c];
                let pose = xr_pose(&v.pose);
                let fov = xr_fov(&v.fov);
                let mut image = |c: &Chain| {
                    let t = c.acquired.expect("acquired above");
                    if c.layers > 1 {
                        gpu.texture_layer(t, layer)
                    } else {
                        t
                    }
                };
                Eye {
                    pose,
                    fov,
                    camera: eye_camera(pose, fov, self.near),
                    target: image(&chain.color),
                    size: [chain.color.width, chain.color.height],
                    depth: chain.depth.as_ref().map(image),
                    depth_drawn: false,
                }
            })
            .collect();
        let array =
            (self.chains.len() == 1 && self.chains[0].color.layers > 1).then(|| &self.chains[0]);
        let panels = self
            .panels
            .iter()
            .enumerate()
            .filter_map(|(k, p)| {
                let p = p.as_ref()?;
                Some(PanelTarget {
                    panel: PanelId(k as u32),
                    target: p.chain.acquired?,
                    size: [p.chain.width, p.chain.height],
                })
            })
            .collect();
        Ok(Some(XrFrame {
            time,
            period: state.predictedDisplayPeriod,
            eyes,
            views: array.and_then(|c| c.color.acquired),
            views_depth: array.and_then(|c| c.depth.as_ref()?.acquired),
            panels,
        }))
    }

    /// Acquires each eye chain's next images, and each panel's that is to
    /// be drawn.
    fn acquire_all(&mut self, fns: &Fns) -> Result<(), XrError> {
        for chain in &mut self.chains {
            acquire(fns, &mut chain.color)?;
            if let Some(depth) = &mut chain.depth {
                acquire(fns, depth)?;
            }
        }
        for p in self.panels.iter_mut().flatten() {
            if std::mem::take(&mut p.redraw) {
                acquire(fns, &mut p.chain)?;
            }
        }
        Ok(())
    }

    /// Hands back every image acquired this frame; a panel's is then
    /// shown.
    fn release_all(&mut self, gpu: &mut G) {
        let fns = self.fns;
        gpu.enter();
        for chain in &mut self.chains {
            release(&fns, &mut chain.color);
            if let Some(depth) = &mut chain.depth {
                release(&fns, depth);
            }
        }
        for p in self.panels.iter_mut().flatten() {
            if release(&fns, &mut p.chain) {
                p.shown = true;
            }
        }
        gpu.leave();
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

    /// Shows `frame`, each eye and each panel drawn into its target, and
    /// each eye's depth where it says it drew it.
    pub fn end_frame(&mut self, gpu: &mut G, frame: XrFrame) -> Result<(), XrError> {
        self.release_all(gpu);
        // Each eye's depth, where drawn: the views point into this, which
        // is not grown once they do.
        let depths: Vec<Option<XrCompositionLayerDepthInfoKHR>> = frame
            .eyes
            .iter()
            .enumerate()
            .map(|(k, eye)| {
                let (c, layer) = self.chain_of(k);
                let depth = self.chains[c].depth.as_ref().filter(|_| eye.depth_drawn)?;
                let (at_0, at_1) = depth_distances(&eye.camera);
                Some(XrCompositionLayerDepthInfoKHR {
                    ty: XR_TYPE_COMPOSITION_LAYER_DEPTH_INFO_KHR,
                    next: core::ptr::null(),
                    subImage: sub_image(depth, layer),
                    minDepth: 0.0,
                    maxDepth: 1.0,
                    nearZ: at_0,
                    farZ: at_1,
                })
            })
            .collect();
        let views: Vec<XrCompositionLayerProjectionView> = frame
            .eyes
            .iter()
            .enumerate()
            .map(|(k, eye)| {
                let (c, layer) = self.chain_of(k);
                XrCompositionLayerProjectionView {
                    ty: XR_TYPE_COMPOSITION_LAYER_PROJECTION_VIEW,
                    next: depths[k].as_ref().map_or(core::ptr::null(), |d| {
                        (d as *const XrCompositionLayerDepthInfoKHR).cast()
                    }),
                    pose: xr_posef(eye.pose),
                    fov: XrFovf {
                        angleLeft: eye.fov.left,
                        angleRight: eye.fov.right,
                        angleUp: eye.fov.up,
                        angleDown: eye.fov.down,
                    },
                    subImage: sub_image(&self.chains[c].color, layer),
                }
            })
            .collect();
        let r = self.submit(gpu, frame.time, &views);
        // Panels removed during the frame go now.
        for slot in &mut self.panels {
            if slot.as_ref().is_some_and(|p| p.removed)
                && let Some(p) = slot.take()
            {
                drop_chain(&self.fns, gpu, &p.chain);
            }
        }
        r
    }

    /// Ends the frame at `time` with the eyes' `views` (none for an empty
    /// frame) and the panels shown.
    fn submit(
        &mut self,
        gpu: &mut G,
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
        // Each panel shown, over the eyes' layer: its image blended by its
        // premultiplied alpha.
        let quads: Vec<XrCompositionLayerQuad> = self
            .panels
            .iter()
            .flatten()
            .filter(|p| p.shown && !p.removed && !views.is_empty())
            .map(|p| XrCompositionLayerQuad {
                ty: XR_TYPE_COMPOSITION_LAYER_QUAD,
                next: core::ptr::null(),
                layerFlags: XR_COMPOSITION_LAYER_BLEND_TEXTURE_SOURCE_ALPHA_BIT,
                space: self.space,
                eyeVisibility: XR_EYE_VISIBILITY_BOTH,
                subImage: sub_image(&p.chain, 0),
                pose: xr_posef(p.panel.pose),
                size: XrExtent2Df {
                    width: p.panel.size.x,
                    height: p.panel.size.y,
                },
            })
            .collect();
        let mut layers: Vec<*const XrCompositionLayerBaseHeader> =
            Vec::with_capacity(2 + quads.len());
        if through && let Some(p) = &passthrough {
            layers.push((p as *const XrCompositionLayerPassthroughFB).cast());
        }
        if !views.is_empty() {
            layers.push((&projection as *const XrCompositionLayerProjection).cast());
        }
        layers.extend(
            quads
                .iter()
                .map(|q| (q as *const XrCompositionLayerQuad).cast()),
        );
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
        gpu.enter();
        // SAFETY: the layers, the views and depths they point at and the
        // quads outlive the call; the backend's graphics are ready.
        let r = unsafe { (self.fns.xrEndFrame)(self.session, &info) };
        gpu.leave();
        check("xrEndFrame", r)?;
        Ok(())
    }

    /// Ends the session and lets go of its textures in `gpu`.
    pub fn close(self, gpu: &mut G) {
        for chain in &self.chains {
            for c in std::iter::once(&chain.color).chain(&chain.depth) {
                for &t in &c.images {
                    gpu.destroy_texture(t);
                }
            }
        }
        for p in self.panels.iter().flatten() {
            for &t in &p.chain.images {
                gpu.destroy_texture(t);
            }
        }
        gpu.enter();
        drop(self);
        gpu.leave();
    }
}

impl<G: XrBackend> Drop for Xr<G> {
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
                (fns.xrDestroySwapchain)(chain.color.swapchain);
                if let Some(d) = &chain.depth {
                    (fns.xrDestroySwapchain)(d.swapchain);
                }
            }
            for p in self.panels.iter().flatten() {
                (fns.xrDestroySwapchain)(p.chain.swapchain);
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
