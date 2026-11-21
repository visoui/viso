//! The two backends a session draws with, as the session sees them: what
//! a runtime call needs of the backend around it, the swapchain formats
//! each takes, and a runtime's image as a backend texture. And the host
//! through which the runtime makes the Vulkan backend's instance and
//! device (`XR_KHR_vulkan_enable2`).

use std::ffi::c_void;

use viso_gpu::{Gles3Backend, GpuBackend, TextureFormat, TextureId, VulkanBackend, VulkanHost};

use crate::sys::*;

/// A backend a session draws with: [`Gles3Backend`] ([`Xr::new`]) or
/// [`VulkanBackend`] ([`Xr::new_vulkan`]).
///
/// [`Xr::new`]: crate::Xr::new
/// [`Xr::new_vulkan`]: crate::Xr::new_vulkan
pub trait XrBackend: GpuBackend + sealed::Graphics {}

impl XrBackend for Gles3Backend {}
impl XrBackend for VulkanBackend {}

pub(crate) mod sealed {
    use viso_gpu::{TextureFormat, TextureId};

    /// What a session needs of its backend.
    pub trait Graphics {
        /// Its swapchain images are `VkImage`s, not GL textures.
        const VULKAN: bool;
        /// The color formats a swapchain is made in, preferred first: the
        /// runtime's format and the backend's.
        const COLOR_FORMATS: &'static [(i64, TextureFormat)];
        /// The runtime's format of a depth swapchain.
        const DEPTH_FORMAT: i64;

        /// Readies the backend for a runtime call that may use its
        /// graphics: GL's context current on this thread.
        fn enter(&mut self);

        /// After such a call, which may have made its own context current.
        fn leave(&mut self);

        /// A texture over the runtime's swapchain image `image` (a GL
        /// texture name or a `VkImage`), `width × height` texels of
        /// `format` in `layers` layers.
        fn adopt(
            &mut self,
            image: u64,
            width: u32,
            height: u32,
            format: TextureFormat,
            layers: u32,
        ) -> TextureId;
    }
}

impl sealed::Graphics for Gles3Backend {
    const VULKAN: bool = false;
    const COLOR_FORMATS: &'static [(i64, TextureFormat)] = &[
        (GL_SRGB8_ALPHA8, TextureFormat::Rgba8UnormSrgb),
        (GL_RGBA8, TextureFormat::Rgba8Unorm),
    ];
    const DEPTH_FORMAT: i64 = GL_DEPTH_COMPONENT32F;

    fn enter(&mut self) {
        self.egl_binding();
    }

    fn leave(&mut self) {
        self.forget_current();
    }

    fn adopt(
        &mut self,
        image: u64,
        width: u32,
        height: u32,
        format: TextureFormat,
        layers: u32,
    ) -> TextureId {
        let name = image as u32;
        match layers {
            1 => self.adopt_gl_texture(name, width, height, format),
            _ => self.adopt_gl_texture_array(name, width, height, format, layers),
        }
    }
}

impl sealed::Graphics for VulkanBackend {
    const VULKAN: bool = true;
    // The scene's own format first: a scene renders straight into it, and
    // keeps its depth where asked.
    const COLOR_FORMATS: &'static [(i64, TextureFormat)] = &[
        (VK_FORMAT_B8G8R8A8_SRGB, TextureFormat::Bgra8UnormSrgb),
        (VK_FORMAT_R8G8B8A8_SRGB, TextureFormat::Rgba8UnormSrgb),
    ];
    const DEPTH_FORMAT: i64 = VK_FORMAT_D32_SFLOAT;

    fn enter(&mut self) {}

    fn leave(&mut self) {}

    fn adopt(
        &mut self,
        image: u64,
        width: u32,
        height: u32,
        format: TextureFormat,
        layers: u32,
    ) -> TextureId {
        // SAFETY: `image` is an image of a swapchain the runtime made on
        // this backend's device, `width × height` texels of `format` in
        // `layers` layers with attachment and transfer-source usage; the
        // texture is destroyed before the swapchain is (`Xr::close`).
        unsafe { self.adopt_vk_image(image, width, height, format, layers) }
    }
}

/// The runtime making the Vulkan backend's instance and device for the
/// system `system` of `instance`.
pub(crate) struct RuntimeHost<'a> {
    pub(crate) fns: &'a Fns,
    pub(crate) instance: XrInstance,
    pub(crate) system: XrSystemId,
}

/// `call`'s failure, its `XrResult` and the `VkResult` it reports.
fn failed(call: &str, xr: XrResult, vk: i32) -> String {
    format!("{call} failed: XrResult {xr}, VkResult {vk}")
}

// SAFETY: each handle comes from the runtime's own creation call on what
// the backend passed, as `XR_KHR_vulkan_enable2` makes it: the instance from
// the backend's create info, the physical device the runtime picks for the
// system, the device of it from the backend's create info, each with what
// the runtime adds.
unsafe impl VulkanHost for RuntimeHost<'_> {
    fn create_instance(
        &mut self,
        get_instance_proc_addr: *const c_void,
        info: *const c_void,
    ) -> Result<*mut c_void, String> {
        let create = XrVulkanInstanceCreateInfoKHR {
            ty: XR_TYPE_VULKAN_INSTANCE_CREATE_INFO_KHR,
            next: core::ptr::null(),
            systemId: self.system,
            createFlags: 0,
            pfnGetInstanceProcAddr: get_instance_proc_addr,
            vulkanCreateInfo: info,
            vulkanAllocator: core::ptr::null(),
        };
        let (mut out, mut vk) = (core::ptr::null_mut(), 0);
        // SAFETY: `create` names the backend's live `VkInstanceCreateInfo`
        // and the loader's entry point; both outputs are written.
        let r = unsafe {
            (self.fns.xrCreateVulkanInstanceKHR)(self.instance, &create, &mut out, &mut vk)
        };
        if r < 0 || vk != 0 || out.is_null() {
            return Err(failed("xrCreateVulkanInstanceKHR", r, vk));
        }
        Ok(out)
    }

    fn physical_device(&mut self, instance: *mut c_void) -> Result<*mut c_void, String> {
        let info = XrVulkanGraphicsDeviceGetInfoKHR {
            ty: XR_TYPE_VULKAN_GRAPHICS_DEVICE_GET_INFO_KHR,
            next: core::ptr::null(),
            systemId: self.system,
            vulkanInstance: instance,
        };
        let mut out = core::ptr::null_mut();
        // SAFETY: `instance` is the one the runtime just made; `out` is
        // written.
        let r = unsafe { (self.fns.xrGetVulkanGraphicsDevice2KHR)(self.instance, &info, &mut out) };
        if r < 0 || out.is_null() {
            return Err(failed("xrGetVulkanGraphicsDevice2KHR", r, 0));
        }
        Ok(out)
    }

    fn create_device(
        &mut self,
        get_instance_proc_addr: *const c_void,
        physical: *mut c_void,
        info: *const c_void,
    ) -> Result<*mut c_void, String> {
        let create = XrVulkanDeviceCreateInfoKHR {
            ty: XR_TYPE_VULKAN_DEVICE_CREATE_INFO_KHR,
            next: core::ptr::null(),
            systemId: self.system,
            createFlags: 0,
            pfnGetInstanceProcAddr: get_instance_proc_addr,
            vulkanPhysicalDevice: physical,
            vulkanCreateInfo: info,
            vulkanAllocator: core::ptr::null(),
        };
        let (mut out, mut vk) = (core::ptr::null_mut(), 0);
        // SAFETY: `create` names the device the runtime picked and the
        // backend's live `VkDeviceCreateInfo`; both outputs are written.
        let r = unsafe {
            (self.fns.xrCreateVulkanDeviceKHR)(self.instance, &create, &mut out, &mut vk)
        };
        if r < 0 || vk != 0 || out.is_null() {
            return Err(failed("xrCreateVulkanDeviceKHR", r, vk));
        }
        Ok(out)
    }
}
