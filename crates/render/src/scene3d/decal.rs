//! Decals: a picture laid over whatever opaque surfaces lie inside a box,
//! projected down the box, lit as they are.

use viso_gpu::scene::MATERIAL_NORMAL_MAP;
use viso_gpu::{AddressMode, FilterMode, GpuBackend, SamplerDesc};
use viso_math::LinearStraight;

use super::model::ModelImage;
use super::terrain::maps_on_device;
use super::{AlphaMode, Material, MaterialId, SceneLane};

/// A picture laid over the opaque surfaces inside a box, pushed with
/// [`SceneFrame::push_decal`](super::SceneFrame::push_decal): a mark, a
/// stain, a crack, a road's paint.
///
/// The box is [`Shape::Cube`](super::Shape::Cube), `-1` to `1` each way,
/// placed by the decal's instance; the picture covers its `x` and `z` (`u`
/// along `x`, `v` against `z`) and is cast
/// down its `y` onto what lies inside it, fading toward its top and bottom
/// and on surfaces turned away from its `y`, so it wraps a bump but not a
/// wall it only grazes. Each surface keeps its own shape and light: the
/// decal is lit there by the sun and the sky, its normal map turning the
/// surface's normal.
#[derive(Debug, Clone, PartialEq)]
pub struct Decal {
    /// Its color, alpha its coverage; `None` all [`color`](Self::color).
    pub image: Option<ModelImage>,
    /// A tangent-space normal map over the same coordinates.
    pub normal: Option<ModelImage>,
    /// What the picture is multiplied by, alpha its coverage.
    pub color: LinearStraight,
    pub roughness: f32,
    /// How far the normal map turns the surface, `1.0` as it is.
    pub normal_strength: f32,
    /// Within this angle of the box's `y` a surface takes all of the decal,
    /// past [`gone_past`](Self::gone_past) none; radians.
    pub full_within: f32,
    pub gone_past: f32,
}

impl Default for Decal {
    fn default() -> Decal {
        Decal {
            image: None,
            normal: None,
            color: LinearStraight::new(1.0, 1.0, 1.0, 1.0),
            roughness: 0.8,
            normal_strength: 1.0,
            full_within: 60f32.to_radians(),
            gone_past: 80f32.to_radians(),
        }
    }
}

/// The material drawing `decal` in `lane`, owning its images; `None` where
/// an image is empty or does not decode on the device.
pub(crate) fn create<B: GpuBackend>(
    lane: &mut SceneLane,
    backend: &mut B,
    decal: &Decal,
) -> Option<MaterialId> {
    let maps = maps_on_device(
        backend,
        [
            decal.image.as_ref().map(|i| (i, true)),
            None,
            decal.normal.as_ref().map(|i| (i, false)),
            None,
            None,
        ],
        "scene-decal",
    )?;
    let mut uniforms = SceneLane::uniforms_of(&Material {
        base_color: decal.color,
        roughness: decal.roughness,
        alpha: AlphaMode::Blend,
        ..Material::default()
    });
    if decal.normal.is_some() {
        uniforms.mode[3] = (uniforms.flags() | MATERIAL_NORMAL_MAP) as f32;
    }
    uniforms.params[2] = decal.normal_strength;
    let full = decal.full_within.clamp(0.0, core::f32::consts::PI);
    let gone = decal.gone_past.clamp(full, core::f32::consts::PI);
    uniforms.layers = [gone.cos(), full.cos(), 0.0, 0.0];
    let sampler = SamplerDesc {
        filter: FilterMode::MipmapLinear,
        address: AddressMode::ClampToEdge,
    };
    let id = lane.create_material_owning(backend, &uniforms, maps, sampler);
    lane.mark_decal(id);
    Some(id)
}
