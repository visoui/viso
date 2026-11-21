//! The OpenXR types, constants and entry points a session calls, as the
//! 1.0 headers lay them out: the loader is opened at run time and every
//! function but `xrGetInstanceProcAddr` is looked up through it, so a
//! device without a runtime never links against one.

#![allow(non_snake_case, non_camel_case_types, dead_code)]

use std::ffi::{c_char, c_void};

pub type XrResult = i32;
pub type XrStructureType = i32;
pub type XrBool32 = u32;
pub type XrFlags64 = u64;
pub type XrTime = i64;
pub type XrDuration = i64;
pub type XrVersion = u64;
pub type XrSystemId = u64;
pub type XrPath = u64;

pub type XrInstance = u64;
pub type XrSession = u64;
pub type XrSpace = u64;
pub type XrSwapchain = u64;
pub type XrActionSet = u64;
pub type XrAction = u64;
pub type XrHandTrackerEXT = u64;
pub type XrPassthroughFB = u64;
pub type XrPassthroughLayerFB = u64;

pub const NULL_HANDLE: u64 = 0;
pub const XR_TRUE: XrBool32 = 1;
pub const XR_FALSE: XrBool32 = 0;
pub const XR_NO_DURATION: XrDuration = 0;
pub const XR_INFINITE_DURATION: XrDuration = 0x7fff_ffff_ffff_ffff;

pub const fn xr_make_version(major: u64, minor: u64, patch: u64) -> XrVersion {
    (major << 48) | (minor << 32) | patch
}

// Results.
pub const XR_SUCCESS: XrResult = 0;
pub const XR_TIMEOUT_EXPIRED: XrResult = 1;
pub const XR_SESSION_LOSS_PENDING: XrResult = 3;
pub const XR_EVENT_UNAVAILABLE: XrResult = 4;
pub const XR_SPACE_BOUNDS_UNAVAILABLE: XrResult = 7;
pub const XR_SESSION_NOT_FOCUSED: XrResult = 8;
pub const XR_FRAME_DISCARDED: XrResult = 9;
pub const XR_ERROR_SESSION_LOST: XrResult = -17;
pub const XR_ERROR_EXTENSION_NOT_PRESENT: XrResult = -9;
pub const XR_ERROR_FORM_FACTOR_UNAVAILABLE: XrResult = -35;

// Structure types.
pub const XR_TYPE_EXTENSION_PROPERTIES: XrStructureType = 2;
pub const XR_TYPE_INSTANCE_CREATE_INFO: XrStructureType = 3;
pub const XR_TYPE_SYSTEM_GET_INFO: XrStructureType = 4;
pub const XR_TYPE_SYSTEM_PROPERTIES: XrStructureType = 5;
pub const XR_TYPE_VIEW_LOCATE_INFO: XrStructureType = 6;
pub const XR_TYPE_VIEW: XrStructureType = 7;
pub const XR_TYPE_SESSION_CREATE_INFO: XrStructureType = 8;
pub const XR_TYPE_SWAPCHAIN_CREATE_INFO: XrStructureType = 9;
pub const XR_TYPE_SESSION_BEGIN_INFO: XrStructureType = 10;
pub const XR_TYPE_VIEW_STATE: XrStructureType = 11;
pub const XR_TYPE_FRAME_END_INFO: XrStructureType = 12;
pub const XR_TYPE_HAPTIC_VIBRATION: XrStructureType = 13;
pub const XR_TYPE_EVENT_DATA_BUFFER: XrStructureType = 16;
pub const XR_TYPE_EVENT_DATA_INSTANCE_LOSS_PENDING: XrStructureType = 17;
pub const XR_TYPE_EVENT_DATA_SESSION_STATE_CHANGED: XrStructureType = 18;
pub const XR_TYPE_ACTION_STATE_BOOLEAN: XrStructureType = 23;
pub const XR_TYPE_ACTION_STATE_FLOAT: XrStructureType = 24;
pub const XR_TYPE_ACTION_STATE_VECTOR2F: XrStructureType = 25;
pub const XR_TYPE_ACTION_STATE_POSE: XrStructureType = 27;
pub const XR_TYPE_ACTION_SET_CREATE_INFO: XrStructureType = 28;
pub const XR_TYPE_ACTION_CREATE_INFO: XrStructureType = 29;
pub const XR_TYPE_INSTANCE_PROPERTIES: XrStructureType = 32;
pub const XR_TYPE_FRAME_WAIT_INFO: XrStructureType = 33;
pub const XR_TYPE_COMPOSITION_LAYER_PROJECTION: XrStructureType = 35;
pub const XR_TYPE_REFERENCE_SPACE_CREATE_INFO: XrStructureType = 37;
pub const XR_TYPE_ACTION_SPACE_CREATE_INFO: XrStructureType = 38;
pub const XR_TYPE_VIEW_CONFIGURATION_VIEW: XrStructureType = 41;
pub const XR_TYPE_SPACE_LOCATION: XrStructureType = 42;
pub const XR_TYPE_FRAME_STATE: XrStructureType = 44;
pub const XR_TYPE_FRAME_BEGIN_INFO: XrStructureType = 46;
pub const XR_TYPE_COMPOSITION_LAYER_PROJECTION_VIEW: XrStructureType = 48;
pub const XR_TYPE_INTERACTION_PROFILE_SUGGESTED_BINDING: XrStructureType = 51;
pub const XR_TYPE_EVENT_DATA_INTERACTION_PROFILE_CHANGED: XrStructureType = 52;
pub const XR_TYPE_INTERACTION_PROFILE_STATE: XrStructureType = 53;
pub const XR_TYPE_SWAPCHAIN_IMAGE_ACQUIRE_INFO: XrStructureType = 55;
pub const XR_TYPE_SWAPCHAIN_IMAGE_WAIT_INFO: XrStructureType = 56;
pub const XR_TYPE_SWAPCHAIN_IMAGE_RELEASE_INFO: XrStructureType = 57;
pub const XR_TYPE_ACTION_STATE_GET_INFO: XrStructureType = 58;
pub const XR_TYPE_HAPTIC_ACTION_INFO: XrStructureType = 59;
pub const XR_TYPE_SESSION_ACTION_SETS_ATTACH_INFO: XrStructureType = 60;
pub const XR_TYPE_ACTIONS_SYNC_INFO: XrStructureType = 61;
pub const XR_TYPE_INSTANCE_CREATE_INFO_ANDROID_KHR: XrStructureType = 1_000_008_000;
pub const XR_TYPE_LOADER_INIT_INFO_ANDROID_KHR: XrStructureType = 1_000_089_000;
pub const XR_TYPE_GRAPHICS_BINDING_OPENGL_ES_ANDROID_KHR: XrStructureType = 1_000_024_001;
pub const XR_TYPE_SWAPCHAIN_IMAGE_OPENGL_ES_KHR: XrStructureType = 1_000_024_002;
pub const XR_TYPE_GRAPHICS_REQUIREMENTS_OPENGL_ES_KHR: XrStructureType = 1_000_024_003;
pub const XR_TYPE_GRAPHICS_BINDING_EGL_MNDX: XrStructureType = 1_000_048_004;
pub const XR_TYPE_SYSTEM_HAND_TRACKING_PROPERTIES_EXT: XrStructureType = 1_000_051_000;
pub const XR_TYPE_HAND_TRACKER_CREATE_INFO_EXT: XrStructureType = 1_000_051_001;
pub const XR_TYPE_HAND_JOINTS_LOCATE_INFO_EXT: XrStructureType = 1_000_051_002;
pub const XR_TYPE_HAND_JOINT_LOCATIONS_EXT: XrStructureType = 1_000_051_003;
pub const XR_TYPE_SYSTEM_PASSTHROUGH_PROPERTIES_FB: XrStructureType = 1_000_118_000;
pub const XR_TYPE_PASSTHROUGH_CREATE_INFO_FB: XrStructureType = 1_000_118_001;
pub const XR_TYPE_PASSTHROUGH_LAYER_CREATE_INFO_FB: XrStructureType = 1_000_118_002;
pub const XR_TYPE_COMPOSITION_LAYER_PASSTHROUGH_FB: XrStructureType = 1_000_118_003;
pub const XR_TYPE_COMPOSITION_LAYER_QUAD: XrStructureType = 36;
pub const XR_TYPE_COMPOSITION_LAYER_DEPTH_INFO_KHR: XrStructureType = 1_000_010_000;
pub const XR_TYPE_GRAPHICS_BINDING_VULKAN_KHR: XrStructureType = 1_000_025_000;
pub const XR_TYPE_SWAPCHAIN_IMAGE_VULKAN_KHR: XrStructureType = 1_000_025_001;
pub const XR_TYPE_GRAPHICS_REQUIREMENTS_VULKAN_KHR: XrStructureType = 1_000_025_002;
pub const XR_TYPE_VULKAN_INSTANCE_CREATE_INFO_KHR: XrStructureType = 1_000_090_000;
pub const XR_TYPE_VULKAN_DEVICE_CREATE_INFO_KHR: XrStructureType = 1_000_090_001;
pub const XR_TYPE_VULKAN_GRAPHICS_DEVICE_GET_INFO_KHR: XrStructureType = 1_000_090_003;

// Enumerations.
pub const XR_FORM_FACTOR_HEAD_MOUNTED_DISPLAY: i32 = 1;
pub const XR_VIEW_CONFIGURATION_TYPE_PRIMARY_STEREO: i32 = 2;
pub const XR_ENVIRONMENT_BLEND_MODE_OPAQUE: i32 = 1;
pub const XR_ENVIRONMENT_BLEND_MODE_ADDITIVE: i32 = 2;
pub const XR_ENVIRONMENT_BLEND_MODE_ALPHA_BLEND: i32 = 3;
pub const XR_REFERENCE_SPACE_TYPE_VIEW: i32 = 1;
pub const XR_REFERENCE_SPACE_TYPE_LOCAL: i32 = 2;
pub const XR_REFERENCE_SPACE_TYPE_STAGE: i32 = 3;
pub const XR_ACTION_TYPE_BOOLEAN_INPUT: i32 = 1;
pub const XR_ACTION_TYPE_FLOAT_INPUT: i32 = 2;
pub const XR_ACTION_TYPE_VECTOR2F_INPUT: i32 = 3;
pub const XR_ACTION_TYPE_POSE_INPUT: i32 = 4;
pub const XR_ACTION_TYPE_VIBRATION_OUTPUT: i32 = 100;
pub const XR_HAND_LEFT_EXT: i32 = 1;
pub const XR_HAND_RIGHT_EXT: i32 = 2;
pub const XR_HAND_JOINT_SET_DEFAULT_EXT: i32 = 0;
pub const XR_HAND_JOINT_COUNT_EXT: usize = 26;
pub const XR_PASSTHROUGH_LAYER_PURPOSE_RECONSTRUCTION_FB: i32 = 0;

// Session states.
pub const XR_SESSION_STATE_IDLE: i32 = 1;
pub const XR_SESSION_STATE_READY: i32 = 2;
pub const XR_SESSION_STATE_SYNCHRONIZED: i32 = 3;
pub const XR_SESSION_STATE_VISIBLE: i32 = 4;
pub const XR_SESSION_STATE_FOCUSED: i32 = 5;
pub const XR_SESSION_STATE_STOPPING: i32 = 6;
pub const XR_SESSION_STATE_LOSS_PENDING: i32 = 7;
pub const XR_SESSION_STATE_EXITING: i32 = 8;

// Flags.
pub const XR_SWAPCHAIN_USAGE_COLOR_ATTACHMENT_BIT: XrFlags64 = 0x1;
pub const XR_SWAPCHAIN_USAGE_SAMPLED_BIT: XrFlags64 = 0x20;
pub const XR_COMPOSITION_LAYER_BLEND_TEXTURE_SOURCE_ALPHA_BIT: XrFlags64 = 0x2;
pub const XR_COMPOSITION_LAYER_UNPREMULTIPLIED_ALPHA_BIT: XrFlags64 = 0x4;
pub const XR_SPACE_LOCATION_ORIENTATION_VALID_BIT: XrFlags64 = 0x1;
pub const XR_SPACE_LOCATION_POSITION_VALID_BIT: XrFlags64 = 0x2;
pub const XR_VIEW_STATE_ORIENTATION_VALID_BIT: XrFlags64 = 0x1;
pub const XR_VIEW_STATE_POSITION_VALID_BIT: XrFlags64 = 0x2;
pub const XR_PASSTHROUGH_IS_RUNNING_AT_CREATION_BIT_FB: XrFlags64 = 0x1;
pub const XR_PASSTHROUGH_CAPABILITY_BIT_FB: XrFlags64 = 0x1;
pub const XR_SWAPCHAIN_USAGE_DEPTH_STENCIL_ATTACHMENT_BIT: XrFlags64 = 0x2;
pub const XR_SWAPCHAIN_USAGE_TRANSFER_SRC_BIT: XrFlags64 = 0x8;
pub const XR_EYE_VISIBILITY_BOTH: i32 = 0;

pub const XR_MAX_EXTENSION_NAME_SIZE: usize = 128;
pub const XR_MAX_APPLICATION_NAME_SIZE: usize = 128;
pub const XR_MAX_ENGINE_NAME_SIZE: usize = 128;
pub const XR_MAX_RUNTIME_NAME_SIZE: usize = 128;
pub const XR_MAX_SYSTEM_NAME_SIZE: usize = 256;
pub const XR_MAX_ACTION_SET_NAME_SIZE: usize = 64;
pub const XR_MAX_LOCALIZED_ACTION_SET_NAME_SIZE: usize = 128;
pub const XR_MAX_ACTION_NAME_SIZE: usize = 64;
pub const XR_MAX_LOCALIZED_ACTION_NAME_SIZE: usize = 128;

/// The `GL_SRGB8_ALPHA8` and `GL_RGBA8` swapchain formats.
pub const GL_SRGB8_ALPHA8: i64 = 0x8C43;
pub const GL_RGBA8: i64 = 0x8058;
/// The `GL_DEPTH_COMPONENT32F` swapchain format.
pub const GL_DEPTH_COMPONENT32F: i64 = 0x8CAC;
/// The `VkFormat`s a Vulkan session's swapchains are made in.
pub const VK_FORMAT_R8G8B8A8_SRGB: i64 = 43;
pub const VK_FORMAT_B8G8R8A8_SRGB: i64 = 50;
pub const VK_FORMAT_D32_SFLOAT: i64 = 126;

#[repr(C)]
#[derive(Debug, Clone, Copy, Default, PartialEq)]
pub struct XrVector2f {
    pub x: f32,
    pub y: f32,
}

#[repr(C)]
#[derive(Debug, Clone, Copy, Default, PartialEq)]
pub struct XrVector3f {
    pub x: f32,
    pub y: f32,
    pub z: f32,
}

#[repr(C)]
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct XrQuaternionf {
    pub x: f32,
    pub y: f32,
    pub z: f32,
    pub w: f32,
}

impl Default for XrQuaternionf {
    fn default() -> Self {
        XrQuaternionf {
            x: 0.0,
            y: 0.0,
            z: 0.0,
            w: 1.0,
        }
    }
}

#[repr(C)]
#[derive(Debug, Clone, Copy, Default, PartialEq)]
pub struct XrPosef {
    pub orientation: XrQuaternionf,
    pub position: XrVector3f,
}

#[repr(C)]
#[derive(Debug, Clone, Copy, Default, PartialEq)]
pub struct XrFovf {
    pub angleLeft: f32,
    pub angleRight: f32,
    pub angleUp: f32,
    pub angleDown: f32,
}

#[repr(C)]
#[derive(Debug, Clone, Copy, Default)]
pub struct XrOffset2Di {
    pub x: i32,
    pub y: i32,
}

#[repr(C)]
#[derive(Debug, Clone, Copy, Default)]
pub struct XrExtent2Di {
    pub width: i32,
    pub height: i32,
}

#[repr(C)]
#[derive(Debug, Clone, Copy, Default)]
pub struct XrRect2Di {
    pub offset: XrOffset2Di,
    pub extent: XrExtent2Di,
}

#[repr(C)]
#[derive(Clone, Copy)]
pub struct XrExtensionProperties {
    pub ty: XrStructureType,
    pub next: *mut c_void,
    pub extensionName: [c_char; XR_MAX_EXTENSION_NAME_SIZE],
    pub extensionVersion: u32,
}

#[repr(C)]
#[derive(Clone, Copy)]
pub struct XrApplicationInfo {
    pub applicationName: [c_char; XR_MAX_APPLICATION_NAME_SIZE],
    pub applicationVersion: u32,
    pub engineName: [c_char; XR_MAX_ENGINE_NAME_SIZE],
    pub engineVersion: u32,
    pub apiVersion: XrVersion,
}

#[repr(C)]
pub struct XrInstanceCreateInfo {
    pub ty: XrStructureType,
    pub next: *const c_void,
    pub createFlags: XrFlags64,
    pub applicationInfo: XrApplicationInfo,
    pub enabledApiLayerCount: u32,
    pub enabledApiLayerNames: *const *const c_char,
    pub enabledExtensionCount: u32,
    pub enabledExtensionNames: *const *const c_char,
}

#[repr(C)]
pub struct XrInstanceProperties {
    pub ty: XrStructureType,
    pub next: *mut c_void,
    pub runtimeVersion: XrVersion,
    pub runtimeName: [c_char; XR_MAX_RUNTIME_NAME_SIZE],
}

#[repr(C)]
pub struct XrSystemGetInfo {
    pub ty: XrStructureType,
    pub next: *const c_void,
    pub formFactor: i32,
}

#[repr(C)]
#[derive(Clone, Copy, Default)]
pub struct XrSystemGraphicsProperties {
    pub maxSwapchainImageHeight: u32,
    pub maxSwapchainImageWidth: u32,
    pub maxLayerCount: u32,
}

#[repr(C)]
#[derive(Clone, Copy, Default)]
pub struct XrSystemTrackingProperties {
    pub orientationTracking: XrBool32,
    pub positionTracking: XrBool32,
}

#[repr(C)]
pub struct XrSystemProperties {
    pub ty: XrStructureType,
    pub next: *mut c_void,
    pub systemId: XrSystemId,
    pub vendorId: u32,
    pub systemName: [c_char; XR_MAX_SYSTEM_NAME_SIZE],
    pub graphicsProperties: XrSystemGraphicsProperties,
    pub trackingProperties: XrSystemTrackingProperties,
}

#[repr(C)]
pub struct XrSystemHandTrackingPropertiesEXT {
    pub ty: XrStructureType,
    pub next: *mut c_void,
    pub supportsHandTracking: XrBool32,
}

#[repr(C)]
pub struct XrSystemPassthroughPropertiesFB {
    pub ty: XrStructureType,
    pub next: *const c_void,
    pub supportsPassthrough: XrBool32,
}

#[repr(C)]
#[derive(Clone, Copy)]
pub struct XrViewConfigurationView {
    pub ty: XrStructureType,
    pub next: *mut c_void,
    pub recommendedImageRectWidth: u32,
    pub maxImageRectWidth: u32,
    pub recommendedImageRectHeight: u32,
    pub maxImageRectHeight: u32,
    pub recommendedSwapchainSampleCount: u32,
    pub maxSwapchainSampleCount: u32,
}

#[repr(C)]
pub struct XrGraphicsRequirementsOpenGLESKHR {
    pub ty: XrStructureType,
    pub next: *mut c_void,
    pub minApiVersionSupported: XrVersion,
    pub maxApiVersionSupported: XrVersion,
}

/// `PFN_xrEglGetProcAddressMNDX`: EGL's `eglGetProcAddress`.
pub type PFN_xrEglGetProcAddressMNDX = unsafe extern "C" fn(*const c_char) -> *const c_void;

#[repr(C)]
pub struct XrGraphicsBindingEGLMNDX {
    pub ty: XrStructureType,
    pub next: *const c_void,
    pub getProcAddress: PFN_xrEglGetProcAddressMNDX,
    pub display: *mut c_void,
    pub config: *mut c_void,
    pub context: *mut c_void,
}

#[repr(C)]
pub struct XrGraphicsBindingOpenGLESAndroidKHR {
    pub ty: XrStructureType,
    pub next: *const c_void,
    pub display: *mut c_void,
    pub config: *mut c_void,
    pub context: *mut c_void,
}

#[repr(C)]
pub struct XrSessionCreateInfo {
    pub ty: XrStructureType,
    pub next: *const c_void,
    pub createFlags: XrFlags64,
    pub systemId: XrSystemId,
}

#[repr(C)]
pub struct XrSessionBeginInfo {
    pub ty: XrStructureType,
    pub next: *const c_void,
    pub primaryViewConfigurationType: i32,
}

#[repr(C)]
pub struct XrReferenceSpaceCreateInfo {
    pub ty: XrStructureType,
    pub next: *const c_void,
    pub referenceSpaceType: i32,
    pub poseInReferenceSpace: XrPosef,
}

#[repr(C)]
pub struct XrSwapchainCreateInfo {
    pub ty: XrStructureType,
    pub next: *const c_void,
    pub createFlags: XrFlags64,
    pub usageFlags: XrFlags64,
    pub format: i64,
    pub sampleCount: u32,
    pub width: u32,
    pub height: u32,
    pub faceCount: u32,
    pub arraySize: u32,
    pub mipCount: u32,
}

#[repr(C)]
#[derive(Clone, Copy)]
pub struct XrSwapchainImageOpenGLESKHR {
    pub ty: XrStructureType,
    pub next: *mut c_void,
    pub image: u32,
}

#[repr(C)]
pub struct XrSwapchainImageAcquireInfo {
    pub ty: XrStructureType,
    pub next: *const c_void,
}

#[repr(C)]
pub struct XrSwapchainImageWaitInfo {
    pub ty: XrStructureType,
    pub next: *const c_void,
    pub timeout: XrDuration,
}

#[repr(C)]
pub struct XrSwapchainImageReleaseInfo {
    pub ty: XrStructureType,
    pub next: *const c_void,
}

#[repr(C)]
pub struct XrFrameWaitInfo {
    pub ty: XrStructureType,
    pub next: *const c_void,
}

#[repr(C)]
pub struct XrFrameState {
    pub ty: XrStructureType,
    pub next: *mut c_void,
    pub predictedDisplayTime: XrTime,
    pub predictedDisplayPeriod: XrDuration,
    pub shouldRender: XrBool32,
}

#[repr(C)]
pub struct XrFrameBeginInfo {
    pub ty: XrStructureType,
    pub next: *const c_void,
}

#[repr(C)]
pub struct XrCompositionLayerBaseHeader {
    pub ty: XrStructureType,
    pub next: *const c_void,
    pub layerFlags: XrFlags64,
    pub space: XrSpace,
}

#[repr(C)]
pub struct XrFrameEndInfo {
    pub ty: XrStructureType,
    pub next: *const c_void,
    pub displayTime: XrTime,
    pub environmentBlendMode: i32,
    pub layerCount: u32,
    pub layers: *const *const XrCompositionLayerBaseHeader,
}

#[repr(C)]
#[derive(Clone, Copy)]
pub struct XrSwapchainSubImage {
    pub swapchain: XrSwapchain,
    pub imageRect: XrRect2Di,
    pub imageArrayIndex: u32,
}

#[repr(C)]
#[derive(Clone, Copy)]
pub struct XrCompositionLayerProjectionView {
    pub ty: XrStructureType,
    pub next: *const c_void,
    pub pose: XrPosef,
    pub fov: XrFovf,
    pub subImage: XrSwapchainSubImage,
}

#[repr(C)]
pub struct XrCompositionLayerProjection {
    pub ty: XrStructureType,
    pub next: *const c_void,
    pub layerFlags: XrFlags64,
    pub space: XrSpace,
    pub viewCount: u32,
    pub views: *const XrCompositionLayerProjectionView,
}

#[repr(C)]
pub struct XrCompositionLayerPassthroughFB {
    pub ty: XrStructureType,
    pub next: *const c_void,
    pub flags: XrFlags64,
    pub space: XrSpace,
    pub layerHandle: XrPassthroughLayerFB,
}

#[repr(C)]
pub struct XrViewLocateInfo {
    pub ty: XrStructureType,
    pub next: *const c_void,
    pub viewConfigurationType: i32,
    pub displayTime: XrTime,
    pub space: XrSpace,
}

#[repr(C)]
pub struct XrViewState {
    pub ty: XrStructureType,
    pub next: *mut c_void,
    pub viewStateFlags: XrFlags64,
}

#[repr(C)]
#[derive(Clone, Copy)]
pub struct XrView {
    pub ty: XrStructureType,
    pub next: *mut c_void,
    pub pose: XrPosef,
    pub fov: XrFovf,
}

/// Room for any event a runtime posts.
#[repr(C)]
pub struct XrEventDataBuffer {
    pub ty: XrStructureType,
    pub next: *const c_void,
    pub varying: [u8; 4000],
}

#[repr(C)]
pub struct XrEventDataSessionStateChanged {
    pub ty: XrStructureType,
    pub next: *const c_void,
    pub session: XrSession,
    pub state: i32,
    pub time: XrTime,
}

#[repr(C)]
pub struct XrActionSetCreateInfo {
    pub ty: XrStructureType,
    pub next: *const c_void,
    pub actionSetName: [c_char; XR_MAX_ACTION_SET_NAME_SIZE],
    pub localizedActionSetName: [c_char; XR_MAX_LOCALIZED_ACTION_SET_NAME_SIZE],
    pub priority: u32,
}

#[repr(C)]
pub struct XrActionCreateInfo {
    pub ty: XrStructureType,
    pub next: *const c_void,
    pub actionName: [c_char; XR_MAX_ACTION_NAME_SIZE],
    pub actionType: i32,
    pub countSubactionPaths: u32,
    pub subactionPaths: *const XrPath,
    pub localizedActionName: [c_char; XR_MAX_LOCALIZED_ACTION_NAME_SIZE],
}

#[repr(C)]
#[derive(Clone, Copy)]
pub struct XrActionSuggestedBinding {
    pub action: XrAction,
    pub binding: XrPath,
}

#[repr(C)]
pub struct XrInteractionProfileSuggestedBinding {
    pub ty: XrStructureType,
    pub next: *const c_void,
    pub interactionProfile: XrPath,
    pub countSuggestedBindings: u32,
    pub suggestedBindings: *const XrActionSuggestedBinding,
}

#[repr(C)]
pub struct XrSessionActionSetsAttachInfo {
    pub ty: XrStructureType,
    pub next: *const c_void,
    pub countActionSets: u32,
    pub actionSets: *const XrActionSet,
}

#[repr(C)]
pub struct XrActiveActionSet {
    pub actionSet: XrActionSet,
    pub subactionPath: XrPath,
}

#[repr(C)]
pub struct XrActionsSyncInfo {
    pub ty: XrStructureType,
    pub next: *const c_void,
    pub countActiveActionSets: u32,
    pub activeActionSets: *const XrActiveActionSet,
}

#[repr(C)]
pub struct XrActionStateGetInfo {
    pub ty: XrStructureType,
    pub next: *const c_void,
    pub action: XrAction,
    pub subactionPath: XrPath,
}

#[repr(C)]
pub struct XrActionStateBoolean {
    pub ty: XrStructureType,
    pub next: *mut c_void,
    pub currentState: XrBool32,
    pub changedSinceLastSync: XrBool32,
    pub lastChangeTime: XrTime,
    pub isActive: XrBool32,
}

#[repr(C)]
pub struct XrActionStateFloat {
    pub ty: XrStructureType,
    pub next: *mut c_void,
    pub currentState: f32,
    pub changedSinceLastSync: XrBool32,
    pub lastChangeTime: XrTime,
    pub isActive: XrBool32,
}

#[repr(C)]
pub struct XrActionStateVector2f {
    pub ty: XrStructureType,
    pub next: *mut c_void,
    pub currentState: XrVector2f,
    pub changedSinceLastSync: XrBool32,
    pub lastChangeTime: XrTime,
    pub isActive: XrBool32,
}

#[repr(C)]
pub struct XrActionStatePose {
    pub ty: XrStructureType,
    pub next: *mut c_void,
    pub isActive: XrBool32,
}

#[repr(C)]
pub struct XrActionSpaceCreateInfo {
    pub ty: XrStructureType,
    pub next: *const c_void,
    pub action: XrAction,
    pub subactionPath: XrPath,
    pub poseInActionSpace: XrPosef,
}

#[repr(C)]
pub struct XrSpaceLocation {
    pub ty: XrStructureType,
    pub next: *mut c_void,
    pub locationFlags: XrFlags64,
    pub pose: XrPosef,
}

#[repr(C)]
pub struct XrHapticVibration {
    pub ty: XrStructureType,
    pub next: *const c_void,
    pub duration: XrDuration,
    pub frequency: f32,
    pub amplitude: f32,
}

#[repr(C)]
pub struct XrHapticActionInfo {
    pub ty: XrStructureType,
    pub next: *const c_void,
    pub action: XrAction,
    pub subactionPath: XrPath,
}

#[repr(C)]
pub struct XrHandTrackerCreateInfoEXT {
    pub ty: XrStructureType,
    pub next: *const c_void,
    pub hand: i32,
    pub handJointSet: i32,
}

#[repr(C)]
pub struct XrHandJointsLocateInfoEXT {
    pub ty: XrStructureType,
    pub next: *const c_void,
    pub baseSpace: XrSpace,
    pub time: XrTime,
}

#[repr(C)]
#[derive(Clone, Copy, Default)]
pub struct XrHandJointLocationEXT {
    pub locationFlags: XrFlags64,
    pub pose: XrPosef,
    pub radius: f32,
}

#[repr(C)]
pub struct XrHandJointLocationsEXT {
    pub ty: XrStructureType,
    pub next: *mut c_void,
    pub isActive: XrBool32,
    pub jointCount: u32,
    pub jointLocations: *mut XrHandJointLocationEXT,
}

#[repr(C)]
pub struct XrPassthroughCreateInfoFB {
    pub ty: XrStructureType,
    pub next: *const c_void,
    pub flags: XrFlags64,
}

#[repr(C)]
pub struct XrPassthroughLayerCreateInfoFB {
    pub ty: XrStructureType,
    pub next: *const c_void,
    pub passthrough: XrPassthroughFB,
    pub flags: XrFlags64,
    pub purpose: i32,
}

#[repr(C)]
#[derive(Clone, Copy, Default)]
pub struct XrExtent2Df {
    pub width: f32,
    pub height: f32,
}

/// A flat rectangle in the world showing a swapchain image.
#[repr(C)]
pub struct XrCompositionLayerQuad {
    pub ty: XrStructureType,
    pub next: *const c_void,
    pub layerFlags: XrFlags64,
    pub space: XrSpace,
    pub eyeVisibility: i32,
    pub subImage: XrSwapchainSubImage,
    pub pose: XrPosef,
    pub size: XrExtent2Df,
}

/// `XR_KHR_composition_layer_depth`'s, chained to a projection view: the
/// view's depth image and the distances its depth range maps from.
#[repr(C)]
pub struct XrCompositionLayerDepthInfoKHR {
    pub ty: XrStructureType,
    pub next: *const c_void,
    pub subImage: XrSwapchainSubImage,
    pub minDepth: f32,
    pub maxDepth: f32,
    pub nearZ: f32,
    pub farZ: f32,
}

/// A Vulkan session's swapchain image.
#[repr(C)]
#[derive(Clone, Copy)]
pub struct XrSwapchainImageVulkanKHR {
    pub ty: XrStructureType,
    pub next: *mut c_void,
    pub image: u64,
}

#[repr(C)]
pub struct XrGraphicsRequirementsVulkanKHR {
    pub ty: XrStructureType,
    pub next: *mut c_void,
    pub minApiVersionSupported: XrVersion,
    pub maxApiVersionSupported: XrVersion,
}

/// `XR_KHR_vulkan_enable2`'s: the Vulkan instance the runtime makes.
#[repr(C)]
pub struct XrVulkanInstanceCreateInfoKHR {
    pub ty: XrStructureType,
    pub next: *const c_void,
    pub systemId: XrSystemId,
    pub createFlags: XrFlags64,
    pub pfnGetInstanceProcAddr: *const c_void,
    pub vulkanCreateInfo: *const c_void,
    pub vulkanAllocator: *const c_void,
}

/// `XR_KHR_vulkan_enable2`'s: the Vulkan device the runtime makes.
#[repr(C)]
pub struct XrVulkanDeviceCreateInfoKHR {
    pub ty: XrStructureType,
    pub next: *const c_void,
    pub systemId: XrSystemId,
    pub createFlags: XrFlags64,
    pub pfnGetInstanceProcAddr: *const c_void,
    pub vulkanPhysicalDevice: *mut c_void,
    pub vulkanCreateInfo: *const c_void,
    pub vulkanAllocator: *const c_void,
}

#[repr(C)]
pub struct XrVulkanGraphicsDeviceGetInfoKHR {
    pub ty: XrStructureType,
    pub next: *const c_void,
    pub systemId: XrSystemId,
    pub vulkanInstance: *mut c_void,
}

/// A Vulkan session's graphics: the instance, physical device, device and
/// queue it submits on.
#[repr(C)]
pub struct XrGraphicsBindingVulkanKHR {
    pub ty: XrStructureType,
    pub next: *const c_void,
    pub instance: *mut c_void,
    pub physicalDevice: *mut c_void,
    pub device: *mut c_void,
    pub queueFamilyIndex: u32,
    pub queueIndex: u32,
}

/// `XR_KHR_loader_init_android`'s: the VM and application context the
/// loader finds the runtime through.
#[repr(C)]
pub struct XrLoaderInitInfoAndroidKHR {
    pub ty: XrStructureType,
    pub next: *const c_void,
    pub applicationVM: *mut c_void,
    pub applicationContext: *mut c_void,
}

/// `XR_KHR_android_create_instance`'s, chained to the instance's create info.
#[repr(C)]
pub struct XrInstanceCreateInfoAndroidKHR {
    pub ty: XrStructureType,
    pub next: *const c_void,
    pub applicationVM: *mut c_void,
    pub applicationActivity: *mut c_void,
}

pub type PFN_xrVoidFunction = Option<unsafe extern "system" fn()>;
pub type PFN_xrGetInstanceProcAddr =
    unsafe extern "system" fn(XrInstance, *const c_char, *mut PFN_xrVoidFunction) -> XrResult;

/// Declares the table of entry points looked up through
/// `xrGetInstanceProcAddr`, each by its name.
macro_rules! entry_points {
    ($($name:ident: fn($($arg:ty),* $(,)?);)*) => {
        /// The entry points a session calls, looked up for one instance.
        #[derive(Clone, Copy)]
        pub struct Fns {
            $(pub $name: unsafe extern "system" fn($($arg),*) -> XrResult,)*
        }

        impl Fns {
            /// Each entry point for `instance` (`NULL_HANDLE` for those
            /// called before there is one), or the name of the first the
            /// runtime does not have.
            ///
            /// # Safety
            ///
            /// `get` is the loader's `xrGetInstanceProcAddr` and
            /// `instance` one of its instances or `NULL_HANDLE`.
            pub unsafe fn load(
                get: PFN_xrGetInstanceProcAddr,
                instance: XrInstance,
                optional: &[&str],
            ) -> Result<Fns, &'static str> {
                Ok(Fns {
                    $($name: {
                        let mut f: PFN_xrVoidFunction = None;
                        let name = concat!(stringify!($name), "\0");
                        // SAFETY: `name` is NUL-terminated; `f` is written
                        // by the loader.
                        unsafe { get(instance, name.as_ptr().cast(), &mut f) };
                        match f {
                            // SAFETY: the loader returned the entry point
                            // of this name, whose signature the headers fix.
                            Some(f) => unsafe { core::mem::transmute::<unsafe extern "system" fn(), unsafe extern "system" fn($($arg),*) -> XrResult>(f) },
                            None if optional.contains(&stringify!($name)) => {
                                missing::$name
                            }
                            None => return Err(stringify!($name)),
                        }
                    },)*
                })
            }
        }

        /// Stand-ins for an extension's entry points the runtime lacks,
        /// answering that the extension is not there.
        mod missing {
            use super::*;
            $(
                pub unsafe extern "system" fn $name($(_: $arg),*) -> XrResult {
                    XR_ERROR_EXTENSION_NOT_PRESENT
                }
            )*
        }
    };
}

entry_points! {
    xrEnumerateInstanceExtensionProperties: fn(*const c_char, u32, *mut u32, *mut XrExtensionProperties);
    xrCreateInstance: fn(*const XrInstanceCreateInfo, *mut XrInstance);
    xrDestroyInstance: fn(XrInstance);
    xrGetInstanceProperties: fn(XrInstance, *mut XrInstanceProperties);
    xrGetSystem: fn(XrInstance, *const XrSystemGetInfo, *mut XrSystemId);
    xrGetSystemProperties: fn(XrInstance, XrSystemId, *mut XrSystemProperties);
    xrEnumerateViewConfigurationViews: fn(XrInstance, XrSystemId, i32, u32, *mut u32, *mut XrViewConfigurationView);
    xrEnumerateEnvironmentBlendModes: fn(XrInstance, XrSystemId, i32, u32, *mut u32, *mut i32);
    xrGetOpenGLESGraphicsRequirementsKHR: fn(XrInstance, XrSystemId, *mut XrGraphicsRequirementsOpenGLESKHR);
    xrCreateSession: fn(XrInstance, *const XrSessionCreateInfo, *mut XrSession);
    xrDestroySession: fn(XrSession);
    xrBeginSession: fn(XrSession, *const XrSessionBeginInfo);
    xrEndSession: fn(XrSession);
    xrRequestExitSession: fn(XrSession);
    xrPollEvent: fn(XrInstance, *mut XrEventDataBuffer);
    xrCreateReferenceSpace: fn(XrSession, *const XrReferenceSpaceCreateInfo, *mut XrSpace);
    xrDestroySpace: fn(XrSpace);
    xrLocateSpace: fn(XrSpace, XrSpace, XrTime, *mut XrSpaceLocation);
    xrEnumerateSwapchainFormats: fn(XrSession, u32, *mut u32, *mut i64);
    xrCreateSwapchain: fn(XrSession, *const XrSwapchainCreateInfo, *mut XrSwapchain);
    xrDestroySwapchain: fn(XrSwapchain);
    xrEnumerateSwapchainImages: fn(XrSwapchain, u32, *mut u32, *mut c_void);
    xrAcquireSwapchainImage: fn(XrSwapchain, *const XrSwapchainImageAcquireInfo, *mut u32);
    xrWaitSwapchainImage: fn(XrSwapchain, *const XrSwapchainImageWaitInfo);
    xrReleaseSwapchainImage: fn(XrSwapchain, *const XrSwapchainImageReleaseInfo);
    xrWaitFrame: fn(XrSession, *const XrFrameWaitInfo, *mut XrFrameState);
    xrBeginFrame: fn(XrSession, *const XrFrameBeginInfo);
    xrEndFrame: fn(XrSession, *const XrFrameEndInfo);
    xrLocateViews: fn(XrSession, *const XrViewLocateInfo, *mut XrViewState, u32, *mut u32, *mut XrView);
    xrStringToPath: fn(XrInstance, *const c_char, *mut XrPath);
    xrCreateActionSet: fn(XrInstance, *const XrActionSetCreateInfo, *mut XrActionSet);
    xrDestroyActionSet: fn(XrActionSet);
    xrCreateAction: fn(XrActionSet, *const XrActionCreateInfo, *mut XrAction);
    xrSuggestInteractionProfileBindings: fn(XrInstance, *const XrInteractionProfileSuggestedBinding);
    xrAttachSessionActionSets: fn(XrSession, *const XrSessionActionSetsAttachInfo);
    xrSyncActions: fn(XrSession, *const XrActionsSyncInfo);
    xrGetActionStateBoolean: fn(XrSession, *const XrActionStateGetInfo, *mut XrActionStateBoolean);
    xrGetActionStateFloat: fn(XrSession, *const XrActionStateGetInfo, *mut XrActionStateFloat);
    xrGetActionStateVector2f: fn(XrSession, *const XrActionStateGetInfo, *mut XrActionStateVector2f);
    xrGetActionStatePose: fn(XrSession, *const XrActionStateGetInfo, *mut XrActionStatePose);
    xrCreateActionSpace: fn(XrSession, *const XrActionSpaceCreateInfo, *mut XrSpace);
    xrApplyHapticFeedback: fn(XrSession, *const XrHapticActionInfo, *const XrHapticVibration);
    xrStopHapticFeedback: fn(XrSession, *const XrHapticActionInfo);
    xrCreateHandTrackerEXT: fn(XrSession, *const XrHandTrackerCreateInfoEXT, *mut XrHandTrackerEXT);
    xrDestroyHandTrackerEXT: fn(XrHandTrackerEXT);
    xrLocateHandJointsEXT: fn(XrHandTrackerEXT, *const XrHandJointsLocateInfoEXT, *mut XrHandJointLocationsEXT);
    xrCreatePassthroughFB: fn(XrSession, *const XrPassthroughCreateInfoFB, *mut XrPassthroughFB);
    xrDestroyPassthroughFB: fn(XrPassthroughFB);
    xrPassthroughStartFB: fn(XrPassthroughFB);
    xrPassthroughPauseFB: fn(XrPassthroughFB);
    xrCreatePassthroughLayerFB: fn(XrSession, *const XrPassthroughLayerCreateInfoFB, *mut XrPassthroughLayerFB);
    xrDestroyPassthroughLayerFB: fn(XrPassthroughLayerFB);
    xrPassthroughLayerResumeFB: fn(XrPassthroughLayerFB);
    xrGetVulkanGraphicsRequirements2KHR: fn(XrInstance, XrSystemId, *mut XrGraphicsRequirementsVulkanKHR);
    xrCreateVulkanInstanceKHR: fn(XrInstance, *const XrVulkanInstanceCreateInfoKHR, *mut *mut c_void, *mut i32);
    xrGetVulkanGraphicsDevice2KHR: fn(XrInstance, *const XrVulkanGraphicsDeviceGetInfoKHR, *mut *mut c_void);
    xrCreateVulkanDeviceKHR: fn(XrInstance, *const XrVulkanDeviceCreateInfoKHR, *mut *mut c_void, *mut i32);
}

/// The entry points of the extensions a session may go without.
pub const OPTIONAL: &[&str] = &[
    "xrGetOpenGLESGraphicsRequirementsKHR",
    "xrCreateHandTrackerEXT",
    "xrDestroyHandTrackerEXT",
    "xrLocateHandJointsEXT",
    "xrCreatePassthroughFB",
    "xrDestroyPassthroughFB",
    "xrPassthroughStartFB",
    "xrPassthroughPauseFB",
    "xrCreatePassthroughLayerFB",
    "xrDestroyPassthroughLayerFB",
    "xrPassthroughLayerResumeFB",
    "xrGetVulkanGraphicsRequirements2KHR",
    "xrCreateVulkanInstanceKHR",
    "xrGetVulkanGraphicsDevice2KHR",
    "xrCreateVulkanDeviceKHR",
];

/// A fixed-size C string field holding `s`, truncated to fit.
pub fn c_name<const N: usize>(s: &str) -> [c_char; N] {
    let mut out = [0 as c_char; N];
    for (o, b) in out.iter_mut().zip(s.bytes().take(N - 1)) {
        *o = b as c_char;
    }
    out
}

/// The string a fixed-size C string field holds.
pub fn from_c_name(field: &[c_char]) -> String {
    let bytes: Vec<u8> = field
        .iter()
        .take_while(|&&c| c != 0)
        .map(|&c| c as u8)
        .collect();
    String::from_utf8_lossy(&bytes).into_owned()
}

#[cfg(test)]
mod tests {
    use core::mem::{offset_of, size_of};

    use super::*;

    /// Sizes and offsets as a 64-bit build of the 1.0 headers lays them
    /// out (printed by a C program against `openxr.h`).
    #[test]
    #[cfg(target_pointer_width = "64")]
    fn the_structures_lay_out_as_the_headers_do() {
        assert_eq!(size_of::<XrExtensionProperties>(), 152);
        assert_eq!(size_of::<XrApplicationInfo>(), 272);
        assert_eq!(size_of::<XrInstanceCreateInfo>(), 328);
        assert_eq!(offset_of!(XrInstanceCreateInfo, enabledExtensionNames), 320);
        assert_eq!(size_of::<XrSystemProperties>(), 304);
        assert_eq!(size_of::<XrViewConfigurationView>(), 40);
        assert_eq!(size_of::<XrGraphicsBindingEGLMNDX>(), 48);
        assert_eq!(size_of::<XrSwapchainCreateInfo>(), 64);
        assert_eq!(size_of::<XrSwapchainImageOpenGLESKHR>(), 24);
        assert_eq!(size_of::<XrFrameState>(), 40);
        assert_eq!(size_of::<XrFrameEndInfo>(), 40);
        assert_eq!(size_of::<XrCompositionLayerProjectionView>(), 96);
        assert_eq!(offset_of!(XrCompositionLayerProjectionView, subImage), 64);
        assert_eq!(size_of::<XrCompositionLayerProjection>(), 48);
        assert_eq!(size_of::<XrView>(), 64);
        assert_eq!(size_of::<XrEventDataBuffer>(), 4016);
        assert_eq!(size_of::<XrEventDataSessionStateChanged>(), 40);
        assert_eq!(size_of::<XrActionSetCreateInfo>(), 216);
        assert_eq!(size_of::<XrActionCreateInfo>(), 224);
        assert_eq!(offset_of!(XrActionCreateInfo, localizedActionName), 96);
        assert_eq!(size_of::<XrActionStateFloat>(), 40);
        assert_eq!(size_of::<XrActionStateVector2f>(), 48);
        assert_eq!(size_of::<XrSpaceLocation>(), 56);
        assert_eq!(size_of::<XrHandJointLocationEXT>(), 40);
        assert_eq!(size_of::<XrHandJointLocationsEXT>(), 32);
        assert_eq!(size_of::<XrCompositionLayerPassthroughFB>(), 40);
        assert_eq!(size_of::<XrInstanceProperties>(), 152);
        assert_eq!(size_of::<XrSystemGetInfo>(), 24);
        assert_eq!(size_of::<XrSessionCreateInfo>(), 32);
        assert_eq!(size_of::<XrReferenceSpaceCreateInfo>(), 48);
        assert_eq!(size_of::<XrSwapchainSubImage>(), 32);
        assert_eq!(size_of::<XrViewLocateInfo>(), 40);
        assert_eq!(size_of::<XrViewState>(), 24);
        assert_eq!(size_of::<XrActionSuggestedBinding>(), 16);
        assert_eq!(size_of::<XrInteractionProfileSuggestedBinding>(), 40);
        assert_eq!(size_of::<XrActionStateBoolean>(), 40);
        assert_eq!(size_of::<XrActionStatePose>(), 24);
        assert_eq!(size_of::<XrActionSpaceCreateInfo>(), 64);
        assert_eq!(size_of::<XrHapticVibration>(), 32);
        assert_eq!(size_of::<XrHapticActionInfo>(), 32);
        assert_eq!(size_of::<XrHandTrackerCreateInfoEXT>(), 24);
        assert_eq!(size_of::<XrHandJointsLocateInfoEXT>(), 32);
        assert_eq!(size_of::<XrPassthroughCreateInfoFB>(), 24);
        assert_eq!(size_of::<XrPassthroughLayerCreateInfoFB>(), 40);
        assert_eq!(size_of::<XrGraphicsRequirementsOpenGLESKHR>(), 32);
        assert_eq!(size_of::<XrSystemHandTrackingPropertiesEXT>(), 24);
        assert_eq!(size_of::<XrSystemPassthroughPropertiesFB>(), 24);
        assert_eq!(size_of::<XrActiveActionSet>(), 16);
        assert_eq!(size_of::<XrActionsSyncInfo>(), 32);
        assert_eq!(size_of::<XrSessionActionSetsAttachInfo>(), 32);
        assert_eq!(size_of::<XrActionStateGetInfo>(), 32);
        assert_eq!(size_of::<XrSwapchainImageWaitInfo>(), 24);
        assert_eq!(size_of::<XrLoaderInitInfoAndroidKHR>(), 32);
        assert_eq!(size_of::<XrInstanceCreateInfoAndroidKHR>(), 32);
        assert_eq!(size_of::<XrCompositionLayerQuad>(), 112);
        assert_eq!(offset_of!(XrCompositionLayerQuad, eyeVisibility), 32);
        assert_eq!(offset_of!(XrCompositionLayerQuad, subImage), 40);
        assert_eq!(offset_of!(XrCompositionLayerQuad, pose), 72);
        assert_eq!(offset_of!(XrCompositionLayerQuad, size), 100);
        assert_eq!(size_of::<XrCompositionLayerDepthInfoKHR>(), 64);
        assert_eq!(offset_of!(XrCompositionLayerDepthInfoKHR, minDepth), 48);
        assert_eq!(size_of::<XrSwapchainImageVulkanKHR>(), 24);
        assert_eq!(size_of::<XrGraphicsRequirementsVulkanKHR>(), 32);
        assert_eq!(size_of::<XrVulkanInstanceCreateInfoKHR>(), 56);
        assert_eq!(size_of::<XrVulkanDeviceCreateInfoKHR>(), 64);
        assert_eq!(size_of::<XrVulkanGraphicsDeviceGetInfoKHR>(), 32);
        assert_eq!(size_of::<XrGraphicsBindingVulkanKHR>(), 48);
        assert_eq!(offset_of!(XrGraphicsBindingVulkanKHR, queueIndex), 44);
    }

    /// The constants as the headers define them.
    #[test]
    fn the_constants_are_the_headers() {
        assert_eq!(
            XR_TYPE_GRAPHICS_BINDING_OPENGL_ES_ANDROID_KHR as i64,
            1000024001
        );
        assert_eq!(XR_TYPE_SWAPCHAIN_IMAGE_OPENGL_ES_KHR as i64, 1000024002);
        assert_eq!(
            XR_TYPE_GRAPHICS_REQUIREMENTS_OPENGL_ES_KHR as i64,
            1000024003
        );
        assert_eq!(XR_TYPE_GRAPHICS_BINDING_EGL_MNDX as i64, 1000048004);
        assert_eq!(
            XR_TYPE_SYSTEM_HAND_TRACKING_PROPERTIES_EXT as i64,
            1000051000
        );
        assert_eq!(XR_TYPE_HAND_TRACKER_CREATE_INFO_EXT as i64, 1000051001);
        assert_eq!(XR_TYPE_HAND_JOINTS_LOCATE_INFO_EXT as i64, 1000051002);
        assert_eq!(XR_TYPE_HAND_JOINT_LOCATIONS_EXT as i64, 1000051003);
        assert_eq!(XR_TYPE_SYSTEM_PASSTHROUGH_PROPERTIES_FB as i64, 1000118000);
        assert_eq!(XR_TYPE_PASSTHROUGH_CREATE_INFO_FB as i64, 1000118001);
        assert_eq!(XR_TYPE_PASSTHROUGH_LAYER_CREATE_INFO_FB as i64, 1000118002);
        assert_eq!(XR_TYPE_COMPOSITION_LAYER_PASSTHROUGH_FB as i64, 1000118003);
        assert_eq!(XR_TYPE_EXTENSION_PROPERTIES as i64, 2);
        assert_eq!(XR_TYPE_INSTANCE_CREATE_INFO as i64, 3);
        assert_eq!(XR_TYPE_SYSTEM_GET_INFO as i64, 4);
        assert_eq!(XR_TYPE_SYSTEM_PROPERTIES as i64, 5);
        assert_eq!(XR_TYPE_VIEW_LOCATE_INFO as i64, 6);
        assert_eq!(XR_TYPE_VIEW as i64, 7);
        assert_eq!(XR_TYPE_SESSION_CREATE_INFO as i64, 8);
        assert_eq!(XR_TYPE_SWAPCHAIN_CREATE_INFO as i64, 9);
        assert_eq!(XR_TYPE_SESSION_BEGIN_INFO as i64, 10);
        assert_eq!(XR_TYPE_VIEW_STATE as i64, 11);
        assert_eq!(XR_TYPE_FRAME_END_INFO as i64, 12);
        assert_eq!(XR_TYPE_HAPTIC_VIBRATION as i64, 13);
        assert_eq!(XR_TYPE_EVENT_DATA_BUFFER as i64, 16);
        assert_eq!(XR_TYPE_EVENT_DATA_INSTANCE_LOSS_PENDING as i64, 17);
        assert_eq!(XR_TYPE_EVENT_DATA_SESSION_STATE_CHANGED as i64, 18);
        assert_eq!(XR_TYPE_ACTION_STATE_BOOLEAN as i64, 23);
        assert_eq!(XR_TYPE_ACTION_STATE_FLOAT as i64, 24);
        assert_eq!(XR_TYPE_ACTION_STATE_VECTOR2F as i64, 25);
        assert_eq!(XR_TYPE_ACTION_STATE_POSE as i64, 27);
        assert_eq!(XR_TYPE_ACTION_SET_CREATE_INFO as i64, 28);
        assert_eq!(XR_TYPE_ACTION_CREATE_INFO as i64, 29);
        assert_eq!(XR_TYPE_INSTANCE_PROPERTIES as i64, 32);
        assert_eq!(XR_TYPE_FRAME_WAIT_INFO as i64, 33);
        assert_eq!(XR_TYPE_COMPOSITION_LAYER_PROJECTION as i64, 35);
        assert_eq!(XR_TYPE_REFERENCE_SPACE_CREATE_INFO as i64, 37);
        assert_eq!(XR_TYPE_ACTION_SPACE_CREATE_INFO as i64, 38);
        assert_eq!(XR_TYPE_VIEW_CONFIGURATION_VIEW as i64, 41);
        assert_eq!(XR_TYPE_SPACE_LOCATION as i64, 42);
        assert_eq!(XR_TYPE_FRAME_STATE as i64, 44);
        assert_eq!(XR_TYPE_FRAME_BEGIN_INFO as i64, 46);
        assert_eq!(XR_TYPE_COMPOSITION_LAYER_PROJECTION_VIEW as i64, 48);
        assert_eq!(XR_TYPE_INTERACTION_PROFILE_SUGGESTED_BINDING as i64, 51);
        assert_eq!(XR_TYPE_EVENT_DATA_INTERACTION_PROFILE_CHANGED as i64, 52);
        assert_eq!(XR_TYPE_INTERACTION_PROFILE_STATE as i64, 53);
        assert_eq!(XR_TYPE_SWAPCHAIN_IMAGE_ACQUIRE_INFO as i64, 55);
        assert_eq!(XR_TYPE_SWAPCHAIN_IMAGE_WAIT_INFO as i64, 56);
        assert_eq!(XR_TYPE_SWAPCHAIN_IMAGE_RELEASE_INFO as i64, 57);
        assert_eq!(XR_TYPE_ACTION_STATE_GET_INFO as i64, 58);
        assert_eq!(XR_TYPE_HAPTIC_ACTION_INFO as i64, 59);
        assert_eq!(XR_TYPE_SESSION_ACTION_SETS_ATTACH_INFO as i64, 60);
        assert_eq!(XR_TYPE_ACTIONS_SYNC_INFO as i64, 61);
        assert_eq!(XR_ERROR_SESSION_LOST as i64, -17);
        assert_eq!(XR_ERROR_EXTENSION_NOT_PRESENT as i64, -9);
        assert_eq!(XR_ERROR_FORM_FACTOR_UNAVAILABLE as i64, -35);
        assert_eq!(XR_SESSION_LOSS_PENDING as i64, 3);
        assert_eq!(XR_EVENT_UNAVAILABLE as i64, 4);
        assert_eq!(XR_SESSION_NOT_FOCUSED as i64, 8);
        assert_eq!(XR_FRAME_DISCARDED as i64, 9);
        assert_eq!(XR_TIMEOUT_EXPIRED as i64, 1);
        assert_eq!(XR_SPACE_BOUNDS_UNAVAILABLE as i64, 7);
        assert_eq!(XR_SWAPCHAIN_USAGE_COLOR_ATTACHMENT_BIT as i64, 1);
        assert_eq!(XR_SWAPCHAIN_USAGE_SAMPLED_BIT as i64, 32);
        assert_eq!(
            XR_COMPOSITION_LAYER_BLEND_TEXTURE_SOURCE_ALPHA_BIT as i64,
            2
        );
        assert_eq!(XR_COMPOSITION_LAYER_UNPREMULTIPLIED_ALPHA_BIT as i64, 4);
        assert_eq!(XR_PASSTHROUGH_IS_RUNNING_AT_CREATION_BIT_FB as i64, 1);
        assert_eq!(XR_PASSTHROUGH_CAPABILITY_BIT_FB as i64, 1);
        assert_eq!(XR_ACTION_TYPE_VIBRATION_OUTPUT as i64, 100);
        assert_eq!(XR_PASSTHROUGH_LAYER_PURPOSE_RECONSTRUCTION_FB as i64, 0);
        assert_eq!(XR_HAND_JOINT_SET_DEFAULT_EXT as i64, 0);
        assert_eq!(XR_HAND_JOINT_COUNT_EXT as i64, 26);
        assert_eq!(XR_MAX_SYSTEM_NAME_SIZE as i64, 256);
        assert_eq!(XR_MAX_ACTION_SET_NAME_SIZE as i64, 64);
        assert_eq!(XR_MAX_LOCALIZED_ACTION_SET_NAME_SIZE as i64, 128);
        assert_eq!(XR_MAX_ACTION_NAME_SIZE as i64, 64);
        assert_eq!(XR_MAX_LOCALIZED_ACTION_NAME_SIZE as i64, 128);
        assert_eq!(XR_MAX_RUNTIME_NAME_SIZE as i64, 128);
        assert_eq!(XR_TYPE_COMPOSITION_LAYER_QUAD as i64, 36);
        assert_eq!(XR_TYPE_COMPOSITION_LAYER_DEPTH_INFO_KHR as i64, 1000010000);
        assert_eq!(XR_TYPE_GRAPHICS_BINDING_VULKAN_KHR as i64, 1000025000);
        assert_eq!(XR_TYPE_SWAPCHAIN_IMAGE_VULKAN_KHR as i64, 1000025001);
        assert_eq!(XR_TYPE_GRAPHICS_REQUIREMENTS_VULKAN_KHR as i64, 1000025002);
        assert_eq!(XR_TYPE_VULKAN_INSTANCE_CREATE_INFO_KHR as i64, 1000090000);
        assert_eq!(XR_TYPE_VULKAN_DEVICE_CREATE_INFO_KHR as i64, 1000090001);
        assert_eq!(
            XR_TYPE_VULKAN_GRAPHICS_DEVICE_GET_INFO_KHR as i64,
            1000090003
        );
        assert_eq!(XR_SWAPCHAIN_USAGE_DEPTH_STENCIL_ATTACHMENT_BIT as i64, 2);
        assert_eq!(XR_SWAPCHAIN_USAGE_TRANSFER_SRC_BIT as i64, 8);
        assert_eq!(XR_EYE_VISIBILITY_BOTH as i64, 0);
    }
}
