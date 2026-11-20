//! Terrain: four ground layers tiled across the world, mixed by a splat
//! map where each stands highest.

use viso_gpu::scene::MATERIAL_TERRAIN;
use viso_gpu::{AddressMode, FilterMode, GpuBackend, SamplerDesc, TextureId};

use super::model::ModelImage;
use super::resident::image_on_device;
use super::{Material, MaterialId, SceneLane};

/// One of a terrain's ground layers: its color, with its height in alpha
/// (`0` low to `255` high), tiled across the world's `x` and `z`; and its
/// roughness.
#[derive(Debug, Clone, PartialEq)]
pub struct TerrainLayer {
    pub image: ModelImage,
    pub roughness: f32,
}

/// A ground of four [`TerrainLayer`]s, mixed by `splat`: an image over the
/// mesh's texture coordinates whose red, green, blue and alpha weigh the
/// four layers. Where weights meet, the layer whose weight times one plus
/// its height stands highest shows: stones above the sand between them
/// before the sand covers them, rather than both fading through each
/// other.
#[derive(Debug, Clone, PartialEq)]
pub struct Terrain {
    pub layers: [TerrainLayer; 4],
    /// Linear weights, [`ImageKind::Data`](super::model::ImageKind::Data).
    pub splat: ModelImage,
    /// How many world units one repeat of a layer covers.
    pub tile: f32,
    /// How wide the band of weighted height in which layers mix: `0.0` a
    /// hard edge, `0.1` a narrow seam, `1.0` all but a plain cross-fade.
    pub blend: f32,
    /// The world units the layers' heights span, from `0` to `255`, which
    /// turn the normal as the blended height slopes: `0.0` flat.
    pub relief: f32,
    /// Whether steep ground is tiled from the side as well: each layer is
    /// projected along `x`, `y` and `z` and blended by the normal, so a
    /// cliff keeps its texture unstretched (up to three times the reads
    /// where it turns).
    pub cliffs: bool,
}

/// The material drawing `terrain` in `lane`, owning its images; `None`
/// where an image is empty or does not decode on the device.
pub(crate) fn create<B: GpuBackend>(
    lane: &mut SceneLane,
    backend: &mut B,
    terrain: &Terrain,
) -> Option<MaterialId> {
    let [a, b, c, d] = &terrain.layers;
    let maps = maps_on_device(
        backend,
        [
            Some((&a.image, true)),
            Some((&b.image, true)),
            Some((&c.image, true)),
            Some((&d.image, true)),
            Some((&terrain.splat, false)),
        ],
        "scene-terrain",
    )?;
    let mut uniforms = SceneLane::uniforms_of(&Material {
        roughness: 1.0,
        ..Material::default()
    });
    uniforms.mode[3] = (uniforms.flags() | MATERIAL_TERRAIN) as f32;
    uniforms.layers = terrain
        .layers
        .each_ref()
        .map(|l| l.roughness.clamp(0.0, 1.0));
    uniforms.terrain = [
        1.0 / terrain.tile.max(1e-6),
        terrain.blend.max(0.0),
        terrain.relief.max(0.0),
        f32::from(u8::from(terrain.cliffs)),
    ];
    let sampler = SamplerDesc {
        filter: FilterMode::MipmapLinear,
        address: AddressMode::Repeat,
    };
    Some(lane.create_material_owning(backend, &uniforms, maps, sampler))
}

/// `images` on the device, each as color or data, in its slot; `None`, and
/// none kept, where one is empty or does not decode.
pub(super) fn maps_on_device<B: GpuBackend>(
    backend: &mut B,
    images: [Option<(&ModelImage, bool)>; 5],
    label: &'static str,
) -> Option<[Option<TextureId>; 5]> {
    let mut maps = [None; 5];
    for (slot, image) in images.into_iter().enumerate() {
        let Some((image, color)) = image else {
            continue;
        };
        match image_on_device(backend, image, color, label) {
            Some((t, _)) => maps[slot] = Some(t),
            None => {
                for t in maps.into_iter().flatten() {
                    backend.destroy_texture(t);
                }
                return None;
            }
        }
    }
    Some(maps)
}
