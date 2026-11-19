//! A material's hooks and the values of their parameters: what
//! [`Renderer::hook_scene_material`](crate::Renderer::hook_scene_material)
//! has a material call where its fragments are shaded, the engine's
//! lighting kept (see [`viso_shader::program::hooks`]).

use std::sync::Arc;

use viso_gpu::scene::HOOK_PARAMS;

pub use viso_shader::program::hooks::{Hook, HookParam, SurfaceHooks};

/// A program's hooks, shared by every material that calls them, and one
/// material's values of their parameters (zero until set).
#[derive(Debug, Clone)]
pub struct MaterialHooks {
    hooks: Arc<SurfaceHooks>,
    params: [[f32; 4]; HOOK_PARAMS],
}

impl MaterialHooks {
    pub fn new(hooks: Arc<SurfaceHooks>) -> MaterialHooks {
        MaterialHooks {
            hooks,
            params: [[0.0; 4]; HOOK_PARAMS],
        }
    }

    /// Sets parameter `name` to `value`, as many floats as it takes (four
    /// for a color, linear); `false`, and nothing set, for a name it lacks
    /// or a value of another length.
    pub fn set(&mut self, name: &str, value: &[f32]) -> bool {
        match self.hooks.param(name) {
            Some(p) if p.floats() == value.len() => {
                let slot = &mut self.params[usize::from(p.slot)];
                *slot = [0.0; 4];
                slot[..value.len()].copy_from_slice(value);
                true
            }
            _ => false,
        }
    }

    /// It with parameter `name` set to `value`, as [`set`](Self::set) sets
    /// it.
    pub fn with(mut self, name: &str, value: &[f32]) -> MaterialHooks {
        self.set(name, value);
        self
    }

    pub fn hooks(&self) -> &Arc<SurfaceHooks> {
        &self.hooks
    }

    /// Its parameters as a hooked material's block holds them.
    pub(crate) fn params(&self) -> &[[f32; 4]; HOOK_PARAMS] {
        &self.params
    }
}
