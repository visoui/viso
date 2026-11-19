//! A material's hooks: functions of its own the mesh programs call at fixed
//! points of a fragment, the rest of its shading and all of its lighting the
//! engine's. Each takes where the fragment lies and what the engine made of
//! it so far, and gives it back changed:
//!
//! - `albedo`, the base color and alpha, once its map, its vertex color and
//!   its instance's tint have been applied, before a masked material's
//!   alpha test;
//! - `clip`, whether the fragment is cut away, once the alpha test has kept
//!   it; the shadow caster and the view's depth run it too, so a hole casts
//!   no shadow;
//! - `normal`, the lit normal, once its normal map has turned it;
//! - `surface`, its roughness and metalness, once its map has set them;
//! - `emission`, the light it gives off, once its map has set it.
//!
//! A hook a material lacks leaves its value as it was. Its parameters are
//! [`HOOK_PARAMS`] vectors past the material's block, the hooked block
//! [`HOOKED_MATERIAL_SIZE`] bytes.

use core::fmt;

use super::MaterialUniforms;

/// How many four-float parameters a hooked material's block holds past its
/// own.
pub const HOOK_PARAMS: usize = 4;

/// The bytes of a hooked material's uniform block: the material's, then its
/// hooks' parameters.
pub const HOOKED_MATERIAL_SIZE: usize = MaterialUniforms::SIZE + HOOK_PARAMS * 16;

/// What a hook sees of a fragment: where it lies in the world, the normal
/// at that point of its shading (its triangle's for `albedo`, the lit one
/// after), its first texture coordinates, the frame's clock in seconds
/// (the wind's, taken modulo an hour) and its material's parameters.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct HookPoint {
    pub world: [f32; 3],
    pub normal: [f32; 3],
    pub uv: [f32; 2],
    pub time: f32,
    pub params: [[f32; 4]; HOOK_PARAMS],
}

/// A material's hooks as the CPU raster runs them; each leaves its value as
/// it was unless the material has it.
pub trait SurfaceHooks: Send + Sync + fmt::Debug {
    fn albedo(&self, at: &HookPoint, base: [f32; 4]) -> [f32; 4] {
        let _ = at;
        base
    }

    fn clip(&self, at: &HookPoint) -> bool {
        let _ = at;
        false
    }

    fn normal(&self, at: &HookPoint) -> [f32; 3] {
        at.normal
    }

    /// Roughness and metalness.
    fn surface(&self, at: &HookPoint, rm: [f32; 2]) -> [f32; 2] {
        let _ = at;
        rm
    }

    fn emission(&self, at: &HookPoint, emissive: [f32; 3]) -> [f32; 3] {
        let _ = at;
        emissive
    }
}

/// A hooked pipeline's code on the CPU raster: the hooks it runs.
#[derive(Clone, Copy)]
pub struct CpuHooks(pub &'static dyn SurfaceHooks);

impl PartialEq for CpuHooks {
    fn eq(&self, other: &CpuHooks) -> bool {
        core::ptr::addr_eq(self.0, other.0)
    }
}

impl Eq for CpuHooks {}

impl fmt::Debug for CpuHooks {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        self.0.fmt(f)
    }
}

/// The hooks a fragment runs and the parameters its material's block
/// holds.
#[derive(Debug, Clone, Copy)]
pub struct Hooked<'a> {
    pub hooks: &'a dyn SurfaceHooks,
    pub params: [[f32; 4]; HOOK_PARAMS],
}

impl<'a> Hooked<'a> {
    /// `hooks` over the parameters of a hooked material's `block`; none
    /// where it is too short to hold them.
    pub fn of(hooks: &'a dyn SurfaceHooks, block: &[u8]) -> Hooked<'a> {
        let mut params = [[0.0; 4]; HOOK_PARAMS];
        if let Some(bytes) = block.get(MaterialUniforms::SIZE..HOOKED_MATERIAL_SIZE) {
            for (k, v) in params.iter_mut().flatten().enumerate() {
                let b = &bytes[k * 4..k * 4 + 4];
                *v = f32::from_le_bytes([b[0], b[1], b[2], b[3]]);
            }
        }
        Hooked { hooks, params }
    }

    /// What a hook sees at `world`, `normal` and `uv` under a frame whose
    /// clock is `time`.
    pub fn at(&self, world: [f32; 3], normal: [f32; 3], uv: [f32; 2], time: f32) -> HookPoint {
        HookPoint {
            world,
            normal,
            uv,
            time,
            params: self.params,
        }
    }
}
