//! Rivers: water over a mesh, its ripples sliding along a flow map,
//! tinted by how deep it is over what lies under it, foaming where it is
//! shallow. Drawn as glass is, over the picture under it.

use core::f32::consts::TAU;

use viso_gpu::scene::MATERIAL_FLOW;
use viso_gpu::{AddressMode, FilterMode, GpuBackend, SamplerDesc};

use super::model::{ImageKind, ModelImage};
use super::terrain::maps_on_device;
use super::wind::FLOW_PERIOD;
use super::{Material, MaterialId, SceneLane};

/// How many texels along each edge of the built-in ripples' map.
const RIPPLE_TEXELS: u32 = 128;

/// Water flowing over a mesh, a river's or a stream's: drawn as glass over
/// what lies under it, its ripples sliding along the flow as the frame's
/// [`wind`](super::SceneFrame::wind)'s time runs.
#[derive(Debug, Clone, PartialEq)]
pub struct River {
    /// Which way it flows over the mesh's first texture coordinates: red
    /// and green the direction, `128` none, as [`ImageKind::Data`]; `None`
    /// along `u`.
    pub flow: Option<ModelImage>,
    /// Its ripples: a tangent-space normal map, its alpha their height
    /// (where foam gathers); `None` for the built-in one.
    pub ripples: Option<ModelImage>,
    /// How many times the ripples' map repeats across one unit of the first
    /// texture coordinates.
    pub ripple_tiles: f32,
    /// How steep the ripples are: what their map's slope is scaled by.
    pub ripple_height: f32,
    /// How fast it flows, in units of the first texture coordinates a
    /// second.
    pub speed: f32,
    /// The share of each of red, green and blue one world unit of it lets
    /// through: how far down it shows, and in what tint.
    pub clear: [f32; 3],
    /// The color deep water scatters back of the light falling into it.
    pub deep: [f32; 3],
    /// How much foam it whips up where it is shallow, `0.0` to `1.0`.
    pub foam: f32,
    /// How far at most it bends what lies under it, in world units.
    pub bend: f32,
    /// Its surface's roughness.
    pub roughness: f32,
}

impl Default for River {
    /// A clear green stream flowing along `u`.
    fn default() -> River {
        River {
            flow: None,
            ripples: None,
            ripple_tiles: 4.0,
            ripple_height: 0.6,
            speed: 0.4,
            clear: [0.55, 0.8, 0.75],
            deep: [0.02, 0.06, 0.05],
            foam: 0.6,
            bend: 0.4,
            roughness: 0.05,
        }
    }
}

/// The built-in ripples: waves of whole periods across the map, so it
/// tiles, their slope its normal and their height its alpha.
fn ripples() -> ModelImage {
    // (cycles across, cycles down, amplitude, phase)
    const WAVES: [(f32, f32, f32, f32); 6] = [
        (1.0, 2.0, 0.30, 0.0),
        (-2.0, 1.0, 0.25, 1.3),
        (3.0, -2.0, 0.15, 2.1),
        (-1.0, -4.0, 0.12, 0.7),
        (5.0, 3.0, 0.08, 4.0),
        (-6.0, 5.0, 0.06, 2.9),
    ];
    let n = RIPPLE_TEXELS;
    let mut px = Vec::with_capacity((n * n * 4) as usize);
    let total: f32 = WAVES.iter().map(|w| w.2).sum();
    for y in 0..n {
        for x in 0..n {
            let (u, v) = (x as f32 / n as f32, y as f32 / n as f32);
            let (mut h, mut dx, mut dy) = (0.0f32, 0.0f32, 0.0f32);
            for &(kx, ky, a, phase) in &WAVES {
                let t = TAU * (kx * u + ky * v) + phase;
                h += a * t.sin();
                dx += a * TAU * kx * t.cos();
                dy += a * TAU * ky * t.cos();
            }
            // The slope per texel of the map's tile, kept gentle.
            let (sx, sy) = (dx * 0.15, dy * 0.15);
            let len = (sx * sx + sy * sy + 1.0).sqrt();
            let nrm = [-sx / len, -sy / len, 1.0 / len];
            let byte = |c: f32| ((c * 0.5 + 0.5) * 255.0).round().clamp(0.0, 255.0) as u8;
            let height = ((h / total) * 0.5 + 0.5).clamp(0.0, 1.0);
            px.extend([
                byte(nrm[0]),
                byte(nrm[1]),
                byte(nrm[2]),
                (height * 255.0).round() as u8,
            ]);
        }
    }
    ModelImage::mipped(n, n, px, ImageKind::Normal)
}

/// The material drawing `river` in `lane`, owning its images; `None` where
/// an image is empty or does not decode on the device.
pub(crate) fn create<B: GpuBackend>(
    lane: &mut SceneLane,
    backend: &mut B,
    river: &River,
) -> Option<MaterialId> {
    let built_in;
    let ripple_map = match &river.ripples {
        Some(m) => m,
        None => {
            built_in = ripples();
            &built_in
        }
    };
    let maps = maps_on_device(
        backend,
        [
            None,
            None,
            Some((ripple_map, false)),
            None,
            river.flow.as_ref().map(|m| (m, false)),
        ],
        "scene-river",
    )?;
    let mut uniforms = SceneLane::uniforms_of(&Material {
        ior: 1.33,
        thickness: river.bend.max(0.0),
        roughness: river.roughness,
        ..Material::glass(river.clear)
    });
    uniforms.mode[3] = (uniforms.flags() | MATERIAL_FLOW) as f32;
    uniforms.params[2] = river.ripple_height.max(0.0);
    uniforms.flow = [
        [
            river.deep[0],
            river.deep[1],
            river.deep[2],
            river.speed * FLOW_PERIOD as f32,
        ],
        [
            river.ripple_tiles.max(0.0),
            river.foam.clamp(0.0, 1.0),
            0.0,
            0.0,
        ],
    ];
    let sampler = SamplerDesc {
        filter: FilterMode::MipmapLinear,
        address: AddressMode::Repeat,
    };
    Some(lane.create_material_owning(backend, &uniforms, maps, sampler))
}
