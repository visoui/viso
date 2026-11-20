//! Interior mapping: rooms behind a facade's windows, drawn from one
//! picture each, with depth that shifts as the eye moves.

use viso_gpu::scene::MATERIAL_INTERIOR;
use viso_gpu::{AddressMode, FilterMode, GpuBackend, SamplerDesc};

use super::model::{ImageKind, ModelImage};
use super::terrain::maps_on_device;
use super::{Material, MaterialId, SceneLane};

/// A facade with rooms behind its windows, each room a cell of the mesh's
/// first texture coordinates.
///
/// A room is drawn from a picture of it seen straight on from its front,
/// its back wall in the middle: the ray from the eye is met with the room's
/// box, as deep as the back wall's size in the picture says, and read from
/// the picture where it lands, so the room's walls, floor and ceiling turn
/// as the eye moves. The pictures lie side by side in `rooms`; each cell
/// takes one by its hash and is lit or not by it. In front of the room's
/// picture a cutout of furniture may stand across the room at a depth, and
/// a curtain may hang behind the glass, each covering what lies behind it
/// by its alpha.
#[derive(Debug, Clone, PartialEq)]
pub struct Interior {
    /// The facade's color over the first texture coordinates, its alpha the
    /// wall (`255`) or the window (`0`); `None` all window.
    pub facade: Option<ModelImage>,
    /// `pictures` pictures of rooms side by side, each seen straight on.
    pub rooms: ModelImage,
    pub pictures: u32,
    /// How many rooms lie across one unit of the first texture coordinates,
    /// along `u` and along `v`.
    pub across: [f32; 2],
    /// How large a room's back wall is in its picture, across: `0.5` a
    /// cube, smaller deeper.
    pub back: f32,
    /// The light of a lit room, linear RGB: its picture's color times it.
    pub light: [f32; 3],
    /// The share of rooms lit, `0.0` to `1.0`.
    pub lit: f32,
    /// How bright an unlit room is beside a lit one.
    pub dark: f32,
    /// The wall's roughness; the window's glass is smooth.
    pub roughness: f32,
    /// `pictures` cutouts of furniture side by side, each standing across
    /// its room seen straight on, its alpha the furniture (`255`) or the
    /// room behind it (`0`); each room takes one by its hash. `None`: no
    /// furniture.
    pub furniture: Option<ModelImage>,
    /// How deep into its room the furniture stands, `0.0` at the window to
    /// `1.0` at the back wall.
    pub furniture_depth: f32,
    /// A curtain seen straight on, filling the window of a room, its alpha
    /// the cloth; `None`: no curtains.
    pub curtain: Option<ModelImage>,
    /// The share of rooms whose curtain is drawn, `0.0` to `1.0`.
    pub curtained: f32,
}

/// The material drawing `interior` in `lane`, owning its images; `None`
/// where an image is empty or does not decode on the device.
pub(crate) fn create<B: GpuBackend>(
    lane: &mut SceneLane,
    backend: &mut B,
    interior: &Interior,
) -> Option<MaterialId> {
    let clear = ModelImage::mipped(1, 1, vec![255, 255, 255, 0], ImageKind::Color);
    let facade = interior.facade.as_ref().unwrap_or(&clear);
    let maps = maps_on_device(
        backend,
        [
            Some((facade, true)),
            interior.furniture.as_ref().map(|f| (f, true)),
            interior.curtain.as_ref().map(|c| (c, true)),
            None,
            Some((&interior.rooms, true)),
        ],
        "scene-interior",
    )?;
    let mut uniforms = SceneLane::uniforms_of(&Material {
        roughness: interior.roughness,
        emissive: interior.light,
        ..Material::default()
    });
    uniforms.mode[3] = (uniforms.flags() | MATERIAL_INTERIOR) as f32;
    uniforms.interior = [
        [
            interior.across[0].max(0.0),
            interior.across[1].max(0.0),
            interior.back.clamp(0.01, 0.99),
            interior.pictures.max(1) as f32,
        ],
        [
            interior.lit.clamp(0.0, 1.0),
            interior.dark.max(0.0),
            if interior.furniture.is_some() {
                interior.furniture_depth.clamp(0.001, 1.0)
            } else {
                0.0
            },
            if interior.curtain.is_some() {
                interior.curtained.clamp(0.0, 1.0)
            } else {
                0.0
            },
        ],
    ];
    let sampler = SamplerDesc {
        filter: FilterMode::MipmapLinear,
        address: AddressMode::Repeat,
    };
    Some(lane.create_material_owning(backend, &uniforms, maps, sampler))
}
