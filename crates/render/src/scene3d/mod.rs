//! The 3D scene lane: lit, depth-tested meshes drawn into a scene's own target,
//! which the 2D scene composites like an image.
//!
//! A scene is retained render data, not UI nodes. Its owner fills a
//! [`SceneFrame`] — a camera, the lighting, a background and one batch of
//! [`SceneInstance`]s per mesh — and hands it to the renderer with
//! [`Renderer::swap_scene`] under a [`SceneSlot`]. A
//! [`Primitive::Scene`] draw of that slot then places the scene in the 2D
//! stream: the renderer sizes the slot's color and depth targets to the
//! draw's device pixels (in 64-pixel steps, so a resize rarely reallocates),
//! culls each instance against the camera's frustum, and renders the scene
//! ahead of the frame's 2D passes — only when the frame or the size changed
//! since it last rendered. The 2D pass composites the target as an image, so
//! clip, transform, opacity and z-order are the 2D scene's.
//!
//! Meshes are the built-in [`Shape`]s, generated once on first use, ones
//! uploaded with [`Renderer::create_scene_mesh`], or a glTF
//! [`SceneModel`]'s. Each instance is drawn in a [`Material`]: the built-in
//! [`MaterialId::LIT`], [`MaterialId::UNLIT`] and [`MaterialId::BAKED`]
//! (lit, its vertex colors' alpha the baked ambient occlusion), one made with
//! [`Renderer::create_scene_material`], or a model's own. Lit surfaces are
//! shaded metallic-roughness by the frame's light and its [`Environment`],
//! then tone mapped.
//!
//! A renderer draws scenes once they are linked for its backend: [`link`]
//! for the build's, which showing a scene in a node does, or [`link_for`].
//! An app that shows none links none of the lane.
//!
//! [`Renderer::swap_scene`]: crate::Renderer::swap_scene
//! [`Renderer::create_scene_mesh`]: crate::Renderer::create_scene_mesh
//! [`Renderer::create_scene_material`]: crate::Renderer::create_scene_material
//! [`Primitive::Scene`]: crate::Primitive::Scene

mod bake;
mod bodies;
mod boolean;
mod clusters;
mod cull;
mod decal;
mod environment;
mod extrude;
mod fog;
mod grass;
mod group;
mod hooks;
mod impostor;
mod interior;
mod lane;
mod lines;
mod linked;
mod local;
mod lut;
pub mod model;
mod occluders;
mod occlusion;
mod pages;
mod particles;
mod pass;
mod post;
mod probes;
mod quality;
mod resident;
mod river;
mod shadow;
mod shapes;
mod silhouette;
mod simplify;
mod sky;
mod splats;
mod static_lights;
mod terrain;
mod trace;
mod unwrap;
mod voxels;
mod water;
mod wind;

use core::ptr::NonNull;
use std::sync::Arc;

pub use bake::{BakeScene, LampBake, OcclusionBake, SunBake};
use bodies::BodiesRef;
pub use bodies::{BODY_PAGE, BodySet, SceneBodies};
pub use cull::GPU_CULL_ROWS;
pub use decal::Decal;
pub(crate) use decal::create as create_decal;
pub use environment::{Environment, EnvironmentSun};
pub use fog::FogVolume;
pub use grass::{Grass, GrassField};
use group::GroupRef;
pub use group::{Dither, Lightmap, SceneGroup, SceneMesh};
pub use hooks::{Hook, HookParam, MaterialHooks, SurfaceHooks};
pub use interior::Interior;
pub(crate) use interior::create as create_interior;

/// The material drawing `material` with `maps` in `lane`, owning its
/// images; `None` where an image is empty or does not decode on the
/// device.
pub(crate) fn create_mapped<B: viso_gpu::GpuBackend>(
    lane: &mut SceneLane,
    backend: &mut B,
    material: &Material,
    maps: &MaterialMaps,
) -> Option<MaterialId> {
    let images = [
        maps.color.as_ref().map(|i| (i, true)),
        maps.metallic_roughness.as_ref().map(|i| (i, false)),
        maps.normal.as_ref().map(|i| (i, false)),
        maps.occlusion.as_ref().map(|i| (i, false)),
        maps.emission.as_ref().map(|i| (i, true)),
    ];
    let on_device = terrain::maps_on_device(backend, images, "scene-material")?;
    let mut uniforms = SceneLane::uniforms_of(material);
    if maps.normal.is_some() {
        uniforms.mode[3] = (uniforms.flags() | viso_gpu::scene::MATERIAL_NORMAL_MAP) as f32;
    }
    let sampler = viso_gpu::SamplerDesc {
        filter: viso_gpu::FilterMode::MipmapLinear,
        address: viso_gpu::AddressMode::Repeat,
    };
    Some(lane.create_material_owning(backend, &uniforms, on_device, sampler))
}
/// An impostor's quad and its material: `material`'s surface (its base
/// color tinting the albedo atlas), masked by the atlas's coverage, its
/// normal map the normal atlas; the atlases owned by the material.
pub(crate) fn create_impostor<B: viso_gpu::GpuBackend>(
    lane: &mut SceneLane,
    backend: &mut B,
    impostor: &Impostor,
    material: &Material,
) -> Option<(MeshId, MaterialId)> {
    let images = [
        Some((&impostor.albedo, true)),
        None,
        Some((&impostor.normal, false)),
        None,
        None,
    ];
    let on_device = terrain::maps_on_device(backend, images, "scene-impostor")?;
    let mut uniforms = SceneLane::uniforms_of(&Material {
        alpha: AlphaMode::Mask(0.5),
        double_sided: false,
        ..*material
    });
    uniforms.mode[3] = (uniforms.flags()
        | viso_gpu::scene::MATERIAL_NORMAL_MAP
        | viso_gpu::scene::MATERIAL_IMPOSTOR) as f32;
    let c = impostor.centre.to_array();
    uniforms.interior[0] = [c[0], c[1], c[2], impostor.radius];
    uniforms.interior[1] = [impostor.views as f32, 0.0, 0.0, 0.0];
    let sampler = viso_gpu::SamplerDesc {
        filter: viso_gpu::FilterMode::MipmapLinear,
        address: viso_gpu::AddressMode::ClampToEdge,
    };
    let (vertices, extras, indices) = impostor.quad();
    let mesh = lane.create_mesh_extra(backend, &vertices, &extras, &indices);
    let material = lane.create_material_owning(backend, &uniforms, on_device, sampler);
    lane.paint_mesh(mesh, material, impostor.error());
    Some((mesh, material))
}
pub use boolean::Boolean;
pub use impostor::{Impostor, ImpostorLook, bake_impostor};
pub(crate) use lane::SceneLane;
pub use lane::{SceneStats, UPLOAD_BUDGET};
pub use lines::{Axes, ViewCube};
pub(crate) use linked::{Lane, Look, make as make_lane};
pub use linked::{link, link_for};
pub use lut::{ColorLut, CubeError};
pub use model::AlphaMode;
pub use occlusion::{AmbientOcclusion, AoQuality, Gi, ScreenReflections};
pub(crate) use particles::create as create_particles;
pub use particles::{
    Firework, FireworkLooks, Flipbook, MAX_EMITTER_PARTICLES, ParticleEmitter, Particles,
};
pub use pass::{PassError, PassStage, ScenePass};
pub use post::{
    AutoExposure, DepthOfField, FROXEL_CELL, FROXEL_SLICES, Grade, Highlight, LightShafts,
    MotionBlur, Outline, Post, ToneCurve,
};
pub use probes::{ProbeGrid, ProbeHit, ProbeLight, ProbeWorld, Probes};
pub use quality::{Quality, QualityGovernor};
pub use resident::SceneModel;
pub use river::River;
pub(crate) use river::create as create_river;
pub use shadow::Shadows;
pub use shapes::Shape;
pub use silhouette::{Silhouette, SilhouettePlace};
pub use simplify::{Simplified, lods, simplify};
pub use sky::{Dome, Sky};
pub use splats::{
    PlyError, SPLAT_DEGREE, SogError, Splat, SplatHarmonics, Splats, read_ply, read_sog,
    read_sog_with,
};
pub use static_lights::StaticLights;
use static_lights::StaticLightsRef;
pub(crate) use terrain::create as create_terrain;
pub use terrain::{Terrain, TerrainLayer};
pub use trace::{Denoise, PathTracer, Trace, TracedView, TracedWorld, trace_srgb8};
pub use unwrap::Unwrapped;
pub use viso_gpu::scene::{
    CLUSTER_LIGHTS, CLUSTERS, FADE_BAND, FrameUniforms, LOCAL_SHADOWS, MAX_JOINTS, MAX_LIGHTS,
    MaterialUniforms, SceneInstance, SceneVertex, SkinnedVertex, VertexExtra,
};
pub use voxels::VoxelScene;
pub use water::{Water, Wave};
pub use wind::Wind;

pub use viso_math::{LinearStraight, Mat4, Quat, Vec3, vec3};

use viso_gpu::scene::{normalize, sh_irradiance};

/// A material a scene draws instances in: one of the built-ins, one made
/// with [`Renderer::create_scene_material`](crate::Renderer::create_scene_material),
/// or a [`SceneModel`]'s.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct MaterialId(pub(crate) u32);

impl MaterialId {
    /// A white, rough dielectric lit by the scene's light: the material of
    /// [`SceneFrame::push`], its color the instance's.
    pub const LIT: MaterialId = MaterialId(0);
    /// The instance's color as is, fogged: debug geometry and glowing
    /// surfaces, [`SceneFrame::push_unlit`]'s.
    pub const UNLIT: MaterialId = MaterialId(1);
    /// A sprite's soft disc, blended.
    pub(crate) const SPRITE: MaterialId = MaterialId(2);
    /// [`LIT`](Self::LIT) over a mesh whose vertex colors' alpha is each
    /// vertex's baked ambient occlusion: the ambient light is occluded by
    /// it, and the mesh is opaque. Baked ground's.
    pub const BAKED: MaterialId = MaterialId(3);
    /// A white, matte dielectric lit by the scene's light, without
    /// specular reflection ([`Material::MATTE`]): the cheapest lit material,
    /// its color the instance's.
    pub const MATTE: MaterialId = MaterialId(4);
    /// The instance's color, blended, its faces' backs culled: a projected
    /// shadow's ([`SceneFrame::push_projected_shadow`]).
    pub(crate) const SHADE: MaterialId = MaterialId(5);
    /// How many ids the built-ins take.
    pub(crate) const BUILT_IN: u32 = 6;

    /// The id's dense index.
    #[inline]
    pub const fn index(self) -> usize {
        self.0 as usize
    }
}

/// A metallic-roughness material, its colors linear: what
/// [`Renderer::create_scene_material`](crate::Renderer::create_scene_material)
/// makes. An instance's color multiplies its base color.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Material {
    /// Straight alpha; how it covers what is behind it is `alpha`'s.
    pub base_color: LinearStraight,
    /// 0 for a dielectric, 1 for a metal.
    pub metallic: f32,
    /// 0 mirror-smooth, 1 fully rough.
    pub roughness: f32,
    /// The light it emits, linear RGB.
    pub emissive: [f32; 3],
    pub alpha: AlphaMode,
    /// Its back faces are drawn too, lit by the flipped normal.
    pub double_sided: bool,
    /// Its base color as is, unlit.
    pub unlit: bool,
    /// How much of a dielectric's specular reflection it keeps, 0 to 1
    /// (glTF's `KHR_materials_specular` factor): at 0 it reflects neither
    /// highlight nor environment and is lit by its diffuse alone, and the
    /// lean program skips the specular's sums. A metal's reflection stays.
    pub specular: f32,
    /// Where it stands between the camera and the frame's
    /// [`reveal`](SceneFrame::reveal) target, it is dithered out, as a
    /// fading instance is, so the target shows through it: for walls and
    /// roofs a follow camera looks through. Its shadow stays.
    pub reveal: bool,
    /// How much clear coat lies over it, `0.0` (none) to `1.0`: a smooth
    /// dielectric layer with its own highlight and reflection, over the
    /// base, which it dims by what it reflects. Car paint, lacquer,
    /// varnish.
    pub clearcoat: f32,
    /// The coat's roughness, `0.0` mirror-smooth to `1.0`.
    pub clearcoat_roughness: f32,
    /// How far metallic flakes under the coat turn the base's normal, `0.0`
    /// (none) to `1.0`: each a cell of the first texture coordinates, each
    /// glinting on its own up close and widening the base's highlight
    /// where a pixel holds many.
    pub flakes: f32,
    /// How many flakes lie along one unit of the first texture
    /// coordinates.
    pub flake_density: f32,
    /// How much of the light passing into it goes through, `0.0` (none:
    /// not glass) to `1.0`: glass, drawn after everything else over what
    /// lies behind it, which it refracts by [`ior`](Self::ior) and
    /// [`thickness`](Self::thickness), blurs by its roughness and tints by
    /// its base color, with the sun's highlight and the environment's
    /// reflection over it. The rest of the light its base color diffuses.
    /// It casts no shadow; it hides what lies behind it from the view's
    /// depth no more than its own picture shows. Glass needs a mesh
    /// without joints or vertex extras, and is not drawn in a
    /// [`SceneGroup`](super::SceneGroup).
    pub transmission: f32,
    /// Its index of refraction: `1.5` for glass, `1.33` for water.
    pub ior: f32,
    /// How far a ray bent into it travels before it leaves, in world
    /// units: what lies behind a thick block shifts on screen by where
    /// the ray comes out. `0.0` is a thin pane, which shifts nothing.
    pub thickness: f32,
    /// How the frame's [`Wind`] sways it, if at all: a plant, a tree or
    /// cloth. Its vertices move in every pass, its shadow with it; its
    /// normals and bounds stay, so it bends no farther than a little of
    /// its height.
    pub sway: Option<Sway>,
    /// The color of a sheen over it, linear RGB, `[0.0; 3]` none: the
    /// soft glow of fibres catching light that grazes them, as on velvet,
    /// felt or dust, brightest at the silhouette; the rest dimmed by as
    /// much as it reflects.
    pub sheen: [f32; 3],
    /// The sheen's roughness, `0.0` a tight rim to `1.0` a broad haze.
    pub sheen_roughness: f32,
    /// How deep its height reaches, in units of its texture coordinates,
    /// `0.0` none: a normal map's alpha (see
    /// [`Renderer::create_scene_material_mapped`](crate::Renderer::create_scene_material_mapped)),
    /// `1` its top and `0` this deep. Each pixel's texture coordinates move
    /// to where the view ray meets it, so bricks stand out of their mortar
    /// as the eye moves; the outline and the shadow stay flat.
    pub parallax: f32,
}

/// The pictures over a [`Material`]'s first texture coordinates, each
/// multiplying its factor: color (sRGB, alpha its coverage), metalness in
/// blue and roughness in green, a tangent-space normal map (its alpha the
/// height [`Material::parallax`] reads), ambient occlusion in red, and
/// emission (sRGB).
#[derive(Debug, Clone, Default, PartialEq)]
pub struct MaterialMaps {
    pub color: Option<model::ModelImage>,
    pub metallic_roughness: Option<model::ModelImage>,
    pub normal: Option<model::ModelImage>,
    pub occlusion: Option<model::ModelImage>,
    pub emission: Option<model::ModelImage>,
}

/// How the frame's [`Wind`] sways a [`Material`]'s vertices.
///
/// A plant or a tree bends along the wind by the square of how high a
/// vertex stands over its instance's origin as a share of
/// [`height`](Self::height): its foot stays, its top moves most, swinging
/// with the gusts that pass over where it stands, and its leaves shiver.
/// Cloth bends by the square of its texture coordinates' `v` instead,
/// `0.0` where it hangs from, the gusts running across it as waves.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Sway {
    /// How far the strongest wind moves its top, a share of its height.
    pub bend: f32,
    /// Its height above its instance's origin, in world units; cloth: how
    /// far it hangs.
    pub height: f32,
    /// How much its leaves shiver, `0.0` (not at all) to `1.0`.
    pub shiver: f32,
    /// It is cloth, swaying by its texture coordinates' `v`.
    pub cloth: bool,
}

impl Sway {
    /// A tree `height` tall: its crown sways a little, its leaves shiver.
    pub const fn tree(height: f32) -> Sway {
        Sway {
            bend: 0.06,
            height,
            shiver: 1.0,
            cloth: false,
        }
    }

    /// A bush or a tall plant `height` tall: it bends more than a tree.
    pub const fn plant(height: f32) -> Sway {
        Sway {
            bend: 0.2,
            height,
            shiver: 0.6,
            cloth: false,
        }
    }

    /// Cloth hanging `length` from where it is held: a flag, a banner, a
    /// curtain.
    pub const fn cloth(length: f32) -> Sway {
        Sway {
            bend: 0.35,
            height: length,
            shiver: 0.5,
            cloth: true,
        }
    }

    /// Its row of a material's block.
    pub(crate) fn uniforms(&self) -> [f32; 4] {
        [
            self.bend.max(0.0),
            self.height.max(0.001),
            self.shiver.clamp(0.0, 1.0),
            if self.cloth { 1.0 } else { 0.0 },
        ]
    }
}

impl Default for Material {
    /// [`MaterialId::LIT`]'s: white, dielectric, half rough.
    fn default() -> Material {
        Material {
            base_color: LinearStraight::new(1.0, 1.0, 1.0, 1.0),
            metallic: 0.0,
            roughness: 0.5,
            emissive: [0.0; 3],
            alpha: AlphaMode::Opaque,
            double_sided: false,
            unlit: false,
            specular: 1.0,
            reveal: false,
            clearcoat: 0.0,
            clearcoat_roughness: 0.03,
            flakes: 0.0,
            flake_density: 256.0,
            transmission: 0.0,
            ior: 1.5,
            thickness: 0.0,
            sway: None,
            sheen: [0.0; 3],
            sheen_roughness: 0.5,
            parallax: 0.0,
        }
    }
}

impl Material {
    /// [`MaterialId::MATTE`]'s: white, dielectric, fully rough, without
    /// specular reflection: diffuse light alone.
    pub const MATTE: Material = Material {
        base_color: LinearStraight::new(1.0, 1.0, 1.0, 1.0),
        metallic: 0.0,
        roughness: 1.0,
        emissive: [0.0; 3],
        alpha: AlphaMode::Opaque,
        double_sided: false,
        unlit: false,
        specular: 0.0,
        reveal: false,
        clearcoat: 0.0,
        clearcoat_roughness: 0.03,
        flakes: 0.0,
        flake_density: 256.0,
        transmission: 0.0,
        ior: 1.5,
        thickness: 0.0,
        sway: None,
        sheen: [0.0; 3],
        sheen_roughness: 0.5,
        parallax: 0.0,
    };

    /// A clear, smooth pane of glass tinted `tint` (linear), thin.
    pub fn glass(tint: [f32; 3]) -> Material {
        Material {
            base_color: LinearStraight::new(tint[0], tint[1], tint[2], 1.0),
            roughness: 0.02,
            transmission: 1.0,
            ..Material::default()
        }
    }

    /// Metallic car paint of `color` (linear): a metallic base half rough,
    /// flaked, under a full, smooth clear coat.
    pub fn car_paint(color: [f32; 3]) -> Material {
        Material {
            base_color: LinearStraight::new(color[0], color[1], color[2], 1.0),
            metallic: 0.7,
            roughness: 0.45,
            clearcoat: 1.0,
            clearcoat_roughness: 0.03,
            flakes: 0.4,
            ..Material::default()
        }
    }
}

/// A mesh the scene lane draws: a built-in [`Shape`] or an uploaded mesh.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct MeshId(u32);

impl MeshId {
    /// The id's dense index.
    #[inline]
    pub const fn index(self) -> usize {
        self.0 as usize
    }

    pub(crate) const fn new(index: u32) -> MeshId {
        MeshId(index)
    }
}

impl From<Shape> for MeshId {
    #[inline]
    fn from(shape: Shape) -> MeshId {
        MeshId(shape as u32)
    }
}

/// How a camera projects.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Projection {
    /// Perspective, with this vertical field of view in radians.
    Perspective { fov_y: f32 },
    /// Orthographic, viewing this many world units from the bottom of the
    /// view to its top.
    Orthographic { height: f32 },
    /// Perspective over an off-centre frustum, as a headset's eye sees: the
    /// angles in radians of its left, right, lower and upper sides from
    /// the view axis, `left` and `down` negative where they lie left of and
    /// below it. The view's own shape is its frustum's, whatever the target's.
    Fov {
        left: f32,
        right: f32,
        down: f32,
        up: f32,
    },
}

impl Projection {
    /// The tangents of a perspective view's left, right, lower and upper
    /// sides for a view `aspect` wide per unit of height; `None` for an
    /// orthographic one.
    pub(crate) fn tangents(&self, aspect: f32) -> Option<[f32; 4]> {
        match *self {
            Projection::Perspective { fov_y } => {
                let t = (fov_y * 0.5).tan();
                Some([-t * aspect, t * aspect, -t, t])
            }
            Projection::Fov {
                left,
                right,
                down,
                up,
            } => Some([left.tan(), right.tan(), down.tan(), up.tan()]),
            Projection::Orthographic { .. } => None,
        }
    }

    /// How tall a perspective view is a unit along it, its upper side's
    /// tangent less its lower's; `None` for an orthographic one.
    pub(crate) fn span(&self) -> Option<f32> {
        self.tangents(1.0).map(|[_, _, d, u]| u - d)
    }
}

/// Where a scene is seen from.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Camera {
    pub eye: Vec3,
    pub target: Vec3,
    pub up: Vec3,
    pub projection: Projection,
    /// The distance to the near plane, greater than zero.
    pub near: f32,
    /// The distance to the far plane; infinite (the default) for a
    /// perspective camera that never clips the distance.
    pub far: f32,
}

impl Default for Camera {
    fn default() -> Camera {
        Camera {
            eye: vec3(0.0, 6.0, 12.0),
            target: Vec3::ZERO,
            up: vec3(0.0, 1.0, 0.0),
            projection: Projection::Perspective {
                fov_y: 50f32.to_radians(),
            },
            near: 0.1,
            far: f32::INFINITY,
        }
    }
}

/// The far plane an orthographic camera with an infinite `far` uses.
const ORTHO_FAR: f32 = 1.0e4;

impl Camera {
    /// World to clip space for a view `aspect` wide per unit of height, with
    /// reversed depth (near at 1, far at 0).
    pub fn view_proj(&self, aspect: f32) -> Mat4 {
        let near = self.near.max(1e-4);
        let proj = match self.projection {
            Projection::Perspective { fov_y } => {
                Mat4::perspective_reversed(fov_y, aspect, near, self.far)
            }
            Projection::Fov { .. } => {
                let [l, r, d, u] = self
                    .projection
                    .tangents(aspect)
                    .unwrap_or([-1.0, 1.0, -1.0, 1.0]);
                Mat4::frustum_reversed(l, r, d, u, near, self.far)
            }
            Projection::Orthographic { height } => {
                let far = if self.far.is_finite() {
                    self.far
                } else {
                    ORTHO_FAR
                };
                Mat4::ortho_reversed(height * aspect, height, near, far)
            }
        };
        proj.mul(&Mat4::look_at(self.eye, self.target, self.up))
    }
}

/// How a scene is lit: one directional light, the environment around it,
/// and exponential fog. Colors are linear RGB.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Lighting {
    /// The direction toward the light.
    pub direction: Vec3,
    pub color: [f32; 3],
    /// A white diffuse surface facing a light of intensity 1 reflects its
    /// color.
    pub intensity: f32,
    /// The environment's light from above and from below, when the frame
    /// names no [`Environment`] of its own: a sky that brightens from their
    /// mean at the horizon.
    pub sky: [f32; 3],
    pub ground: [f32; 3],
    /// How strongly the environment lights diffusely, and how strongly it is
    /// reflected.
    pub ambient: f32,
    pub reflections: f32,
    /// What lit colors are scaled by before they are tone mapped into the
    /// target's range.
    pub exposure: f32,
    pub fog: [f32; 3],
    /// The fog's density per unit of distance; `0.0` for none.
    pub fog_density: f32,
    /// How far from the eye the fog begins: nearer, the air is clear.
    pub fog_start: f32,
    /// How fast the fog thins with height, per unit up, `0.0` for fog as
    /// thick at every height; thinning, it is `fog_density` thick at
    /// `fog_height`, thicker below and thinner above.
    pub fog_falloff: f32,
    pub fog_height: f32,
    /// The shadows the light casts.
    pub shadows: Shadows,
    /// How the scene's surfaces occlude the environment's light from each
    /// other.
    pub occlusion: AmbientOcclusion,
    /// Light bounced once between the surfaces; [`Gi::NONE`] by default.
    pub gi: Gi,
    /// Reflections found on the screen; [`ScreenReflections::NONE`] by
    /// default.
    pub screen_reflections: ScreenReflections,
}

impl Default for Lighting {
    fn default() -> Lighting {
        Lighting {
            direction: vec3(0.4, 0.85, 0.35),
            color: [1.0, 0.96, 0.9],
            intensity: 1.0,
            sky: [0.32, 0.36, 0.45],
            ground: [0.1, 0.09, 0.08],
            ambient: 1.0,
            reflections: 1.0,
            exposure: 1.0,
            fog: [0.62, 0.7, 0.8],
            fog_density: 0.0,
            fog_start: 0.0,
            fog_falloff: 0.0,
            fog_height: 0.0,
            shadows: Shadows::default(),
            occlusion: AmbientOcclusion::default(),
            gi: Gi::NONE,
            screen_reflections: ScreenReflections::NONE,
        }
    }
}

/// The light on an upward face of the default lighting, its sky's and its
/// sun's, by luminance: what [`Lighting::from_environment`] exposes an
/// environment's to.
const DEFAULT_LIGHT: f32 = 1.149;

impl Lighting {
    /// The default lighting driven by `env`: lit by its
    /// [`sun`](Environment::sun) where it has one, none otherwise; exposed
    /// so an upward face is as bright as under the default lighting,
    /// however bright the environment's light; fogged in the color of its
    /// [`horizon`](Environment::horizon), exposed alike. Set the
    /// environment as the frame's too.
    pub fn from_environment(env: &Environment) -> Lighting {
        let defaults = Lighting::default();
        let lum = |c: [f32; 3]| 0.2126 * c[0] + 0.7152 * c[1] + 0.0722 * c[2];
        let (direction, color, intensity) = match env.sun() {
            Some(sun) => {
                let brightest = sun.light.iter().copied().fold(0.0f32, f32::max);
                let d = sun.direction;
                (
                    vec3(d[0], d[1], d[2]),
                    sun.light.map(|c| c / brightest.max(1e-12)),
                    brightest,
                )
            }
            None => (defaults.direction, defaults.color, 0.0),
        };
        let up = vec3(0.0, 1.0, 0.0);
        let sun_up = intensity * lum(color) * direction.normalize().dot(up).max(0.0);
        let light = lum(env.irradiance([0.0, 1.0, 0.0])) + sun_up;
        let exposure = if light > 0.0 {
            DEFAULT_LIGHT / light
        } else {
            1.0
        };
        Lighting {
            direction,
            color,
            intensity,
            exposure,
            fog: env.horizon().map(|c| c * exposure),
            ..defaults
        }
    }

    /// The environment of a frame that names none: [`Environment::gradient`]
    /// of its sky and ground.
    pub fn sky_environment(&self) -> Environment {
        let horizon = core::array::from_fn(|i| (self.sky[i] + self.ground[i]) * 0.5);
        Environment::gradient(self.sky, horizon, self.ground)
    }
}

/// One frame of a scene: what [`Renderer::swap_scene`] hands the renderer.
///
/// Its instances are grouped by material and mesh, one batch each, so the
/// lane draws each in one instanced draw: the opaque batches first, then
/// the blended materials' instances and the sprites, sorted back to front
/// over them. Filling reuses the batches' storage, so a steady scene
/// refills without allocating.
///
/// [`Renderer::swap_scene`]: crate::Renderer::swap_scene
#[derive(Debug, Clone, Default, PartialEq)]
pub struct SceneFrame {
    pub camera: Camera,
    /// The other eye of a frame a headset shows, `camera` the first's: both
    /// are drawn at once into the two layers of an array
    /// ([`Renderer::render_views_to_texture`](crate::Renderer::render_views_to_texture)),
    /// what each sees culled, lit and shadowed together. The eyes look the
    /// same way, side by side.
    pub stereo: Option<Camera>,
    pub lighting: Lighting,
    /// The environment lighting the scene; `None` for its sky's
    /// ([`Environment::from_sky`]), or without one its lighting's
    /// [`sky_environment`](Lighting::sky_environment).
    pub environment: Option<Arc<Environment>>,
    /// A look: a color lookup table each display color is mapped through
    /// in the last pass, after the contrast and saturation, by the grade's
    /// [`lut_amount`](Grade::lut_amount). Uploaded once while frames hold
    /// it; another table makes the post chain again, its histories new.
    pub lut: Option<Arc<ColorLut>>,
    /// The sky drawn where no opaque mesh is, behind the blended ones and
    /// the sprites, exposed and tone mapped as the meshes are; `None` shows
    /// the background.
    pub sky: Option<Sky>,
    /// The frame's environment drawn where no opaque mesh is and there is
    /// no `sky`, as the sky is.
    pub dome: Option<Dome>,
    /// What shows where nothing is drawn and there is no sky, straight
    /// linear RGBA. A transparent background lets the 2D content behind the
    /// scene show through.
    pub background: LinearStraight,
    /// What the picture goes through once drawn: bloom and FXAA.
    pub post: Post,
    /// Passes of its own over the picture, `.vs` brush programs, in the
    /// order they run within their stage.
    pub passes: Vec<ScenePass>,
    /// Irradiance probes over its still world ([`Probes::grid`]), whose
    /// light stands in for the environment's diffuse light where they
    /// hold the point; `None` reads none.
    pub probes: Option<Arc<ProbeGrid>>,
    /// How far behind the latest step it draws, `0.0` (where the step left
    /// everything) to `1.0` (where it found it): each instance is drawn
    /// back along its `motion` by this much.
    pub lag: f32,
    /// Culls each body bucket of at least [`GPU_CULL_ROWS`] rows row by row
    /// on the GPU, where the backend can, rather than by its pages on the
    /// CPU; and each opaque batch as large whose instances one program
    /// draws, in a frame that casts no shadow, rather than one by one.
    pub gpu_cull: bool,
    /// Culls what lies wholly behind the frame's largest opaque instances
    /// on screen: the nearest dozens of meshes of few triangles (or with an
    /// occluder given, [`Renderer::set_scene_mesh_occluder`]) drawn into a
    /// coarse depth on the CPU, conservatively, so nothing that would show
    /// is culled. Worth its cost where walls, hills or buildings hide much
    /// of a scene.
    ///
    /// [`Renderer::set_scene_mesh_occluder`]: crate::Renderer::set_scene_mesh_occluder
    pub occlusion_culling: bool,
    /// How many pixels on screen a mesh's simpler level may stray from it
    /// by: each instance of a mesh with levels
    /// ([`Renderer::set_scene_mesh_lods`]) is drawn, and casts, by the
    /// coarsest whose error is within this at its distance. `0.0` (the
    /// default) draws every mesh whole.
    ///
    /// [`Renderer::set_scene_mesh_lods`]: crate::Renderer::set_scene_mesh_lods
    pub lod_pixels: f32,
    /// The share of its device pixels across it renders at, its picture
    /// drawn up over its rect: `0.0` (the default) is `1.0`, all of them;
    /// at least `0.25`. What a [`QualityGovernor`] turns down first.
    pub render_scale: f32,
    /// What [`Material::reveal`] materials are dithered out in front of.
    pub reveal: Option<Reveal>,
    /// A water, drawn over the opaque meshes and the sky, under the
    /// blended ones.
    pub water: Option<Water>,
    /// A grass, drawn with the opaque meshes.
    pub grass: Option<Grass>,
    /// The wind swaying its grass and drifting its smoke.
    pub wind: Wind,
    /// Boxes of mist and smoke the light shafts pass through, the first
    /// [`FOG_VOLUMES`](viso_gpu::scene::FOG_VOLUMES) of them.
    pub fog_volumes: Vec<FogVolume>,
    /// A still world the view is path traced through instead of drawn,
    /// where the device renders half floats; elsewhere the frame is drawn
    /// as it is.
    pub traced: Option<TracedView>,
    batches: Batches,
    sprites: Vec<SceneSprite>,
    particles: Vec<ParticleEmitter>,
    decals: Vec<(MaterialId, SceneInstance)>,
    splats: Vec<(MaterialId, SceneInstance)>,
    /// The splat clouds that cast shadows.
    pub(crate) casting_splats: Vec<MaterialId>,
    /// Lines and points hidden behind the opaque surfaces, and those drawn
    /// over everything.
    lines: Vec<SceneInstance>,
    lines_over: Vec<SceneInstance>,
    skinned: Vec<SkinnedDraw>,
    /// The skinned draws' palettes: three rows of each joint's affine.
    joints: Vec<[f32; 4]>,
    /// The instances drawn from vertices of their own, a mesh's morphed.
    morphed: Vec<MorphedDraw>,
    /// The morphed draws' vertices, laid out as their meshes' are.
    morph_bytes: Vec<u8>,
    /// The retained groups it draws.
    groups: Vec<GroupRef>,
    /// The body sets it draws.
    bodies: Vec<BodiesRef>,
    /// The point and spot lights.
    lights: Vec<Light>,
    static_lights: Vec<StaticLightsRef>,
    /// What the post's [`Highlight`] outlines.
    highlights: Vec<(MeshId, MaterialId, SceneInstance)>,
    /// The dither band ([`Dither::band`]) the draws pushed now carry, inside
    /// [`push_dithered`](SceneFrame::push_dithered); `0.0` for none.
    band: f32,
}

/// A point light, a spot light with a cone, or a rectangle: its color
/// linear, lighting a white diffuse surface it faces from one unit away as
/// a directional light of `intensity` would, falling off with the square
/// of the distance to nothing at `range`.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Light {
    pub position: Vec3,
    pub color: [f32; 3],
    pub intensity: f32,
    pub range: f32,
    /// A spot light's cone: the direction it points along and the inner and
    /// outer half angles, in radians, across which it fades out.
    pub spot: Option<Spot>,
    /// A rectangle light's half sides about its position: it lights the
    /// side their cross product faces, each surface point from the
    /// rectangle's points that light it most. It casts no shadow.
    pub area: Option<Area>,
    /// Whether it casts shadows, under the frame's [`Shadows`] strength: a
    /// spot through one view, a point light through six, the cube's faces,
    /// each a tile of the shadow atlas sized by how bright and how large on
    /// screen the light is. Of the casting lights a fill lights with, the
    /// most telling take tiles while [`LOCAL_SHADOWS`] views fit; the rest
    /// light unshadowed. A view whose light and casters stand still is
    /// drawn once and kept.
    pub shadow: bool,
    /// The half extents of a box about it whose inside casts none of its
    /// shadows: the body carrying it, which would otherwise hide all it
    /// lights. Each view's shadows begin past the box's far side along the
    /// view. `[0.0; 3]` for none.
    pub clearance: [f32; 3],
}

/// What a frame shows through its revealing materials: a target, and the
/// radius about it that the corridor from the camera to it reaches (a
/// cone from the eye, or a cylinder for an orthographic camera). A
/// revealing material is dithered out within it, up to half the radius
/// short of the target.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Reveal {
    pub target: Vec3,
    pub radius: f32,
}

/// A rectangle light's half sides.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Area {
    pub across: Vec3,
    pub up: Vec3,
}

/// A spot light's cone.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Spot {
    pub direction: Vec3,
    pub inner: f32,
    pub outer: f32,
}

impl Light {
    /// A point light at `position` of `color` and `intensity`, reaching
    /// `range`.
    pub fn point(position: Vec3, color: [f32; 3], intensity: f32, range: f32) -> Light {
        Light {
            position,
            color,
            intensity,
            range,
            spot: None,
            area: None,
            shadow: false,
            clearance: [0.0; 3],
        }
    }

    /// It casting shadows ([`shadow`](Self::shadow)).
    pub fn casting(mut self) -> Light {
        self.shadow = true;
        self
    }

    /// Its shadows clear of a box of half extents `half` about it
    /// ([`clearance`](Self::clearance)).
    pub fn clear_of(mut self, half: [f32; 3]) -> Light {
        self.clearance = half.map(|h| if h.is_finite() { h.max(0.0) } else { 0.0 });
        self
    }

    /// It as a spot along `direction`, full within `inner` of it and out
    /// past `outer` (half angles, radians).
    pub fn spot(mut self, direction: Vec3, inner: f32, outer: f32) -> Light {
        let outer = outer.clamp(1e-3, core::f32::consts::FRAC_PI_2);
        self.area = None;
        self.spot = Some(Spot {
            direction,
            inner: inner.clamp(0.0, outer),
            outer,
        });
        self
    }

    /// It as a rectangle about its position, `2 × across` by `2 × up`,
    /// lighting the side `across × up` faces ([`area`](Self::area)).
    pub fn rect(mut self, across: Vec3, up: Vec3) -> Light {
        self.spot = None;
        self.area = Some(Area { across, up });
        self
    }

    /// How much it lights at `eye`: its intensity over the squared distance
    /// to it, past its range none.
    fn weight(&self, eye: Vec3) -> f32 {
        let d = (self.position - eye).length();
        self.intensity * self.color.iter().fold(0.0f32, |m, &c| m.max(c))
            / (d.max(self.range * 0.25).max(1e-3)).powi(2)
    }

    /// The sphere its light reaches within: about a point light's position
    /// its range; about a spot's cone the smallest sphere holding it.
    pub(crate) fn bounds(&self) -> (Vec3, f32) {
        let r = self.range.max(1e-3);
        let Some(s) = self.spot else {
            return (self.position, r);
        };
        let d = if s.direction.length() > 1e-6 {
            s.direction.normalize()
        } else {
            vec3(0.0, -1.0, 0.0)
        };
        let (sin, cos) = s.outer.sin_cos();
        if s.outer > core::f32::consts::FRAC_PI_4 {
            (self.position + d * (r * cos), r * sin)
        } else {
            let half = r / (2.0 * cos);
            (self.position + d * half, half)
        }
    }

    /// Its texels in the light map ([`LIGHT_TEXELS`](viso_gpu::scene::LIGHT_TEXELS)).
    pub(crate) fn texels(&self) -> [[f32; 4]; 4] {
        let p = self.position;
        let c = self.color.map(|c| c * self.intensity);
        let (dir, inner, outer) = match self.spot {
            Some(s) => {
                let d = if s.direction.length() > 1e-6 {
                    s.direction.normalize()
                } else {
                    vec3(0.0, -1.0, 0.0)
                };
                (d, s.inner.cos(), s.outer.cos())
            }
            None => (vec3(0.0, -1.0, 0.0), 1.0, -2.0),
        };
        if let Some(Area { across: a, up: b }) = self.area {
            return [
                [p.x, p.y, p.z, self.range.max(1e-3)],
                [c[0], c[1], c[2], -3.0],
                [a.x, a.y, a.z, 0.0],
                [b.x, b.y, b.z, 0.0],
            ];
        }
        [
            [p.x, p.y, p.z, self.range.max(1e-3)],
            [c[0], c[1], c[2], outer],
            [dir.x, dir.y, dir.z, inner],
            [0.0; 4],
        ]
    }
}

/// One instance of a skinned mesh, posed by its own palette.
#[derive(Debug, Clone, PartialEq)]
pub(crate) struct SkinnedDraw {
    pub mesh: MeshId,
    pub material: MaterialId,
    pub instance: SceneInstance,
    /// Its palette's rows in [`SceneFrame::joints`].
    pub joints: core::ops::Range<u32>,
    /// The posed mesh's box in its own space.
    pub bounds: Bounds,
}

/// One instance of a mesh drawn from vertices of its own: the mesh's
/// morphed, its indices kept, posed by its own palette when skinned.
#[derive(Debug, Clone, PartialEq)]
pub(crate) struct MorphedDraw {
    pub mesh: MeshId,
    pub material: MaterialId,
    pub instance: SceneInstance,
    /// Its vertices' bytes in [`SceneFrame::morph_bytes`].
    pub vertices: core::ops::Range<u32>,
    /// Its palette's rows in [`SceneFrame::joints`], for a skinned mesh.
    pub joints: Option<core::ops::Range<u32>>,
    /// The morphed (and posed) mesh's box in its own space.
    pub bounds: Bounds,
    /// Morphed on the device, from no vertices of the frame's.
    pub job: Option<MorphJob>,
    /// The mesh it deforms, uploaded by the lane while frames draw it, in
    /// place of `mesh`.
    pub deforms: Option<Arc<SceneMesh>>,
}

/// A morph the device does: the vertices and offsets it reads, and its
/// live targets with their weights.
#[derive(Debug, Clone, Copy, PartialEq)]
pub(crate) struct MorphJob {
    pub source: resident::MorphSource,
    /// Each target's index (its top bit set where it moves normals) and
    /// weight; the first `live` of them.
    pub targets: [(u32, f32); viso_shader::kernel::MORPH_TARGETS],
    pub live: u32,
}

/// The instances of one mesh in one material.
#[derive(Debug, Clone, Default, PartialEq)]
struct Batch {
    material: MaterialId,
    mesh: MeshId,
    /// In pages of their own, so a device may read them where they lie.
    instances: pages::Pages<SceneInstance>,
    /// The [`Kinds`] of its instances, gathered as they are pushed.
    kinds: u8,
}

/// What tells the instances of a batch apart for drawing, a bit each,
/// gathered as they are pushed so a fill need not read them again to know
/// whether one program draws them all.
pub(crate) struct Kinds;

impl Kinds {
    /// Some instance mirrors its mesh; some keeps its winding.
    pub(crate) const MIRRORS: u8 = 1;
    pub(crate) const KEEPS: u8 = 2;
    /// Some instance fades or is drawn back along its motion, which only
    /// the full program draws; some is neither.
    pub(crate) const FULL: u8 = 4;
    pub(crate) const LEAN: u8 = 8;
    /// Some instance moved in the latest step.
    pub(crate) const MOVES: u8 = 16;

    /// The kinds of `instance`, without a branch.
    #[inline]
    pub(crate) fn of(instance: &SceneInstance) -> u8 {
        let m = instance.mirrors();
        let full = !((instance.motion[3] == 0.0) & (instance.color[3] > 0.0));
        let [x, y, z, _] = instance.motion;
        let moves = (x != 0.0) | (y != 0.0) | (z != 0.0);
        u8::from(m)
            | u8::from(!m) << 1
            | u8::from(full) << 2
            | u8::from(!full) << 3
            | u8::from(moves) << 4
    }
}

impl Default for MaterialId {
    fn default() -> MaterialId {
        MaterialId::LIT
    }
}

/// A frame's batches, in the order they were first pushed; the storage of
/// the ones a clear let go of is kept for the next fill.
#[derive(Debug, Clone, Default, PartialEq)]
pub(crate) struct Batches {
    /// Each mesh's live batches, by [`MeshId::index`]: indices into
    /// `batches`.
    by_mesh: Vec<Vec<u32>>,
    batches: Vec<Batch>,
    /// How many of `batches` are live.
    live: usize,
    /// The batch the latest push went to, when it is live.
    last: usize,
}

impl Batches {
    pub(crate) fn clear(&mut self) {
        for b in &mut self.batches[..self.live] {
            self.by_mesh[b.mesh.index()].clear();
            b.instances.clear();
            b.kinds = 0;
        }
        self.live = 0;
        self.last = 0;
    }

    /// Add `instance` to the batch of `mesh` in `material`; one pushed to
    /// the batch the last push went to finds it at once.
    #[inline]
    pub(crate) fn push(&mut self, mesh: MeshId, material: MaterialId, instance: SceneInstance) {
        if let Some(b) = self.batches[..self.live].get_mut(self.last)
            && b.mesh == mesh
            && b.material == material
        {
            b.kinds |= Kinds::of(&instance);
            b.instances.push(instance);
            return;
        }
        self.push_found(mesh, material, instance);
    }

    fn push_found(&mut self, mesh: MeshId, material: MaterialId, instance: SceneInstance) {
        if self.by_mesh.len() <= mesh.index() {
            self.by_mesh.resize_with(mesh.index() + 1, Vec::new);
        }
        let found = self.by_mesh[mesh.index()]
            .iter()
            .copied()
            .find(|&b| self.batches[b as usize].material == material);
        let b = match found {
            Some(b) => b as usize,
            None => {
                if self.live == self.batches.len() {
                    self.batches.push(Batch::default());
                }
                let b = self.live;
                self.live += 1;
                let batch = &mut self.batches[b];
                batch.material = material;
                batch.mesh = mesh;
                self.by_mesh[mesh.index()].push(b as u32);
                b
            }
        };
        let batch = &mut self.batches[b];
        batch.kinds |= Kinds::of(&instance);
        batch.instances.push(instance);
        self.last = b;
    }

    pub(crate) fn extend(
        &mut self,
        mesh: MeshId,
        material: MaterialId,
        instances: &[SceneInstance],
    ) {
        let Some((first, rest)) = instances.split_first() else {
            return;
        };
        self.push(mesh, material, *first);
        let batch = &mut self.batches[self.last];
        batch.kinds |= rest.iter().fold(0, |k, i| k | Kinds::of(i));
        batch.instances.extend_from_slice(rest);
    }

    pub(crate) fn get(&self, b: usize) -> &[SceneInstance] {
        self.batches[..self.live][b].instances.as_slice()
    }

    pub(crate) fn region(&self, b: usize) -> Option<(u64, NonNull<u8>, usize)> {
        self.batches[..self.live][b].instances.region()
    }

    pub(crate) fn kinds(&self, b: usize) -> u8 {
        self.batches[..self.live][b].kinds
    }

    pub(crate) fn iter(&self) -> impl Iterator<Item = (MaterialId, MeshId, &[SceneInstance])> {
        self.batches[..self.live]
            .iter()
            .map(|b| (b.material, b.mesh, b.instances.as_slice()))
    }
}

/// A particle: a soft disc of `radius` at `position`, always facing the
/// camera, in a color the frame premultiplies as it is pushed.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct SceneSprite {
    pub position: Vec3,
    pub radius: f32,
    color: [f32; 4],
}

impl SceneSprite {
    /// A sprite of `radius` at `position` in `color`, its alpha the disc's
    /// opacity at its centre.
    pub fn new(position: Vec3, radius: f32, color: LinearStraight) -> SceneSprite {
        SceneSprite {
            position,
            radius,
            color: premultiplied(color),
        }
    }

    /// The sprite on a [`Shape::Plane`] turned to face along `-forward`,
    /// spanned by `right` and `up`, at least `least` across. A sprite
    /// smaller than that is drawn at it, its opacity lowered by the ratio of
    /// their areas, so a particle under a pixel still shows as faintly as
    /// its size warrants rather than vanishing between the pixel centres.
    pub(crate) fn facing(
        &self,
        (right, up, forward): (Vec3, Vec3, Vec3),
        least: f32,
    ) -> SceneInstance {
        let (r, color) = if self.radius < least && least > 0.0 {
            let k = (self.radius / least).powi(2);
            (least, self.color.map(|c| c * k))
        } else {
            (self.radius, self.color)
        };
        let (x, y, z) = (right * r, forward * -1.0, up * r);
        let p = self.position;
        SceneInstance {
            rows: [
                [x.x, y.x, z.x, p.x],
                [x.y, y.y, z.y, p.y],
                [x.z, y.z, z.z, p.z],
            ],
            color,
            motion: [0.0; 4],
        }
    }
}

impl SceneFrame {
    /// An empty frame with the default camera and lighting.
    pub fn new() -> SceneFrame {
        SceneFrame::default()
    }

    /// Drop every instance and sprite, keeping the storage.
    pub fn clear_instances(&mut self) {
        self.batches.clear();
        self.sprites.clear();
        self.particles.clear();
        self.decals.clear();
        self.splats.clear();
        self.casting_splats.clear();
        self.lines.clear();
        self.lines_over.clear();
        self.skinned.clear();
        self.joints.clear();
        self.morphed.clear();
        self.morph_bytes.clear();
        self.groups.clear();
        self.bodies.clear();
        self.lights.clear();
        self.static_lights.clear();
        self.highlights.clear();
    }

    /// Outline `instance` of `mesh` with the post's
    /// [`highlight`](Post::highlight): a selection. It is drawn into the
    /// highlight's mask alone, so what the frame draws it as is pushed as
    /// well; `material` is its own, for its cut-out. A skinned mesh is not
    /// outlined.
    pub fn highlight(
        &mut self,
        mesh: impl Into<MeshId>,
        material: MaterialId,
        instance: SceneInstance,
    ) {
        self.highlights.push((mesh.into(), material, instance));
    }

    /// What it outlines, in the order they were added.
    pub fn highlights(&self) -> &[(MeshId, MaterialId, SceneInstance)] {
        &self.highlights
    }

    /// Add `light`. A fill lights with the [`MAX_LIGHTS`] whose reach the
    /// camera sees that light the most where the camera is, each cluster of
    /// the view (a column and row of the screen and a slice of its depth)
    /// with the brightest [`CLUSTER_LIGHTS`] of them whose reach touches
    /// it.
    pub fn push_light(&mut self, light: Light) {
        self.lights.push(light);
    }

    /// The lights, in the order they were pushed.
    pub fn lights(&self) -> &[Light] {
        &self.lights
    }

    /// Light it with `lights` too, lights that never move: indexed once, so
    /// a fill picks among them by the cells about its view, not by every
    /// light, as it picks among those pushed.
    pub fn push_static_lights(&mut self, lights: &Arc<StaticLights>) {
        self.static_lights.push(StaticLightsRef(lights.clone()));
    }

    /// The static lights it is lit by, in the order they were pushed.
    pub fn static_lights(&self) -> impl Iterator<Item = &Arc<StaticLights>> {
        self.static_lights.iter().map(|s| &s.0)
    }

    /// The lights a fill seen through `frustum` from `eye` lights with of
    /// `lights`, into `lit` by index, the brightest first: the
    /// [`MAX_LIGHTS`] whose reach the frustum sees that light the most where
    /// the camera is.
    pub(crate) fn pick_lights(
        lights: &[Light],
        frustum: &Frustum,
        eye: Vec3,
        lit: &mut Vec<(f32, u32)>,
    ) {
        lit.clear();
        for (i, l) in lights.iter().enumerate() {
            let (c, r) = l.bounds();
            if l.intensity > 0.0 && l.range > 0.0 && frustum.sees(c.to_array(), [r; 3]) {
                lit.push((l.weight(eye), i as u32));
            }
        }
        // The brightest first, the earlier pushed first among equals.
        lit.sort_by(|a, b| b.0.total_cmp(&a.0).then(a.1.cmp(&b.1)));
        lit.truncate(MAX_LIGHTS);
    }

    /// Draw retained `group` in this frame: uploaded by the first fill that
    /// draws it, then drawn from its own buffer by every fill of a frame
    /// holding the same `Arc`, culled whole by its world box. A group
    /// changed is a new `Arc`.
    pub fn push_group(&mut self, group: &Arc<SceneGroup>) {
        self.groups
            .push(GroupRef(group.clone(), Dither::ALL, [0.0; 3]));
    }

    /// Draw retained `group` as [`push_group`](Self::push_group) does, in
    /// only `dither`'s part of the pixels: a side of a crossfade with what
    /// stands in for it, the other side pushed with the other part. Of the
    /// two, the side keeping more pixels casts the shadow. Nothing for a
    /// part of none.
    pub fn push_group_dithered(&mut self, group: &Arc<SceneGroup>, dither: Dither) {
        self.push_group_moved(group, dither, Vec3::ZERO);
    }

    /// Draw retained `group` as [`push_group_dithered`](Self::push_group_dithered)
    /// does, every instance moved by `by`: what keeps a group made before
    /// the world's origin moved where it was, its meshes, maps and bakes
    /// kept, its instances laid out again only when `by` is not the move
    /// it was last drawn with. A group is drawn with one move at a time.
    pub fn push_group_moved(&mut self, group: &Arc<SceneGroup>, dither: Dither, by: Vec3) {
        if !dither.is_empty() {
            self.groups
                .push(GroupRef(group.clone(), dither, by.to_array()));
        }
    }

    /// Draw `bodies` in this frame from the rows the lane keeps of them:
    /// it uploads the pages written since it last drew them, and culls
    /// each page by its box.
    pub fn push_bodies(&mut self, bodies: &mut SceneBodies) {
        self.bodies.push(BodiesRef(bodies.set().clone()));
    }

    /// The body sets it draws, in the order they were pushed.
    pub fn bodies(&self) -> impl Iterator<Item = &Arc<BodySet>> {
        self.bodies.iter().map(|b| &b.0)
    }

    /// The groups it draws, in the order they were pushed.
    pub fn groups(&self) -> impl Iterator<Item = &Arc<SceneGroup>> {
        self.groups.iter().map(|g| &g.0)
    }

    /// The groups it draws and the part of the pixels each keeps.
    pub fn dithered_groups(&self) -> impl Iterator<Item = (&Arc<SceneGroup>, Dither)> {
        self.groups.iter().map(|g| (&g.0, g.1))
    }

    /// The groups it draws, the part of the pixels each keeps and how far
    /// it moves them.
    pub fn moved_groups(&self) -> impl Iterator<Item = (&Arc<SceneGroup>, Dither, Vec3)> {
        self.groups
            .iter()
            .map(|g| (&g.0, g.1, Vec3::from_array(g.2)))
    }

    /// Pushes what `push` pushes in only `dither`'s part of the pixels, as
    /// [`push_group_dithered`](Self::push_group_dithered) draws a group: a
    /// side of a crossfade with what stands in for it. Its instances and
    /// its skinned and morphed draws carry the band in place of a fade of
    /// their own; one with a fade keeps it. Nothing for a part of none.
    pub fn push_dithered(&mut self, dither: Dither, push: impl FnOnce(&mut SceneFrame)) {
        if dither.is_empty() {
            return;
        }
        let outer = core::mem::replace(&mut self.band, dither.band());
        push(self);
        self.band = outer;
    }

    /// `instance` in the band draws carry now, unless it fades itself.
    #[inline]
    fn banded(&self, mut instance: SceneInstance) -> SceneInstance {
        if self.band != 0.0 && instance.motion[3] == 0.0 {
            instance.motion[3] = self.band;
        }
        instance
    }

    /// Add `instance` of `mesh` in [`MaterialId::LIT`], lit by the scene's
    /// light.
    pub fn push(&mut self, mesh: impl Into<MeshId>, instance: SceneInstance) {
        self.push_with(mesh, MaterialId::LIT, instance);
    }

    /// Add `instance` of `mesh` in [`MaterialId::UNLIT`], its color as is:
    /// debug geometry, or a surface that glows.
    pub fn push_unlit(&mut self, mesh: impl Into<MeshId>, instance: SceneInstance) {
        self.push_with(mesh, MaterialId::UNLIT, instance);
    }

    /// Add `instance` of `mesh` in `material`.
    pub fn push_with(
        &mut self,
        mesh: impl Into<MeshId>,
        material: MaterialId,
        instance: SceneInstance,
    ) {
        let instance = self.banded(instance);
        self.batches.push(mesh.into(), material, instance);
    }

    /// Add each of `instances` of `mesh` in `material`, in order: what
    /// pushing them one by one does, for instances a caller keeps between
    /// fills.
    pub fn push_all(
        &mut self,
        mesh: impl Into<MeshId>,
        material: MaterialId,
        instances: &[SceneInstance],
    ) {
        let mesh = mesh.into();
        if self.band != 0.0 {
            for &i in instances {
                self.push_with(mesh, material, i);
            }
            return;
        }
        self.batches.extend(mesh, material, instances);
    }

    /// Add `instance` of skinned mesh `mesh` (one
    /// [`Renderer::create_scene_skinned_mesh`] made) in `material`, each of
    /// its vertices moved by `joints` — every joint's affine from the mesh's
    /// bind pose to its pose, in the mesh's space; the first
    /// [`MAX_JOINTS`] — which keep it inside the box `bounds` (its least and
    /// greatest corners, in the mesh's space). Each skinned instance is a
    /// draw of its own.
    ///
    /// [`Renderer::create_scene_skinned_mesh`]: crate::Renderer::create_scene_skinned_mesh
    pub fn push_skinned(
        &mut self,
        mesh: MeshId,
        material: MaterialId,
        instance: SceneInstance,
        joints: &[Mat4],
        bounds: ([f32; 3], [f32; 3]),
    ) {
        self.push_posed_joints(mesh, material, instance, joints.iter().copied(), bounds);
    }

    /// [`push_skinned`](Self::push_skinned) of the joints `joints` yields.
    pub(crate) fn push_posed_joints(
        &mut self,
        mesh: MeshId,
        material: MaterialId,
        instance: SceneInstance,
        joints: impl Iterator<Item = Mat4>,
        bounds: ([f32; 3], [f32; 3]),
    ) {
        let start = self.joints.len() as u32;
        for m in joints.take(MAX_JOINTS) {
            let v = &m.v;
            self.joints
                .extend((0..3).map(|r| [v[r], v[4 + r], v[8 + r], v[12 + r]]));
        }
        let (lo, hi) = bounds;
        let instance = self.banded(instance);
        self.skinned.push(SkinnedDraw {
            mesh,
            material,
            instance,
            joints: start..self.joints.len() as u32,
            bounds: Bounds {
                centre: core::array::from_fn(|i| (lo[i] + hi[i]) * 0.5),
                half: core::array::from_fn(|i| ((hi[i] - lo[i]) * 0.5).max(0.0)),
            },
        });
    }

    /// Adds `instance` of `mesh` in `material` drawn from vertices of its
    /// own, which `write` appends to the bytes it is handed laid out as the
    /// mesh's, returning the box their positions span; skinned by `joints`
    /// (as [`push_skinned`](Self::push_skinned) takes them) when given.
    /// Its box in the mesh's space is `posed` when given, else the one
    /// `write` returns, grown by `pad` either way. With `job`, the device
    /// morphs its vertices and `write` appends none.
    pub(crate) fn push_morphed(
        &mut self,
        (mesh, material, instance): (MeshId, MaterialId, SceneInstance),
        write: impl FnOnce(&mut Vec<u8>) -> ([f32; 3], [f32; 3]),
        joints: Option<impl Iterator<Item = Mat4>>,
        posed: Option<([f32; 3], [f32; 3])>,
        pad: f32,
        job: Option<MorphJob>,
    ) {
        let start = self.morph_bytes.len() as u32;
        let spanned = write(&mut self.morph_bytes);
        let vertices = start..self.morph_bytes.len() as u32;
        let joints = joints.map(|joints| {
            let first = self.joints.len() as u32;
            for m in joints.take(MAX_JOINTS) {
                let v = &m.v;
                self.joints
                    .extend((0..3).map(|r| [v[r], v[4 + r], v[8 + r], v[12 + r]]));
            }
            first..self.joints.len() as u32
        });
        let (lo, hi) = posed.unwrap_or(spanned);
        let instance = self.banded(instance);
        self.morphed.push(MorphedDraw {
            mesh,
            material,
            instance,
            vertices,
            joints,
            bounds: Bounds {
                centre: core::array::from_fn(|i| (lo[i] + hi[i]) * 0.5),
                half: core::array::from_fn(|i| ((hi[i] - lo[i]) * 0.5).max(0.0) + pad),
            },
            job,
            deforms: None,
        });
    }

    /// Draws `instance` of `mesh` in `material` from `vertices`, this
    /// frame's in place of the mesh's own (a cloth's, a soft body's), over
    /// its triangles, each vertex with the mesh's second texture coordinate
    /// and color. The mesh is uploaded once while frames draw it, the
    /// vertices each frame. Vertices more or fewer than the mesh's draw
    /// nothing.
    pub fn push_deformed(
        &mut self,
        mesh: &Arc<SceneMesh>,
        material: MaterialId,
        instance: SceneInstance,
        vertices: &[SceneVertex],
    ) {
        if vertices.len() != mesh.vertices.len() || vertices.is_empty() {
            return;
        }
        const SIZE: usize = SceneVertex::SIZE + VertexExtra::SIZE;
        let start = self.morph_bytes.len();
        self.morph_bytes.resize(start + vertices.len() * SIZE, 0);
        let (mut lo, mut hi) = ([f32::MAX; 3], [f32::MIN; 3]);
        let out = self.morph_bytes[start..].as_chunks_mut::<SIZE>().0;
        for ((v, e), chunk) in vertices.iter().zip(&mesh.extras).zip(out) {
            v.write_to(chunk);
            e.write_to(&mut chunk[SceneVertex::SIZE..]);
            for k in 0..3 {
                lo[k] = lo[k].min(v.position[k]);
                hi[k] = hi[k].max(v.position[k]);
            }
        }
        if !lo.iter().chain(&hi).all(|c| c.is_finite()) {
            self.morph_bytes.truncate(start);
            return;
        }
        self.morphed.push(MorphedDraw {
            mesh: MeshId::new(0),
            material,
            instance,
            vertices: start as u32..self.morph_bytes.len() as u32,
            joints: None,
            bounds: Bounds {
                centre: core::array::from_fn(|i| (lo[i] + hi[i]) * 0.5),
                half: core::array::from_fn(|i| ((hi[i] - lo[i]) * 0.5).max(0.0)),
            },
            job: None,
            deforms: Some(Arc::clone(mesh)),
        });
    }

    /// The morphed draws, each with its vertices' bytes and its palette's
    /// rows when skinned.
    pub(crate) fn morphed(
        &self,
    ) -> impl Iterator<Item = (&MorphedDraw, &[u8], Option<&[[f32; 4]]>)> {
        self.morphed.iter().map(|d| {
            let bytes = &self.morph_bytes[d.vertices.start as usize..d.vertices.end as usize];
            let rows = d
                .joints
                .as_ref()
                .map(|j| &self.joints[j.start as usize..j.end as usize]);
            (d, bytes, rows)
        })
    }

    /// The skinned draws, each with its palette's rows.
    pub(crate) fn skinned(&self) -> impl Iterator<Item = (&SkinnedDraw, &[[f32; 4]])> {
        self.skinned.iter().map(|d| {
            let rows = &self.joints[d.joints.start as usize..d.joints.end as usize];
            (d, rows)
        })
    }

    /// Add a blob shadow: a soft dark disc of `radius` lying on the ground
    /// at `at` (its up the world's `+y`), `darkness` dark at its middle
    /// and fading to nothing at its rim. The cheapest shadow tier, for a
    /// device too small for shadow maps or a small mover's contact under
    /// them: no pass, one blended quad. A caster's blob is darker and
    /// tighter the nearer the ground it is; [`blob_under`] sizes one.
    pub fn push_blob(&mut self, at: Vec3, radius: f32, darkness: f32) {
        let r = radius.max(0.0);
        self.push_with(
            Shape::Plane,
            MaterialId::SPRITE,
            SceneInstance {
                rows: [
                    [r, 0.0, 0.0, at.x],
                    [0.0, 1.0, 0.0, at.y + BLOB_LIFT],
                    [0.0, 0.0, r, at.z],
                ],
                color: [0.0, 0.0, 0.0, darkness.clamp(0.0, 1.0)],
                motion: [0.0; 4],
            },
        );
    }

    /// Add the projected shadow of `instance` of `mesh`: the mesh flattened
    /// along the light of [`lighting`](Self::lighting)'s direction (as it
    /// is now) onto the ground plane `y = ground`, `darkness` dark, blended
    /// over what is there. A cheap shadow tier with the shape of its
    /// caster: no pass, and every caster of a mesh one instanced draw. The
    /// flattened mesh shows only the faces toward the light, so a convex
    /// mesh (each built-in shape) covers its shadow once; a concave one
    /// darkens twice where it overlaps itself. A light nearer the horizon
    /// than [`LOWEST_SUN`] casts as from that height; one below it, none.
    pub fn push_projected_shadow(
        &mut self,
        mesh: impl Into<MeshId>,
        instance: &SceneInstance,
        ground: f32,
        darkness: f32,
    ) {
        let Some(rows) = projected(instance, self.lighting.direction, ground) else {
            return;
        };
        self.push_with(
            mesh,
            MaterialId::SHADE,
            SceneInstance {
                rows,
                color: [0.0, 0.0, 0.0, darkness.clamp(0.0, 1.0)],
                motion: [0.0; 4],
            },
        );
    }

    /// Add the silhouette shadow of a caster placed by `instance`: the
    /// picture of `silhouette` (a material
    /// [`Renderer::create_scene_silhouette`](crate::Renderer::create_scene_silhouette)
    /// made of a [`Silhouette`] placed as `place`) laid on the ground plane
    /// `y = ground` as the light it was baked toward casts it, turned with
    /// the caster, `darkness` dark at its middle and soft at its edge. As
    /// [`push_projected_shadow`](Self::push_projected_shadow) covers the
    /// same ground, from one blended quad; a light nearer the horizon than
    /// [`LOWEST_SUN`] casts as from that height, one from below none. It
    /// follows the direction it was baked for, not the frame's lighting:
    /// bake it anew, toward [`silhouette_toward`](Self::silhouette_toward),
    /// when the light or the caster's turn has moved further than its
    /// picture may be off.
    pub fn push_silhouette_shadow(
        &mut self,
        silhouette: MaterialId,
        place: &SilhouettePlace,
        instance: &SceneInstance,
        ground: f32,
        darkness: f32,
    ) {
        let Some(rows) = silhouette::laid(place, instance, ground, BLOB_LIFT) else {
            return;
        };
        self.push_with(
            Shape::Plane,
            silhouette,
            SceneInstance {
                rows,
                color: [0.0, 0.0, 0.0, darkness.clamp(0.0, 1.0)],
                motion: [0.0; 4],
            },
        );
    }

    /// The direction in the space of a caster placed by `instance` toward
    /// the light of [`lighting`](Self::lighting) as it casts (from no lower
    /// than [`LOWEST_SUN`]): what to bake its [`Silhouette`] toward. `None`
    /// for a light from below or an instance that flattens its caster.
    pub fn silhouette_toward(&self, instance: &SceneInstance) -> Option<Vec3> {
        let (sx, sz) = cast(self.lighting.direction)?;
        // The direction the instance's linear part takes to it, by Cramer's
        // rule.
        let r = &instance.rows;
        let col = |j: usize| Vec3::new(r[0][j], r[1][j], r[2][j]);
        let (a, b, c) = (col(0), col(1), col(2));
        let det = a.dot(b.cross(c));
        if det.abs() < 1e-12 {
            return None;
        }
        let v = Vec3::new(sx, 1.0, sz);
        let local =
            Vec3::new(v.dot(b.cross(c)), a.dot(v.cross(c)), a.dot(b.cross(v))) * (1.0 / det);
        (local.length() > 1e-9).then(|| local.normalize())
    }

    /// Add `sprite`, drawn over the meshes; the lane sorts the sprites back
    /// to front.
    pub fn push_sprite(&mut self, sprite: SceneSprite) {
        self.sprites.push(sprite);
    }

    /// Each material and mesh with instances, with its instances, in the
    /// order they were first pushed.
    pub fn batches(&self) -> impl Iterator<Item = (MaterialId, MeshId, &[SceneInstance])> {
        self.batches.iter()
    }

    /// The instances of batch `b`, counted as [`batches`](Self::batches)
    /// yields them.
    pub(crate) fn batch(&self, b: usize) -> &[SceneInstance] {
        self.batches.get(b)
    }

    /// The [`Kinds`] of the instances of batch `b`.
    pub(crate) fn batch_kinds(&self, b: usize) -> u8 {
        self.batches.kinds(b)
    }

    /// The pages the instances of batch `b` lie in: their allocation's
    /// number, where it starts and its bytes.
    pub(crate) fn batch_region(&self, b: usize) -> Option<(u64, NonNull<u8>, usize)> {
        self.batches.region(b)
    }

    /// The sprites, in the order they were pushed.
    pub fn sprites(&self) -> &[SceneSprite] {
        &self.sprites
    }

    /// Add `emitter`'s particles, drawn over the meshes with the sprites
    /// and the blended, back to front by its origin.
    pub fn push_particles(&mut self, emitter: ParticleEmitter) {
        self.particles.push(emitter);
    }

    /// The particle emitters, in the order they were pushed.
    pub fn particles(&self) -> &[ParticleEmitter] {
        &self.particles
    }

    /// Lay decal `material` (made by
    /// [`Renderer::create_scene_decal`](crate::Renderer::create_scene_decal))
    /// over the opaque surfaces inside the box `instance` places
    /// [`Shape::Cube`] in, its
    /// color tinting the decal's; drawn over the opaque meshes, under the
    /// blended ones.
    pub fn push_decal(&mut self, material: MaterialId, instance: SceneInstance) {
        self.decals.push((material, instance));
    }

    /// The decals, in the order they were pushed.
    pub fn decals(&self) -> &[(MaterialId, SceneInstance)] {
        &self.decals
    }

    /// Draw the splat cloud `splats` (made by
    /// [`Renderer::create_scene_splats`](crate::Renderer::create_scene_splats))
    /// placed by `place`'s affine, its color tinting the cloud's: blended
    /// at its centre's depth among the frame's blended draws, its splats
    /// back to front within it. A cloud draws once a frame: pushed again,
    /// the first placement is drawn.
    pub fn push_splats(&mut self, splats: MaterialId, place: SceneInstance) {
        self.splats.push((splats, place));
    }

    /// [`push_splats`](Self::push_splats), the cloud casting shadows too:
    /// into each of the frame's shadow tiles it reaches, each splat keeping
    /// as much of a texel as its alpha covers there, and from the coarsest
    /// of the cloud's merged levels whose cells are no wider than the
    /// tile's texels. A shadow tile its splats are wider than draws every
    /// one, at about the cost of drawing them in the view.
    pub fn push_splats_casting(&mut self, splats: MaterialId, place: SceneInstance) {
        self.splats.push((splats, place));
        self.casting_splats.push(splats);
    }

    /// The splat clouds, in the order they were pushed.
    pub fn splats(&self) -> &[(MaterialId, SceneInstance)] {
        &self.splats
    }

    /// How many instances and sprites the frame holds, its body sets'
    /// rows among them.
    pub fn instance_count(&self) -> usize {
        self.batches().map(|(_, _, b)| b.len()).sum::<usize>()
            + self.sprites.len()
            + self.skinned.len()
            + self.morphed.len()
            + self.bodies.iter().map(|b| b.0.len()).sum::<usize>()
    }

    /// The frame's uniform block, projected by `view_proj`, lit by an
    /// environment of irradiance `sh`.
    pub(crate) fn uniforms(&self, view_proj: &Mat4, sh: &[[f32; 4]; 9]) -> FrameUniforms {
        let l = &self.lighting;
        let d = normalize([l.direction.x, l.direction.y, l.direction.z]);
        let c = &self.camera.eye;
        // Under the water, the water is the fog: as thick as it takes the
        // light, in the color it scatters of the sun and the sky that reach
        // the eye's depth.
        let under = self
            .water
            .map(|w| (w, w.surface_at(c.x, c.z).0 - c.y))
            .filter(|(_, deep)| *deep > 0.0);
        let (fog, fog_falloff, fog_start) = match under {
            Some((w, deep)) => {
                let a = w.absorption.map(|a| a.max(0.0));
                let sky = sh_irradiance(sh, [0.0, 1.0, 0.0]);
                let color = core::array::from_fn::<f32, 3, _>(|k| {
                    let reaching = l.color[k] * l.intensity * d[1].max(0.0) + sky[k] * l.ambient;
                    w.scatter[k].max(0.0) * reaching * (-a[k] * deep).exp() * l.exposure
                });
                (
                    [color[0], color[1], color[2], (a[0] + a[1] + a[2]) / 3.0],
                    0.0,
                    0.0,
                )
            }
            None => (
                [l.fog[0], l.fog[1], l.fog[2], l.fog_density],
                l.fog_falloff.max(0.0),
                l.fog_start,
            ),
        };
        FrameUniforms {
            view_proj: view_proj.v,
            cluster_proj: view_proj.v,
            inv_view_proj: view_proj.invert().v,
            camera: [c.x, c.y, c.z, l.exposure],
            light_dir: [d[0], d[1], d[2], l.intensity],
            light_color: [l.color[0], l.color[1], l.color[2], fog_falloff],
            fog,
            ambient: [l.ambient, l.reflections, fog_start, 0.0],
            sh: *sh,
            motion: [self.lag.clamp(0.0, 1.0), l.fog_height, 0.0, 0.0],
            reveal: match self.reveal {
                Some(r) if r.radius > 0.0 => {
                    let radius = match self.camera.projection {
                        Projection::Perspective { .. } | Projection::Fov { .. } => r.radius,
                        Projection::Orthographic { .. } => -r.radius,
                    };
                    [r.target.x, r.target.y, r.target.z, radius]
                }
                _ => [0.0; 4],
            },
            probes: self.probes.as_ref().map_or([[0.0; 4]; 4], |g| g.uniforms),
            water_waves: self.water.map_or([[0.0; 4]; 8], |w| w.waves_seen()),
            water: self.water.map_or([[0.0; 4]; 2], |w| {
                let a = w.absorption.map(|a| a.max(0.0));
                [
                    [a[0], a[1], a[2], w.level],
                    [
                        w.caustics.max(0.0),
                        1.0,
                        f32::from(u8::from(under.is_some())),
                        0.0,
                    ],
                ]
            }),
            wind: self.wind.uniforms(),
            ..FrameUniforms::default()
        }
    }

    /// The background the target clears to: premultiplied linear light.
    pub(crate) fn clear_color(&self) -> [f32; 4] {
        premultiplied(self.background)
    }
}

impl Camera {
    /// How large one pixel of a view `pixels` tall is at `depth` along the
    /// view, in world units.
    pub(crate) fn pixel_at(&self, depth: f32, pixels: u32) -> f32 {
        let span = match self.projection {
            Projection::Orthographic { height } => height,
            p => depth.max(0.0) * p.span().unwrap_or(0.0),
        };
        span / pixels.max(1) as f32
    }

    /// The camera's unit right, up and forward axes.
    pub(crate) fn basis(&self) -> (Vec3, Vec3, Vec3) {
        let unit = |v: Vec3, or: Vec3| if v.length() > 1e-6 { v.normalize() } else { or };
        let forward = unit(self.target - self.eye, vec3(0.0, 0.0, -1.0));
        let right = unit(forward.cross(self.up), vec3(1.0, 0.0, 0.0));
        (right, right.cross(forward), forward)
    }

    /// The camera whose frustum holds both its own and `other`'s, an eye
    /// beside it looking the same way, for views `aspect` wide per unit of
    /// height: the apex behind both where the outer sides meet, the sides
    /// theirs. What the two eyes cull, shadow and light by together. `None`
    /// for an orthographic camera.
    pub(crate) fn joint(&self, other: &Camera, aspect: f32) -> Option<Camera> {
        let [l0, r0, d0, u0] = self.projection.tangents(aspect)?;
        let [l1, r1, d1, u1] = other.projection.tangents(aspect)?;
        let (right, up, forward) = self.basis();
        let to = other.eye - self.eye;
        let (dx, dz) = (to.dot(right), to.dot(forward));
        // The left eye's left side `x = l·z` and the right eye's right side
        // `x = dx + r·(z − dz)`, met at the apex; eyes swapped, the other
        // way about.
        let (l, r, x0, z0) = if dx >= 0.0 {
            (l0, r1, 0.0, 0.0)
        } else {
            (l1, r0, dx, dz)
        };
        let (rx, rz) = if dx >= 0.0 { (dx, dz) } else { (0.0, 0.0) };
        let z = if r > l {
            ((rx - x0) - r * rz + l * z0) / (l - r)
        } else {
            0.0
        };
        let z = z.min(0.0);
        let x = x0 + l * (z - z0);
        let eye = self.eye + right * x + forward * z;
        let (down, top) = (d0.min(d1), u0.max(u1));
        Some(Camera {
            eye,
            target: eye + forward,
            up,
            projection: Projection::Fov {
                left: l.atan(),
                right: r.atan(),
                down: down.atan(),
                up: top.atan(),
            },
            near: self.near.min(other.near),
            far: self.far.max(other.far),
        })
    }
}

/// `color` as the scene programs read and write it: premultiplied linear
/// light.
fn premultiplied(color: LinearStraight) -> [f32; 4] {
    let a = color.a.clamp(0.0, 1.0);
    [color.r * a, color.g * a, color.b * a, a]
}

/// How far a blob shadow lies above the ground it is pushed at, so it
/// draws over it.
const BLOB_LIFT: f32 = 0.005;

/// How high a light's direction must stand over the horizon (its sine) to
/// cast a projected shadow ([`SceneFrame::push_projected_shadow`]) as it
/// is; lower, it casts as from this height.
pub const LOWEST_SUN: f32 = 0.15;

/// How thick a projected shadow is left, a share of its caster's height:
/// enough that its faces keep their facing.
const SHADOW_THICKNESS: f32 = 1e-3;

/// `instance`'s rows flattened along the light toward `toward` onto the
/// plane `y = ground` (lifted a touch so it draws over it); `None` for a
/// light below the horizon. The flattening leaves a sliver of the height,
/// so the faces toward the light face up.
/// How far a light from `toward` casts a point across for each metre it
/// stands above the ground, along `x` and `z`: as from the lowest sun
/// ([`LOWEST_SUN`]) for one nearer the horizon, its bearing kept; `None`
/// for none or one from below.
fn cast(toward: Vec3) -> Option<(f32, f32)> {
    if toward.length() < 1e-6 {
        return None;
    }
    let l = toward.normalize();
    if l.y <= 0.0 {
        return None;
    }
    let flat = (l.x * l.x + l.z * l.z).sqrt();
    let lowest = (1.0 - LOWEST_SUN * LOWEST_SUN).sqrt() / LOWEST_SUN;
    let k = if flat > lowest * l.y {
        lowest / flat
    } else {
        1.0 / l.y
    };
    Some((l.x * k, l.z * k))
}

fn projected(instance: &SceneInstance, toward: Vec3, ground: f32) -> Option<[[f32; 4]; 3]> {
    let (sx, sz) = cast(toward)?;
    // p' = (p.x - sx (p.y - g), g + lift + t (p.y - g), p.z - sz (p.y - g)).
    let shear = [
        [1.0, -sx, 0.0],
        [0.0, SHADOW_THICKNESS, 0.0],
        [0.0, -sz, 1.0],
    ];
    let shift = [
        sx * ground,
        ground * (1.0 - SHADOW_THICKNESS) + BLOB_LIFT,
        sz * ground,
    ];
    let r = &instance.rows;
    Some(core::array::from_fn(|i| {
        let mut row = [0.0; 4];
        for j in 0..4 {
            row[j] = (0..3).map(|k| shear[i][k] * r[k][j]).sum::<f32>();
        }
        row[3] += shift[i];
        row
    }))
}

/// The blob ([`SceneFrame::push_blob`]) under a caster `half` wide whose
/// lowest point is `height` above the ground: its radius and darkness,
/// widest and darkest touching the ground, gone at three times its width
/// up.
pub fn blob_under(half: f32, height: f32) -> (f32, f32) {
    let up = (height.max(0.0) / (6.0 * half.max(1e-4))).min(1.0);
    (half * (1.1 + 0.6 * up), 0.6 * (1.0 - up) * (1.0 - up))
}

/// An instance of a mesh at `position`, turned by `rotation` and scaled by
/// `scale` (for a built-in shape, its half extents), in `color`.
pub fn instance(
    position: Vec3,
    rotation: Quat,
    scale: Vec3,
    color: LinearStraight,
) -> SceneInstance {
    let r = rotation.to_mat4().v;
    let s = [scale.x, scale.y, scale.z];
    let p = [position.x, position.y, position.z];
    SceneInstance {
        rows: core::array::from_fn(|i| [r[i] * s[0], r[4 + i] * s[1], r[8 + i] * s[2], p[i]]),
        color: premultiplied(color),
        motion: [0.0; 4],
    }
}

/// An instance of a mesh placed by the affine `linear` then `translation`,
/// in `color`: `linear[r]` is row `r` of its 3×3 part.
pub fn affine(
    linear: &[[f32; 3]; 3],
    translation: [f32; 3],
    color: LinearStraight,
) -> SceneInstance {
    SceneInstance {
        rows: core::array::from_fn(|r| [linear[r][0], linear[r][1], linear[r][2], translation[r]]),
        color: premultiplied(color),
        motion: [0.0; 4],
    }
}

/// `view_proj` moved so the view fills the top-left `used` of a target
/// `allocated` pixels large: clip `[-1, 1]` maps onto those pixels only.
pub(crate) fn fit_view(view_proj: &Mat4, used: [u32; 2], allocated: [u32; 2]) -> Mat4 {
    let sx = used[0] as f32 / allocated[0] as f32;
    let sy = used[1] as f32 / allocated[1] as f32;
    let fit = Mat4 {
        v: [
            sx,
            0.0,
            0.0,
            0.0,
            0.0,
            sy,
            0.0,
            0.0,
            0.0,
            0.0,
            1.0,
            0.0,
            sx - 1.0,
            1.0 - sy,
            0.0,
            1.0,
        ],
    };
    fit.mul(view_proj)
}

/// `view_proj` moved by `jitter` pixels of a target `allocated` pixels
/// large, `y` down.
pub(crate) fn jitter_view(view_proj: &Mat4, jitter: [f32; 2], allocated: [u32; 2]) -> Mat4 {
    let mut shift = Mat4::IDENTITY;
    shift.v[12] = 2.0 * jitter[0] / allocated[0] as f32;
    shift.v[13] = -2.0 * jitter[1] / allocated[1] as f32;
    shift.mul(view_proj)
}

/// The six planes of a clip volume, each `[a, b, c, d]` with the inside
/// where `a x + b y + c z + d >= 0`, held a coefficient to a row so a box is
/// tested against all six at once. Two lanes past the six hold a plane every
/// point is inside.
#[derive(Debug, Clone, Copy)]
pub(crate) struct Frustum {
    /// `a`, `b`, `c`, `d` of each plane.
    planes: [[f32; Frustum::LANES]; 4],
    /// `|a|`, `|b|`, `|c|` of each plane.
    reach: [[f32; Frustum::LANES]; 3],
}

impl Frustum {
    const LANES: usize = 8;

    /// The planes bounding `view_proj`'s clip volume, `-w <= x, y <= w` and
    /// `0 <= z <= w`.
    pub(crate) fn of(view_proj: &Mat4) -> Frustum {
        let m = &view_proj.v;
        let row = |i: usize| [m[i], m[4 + i], m[8 + i], m[12 + i]];
        let (x, y, z, w) = (row(0), row(1), row(2), row(3));
        let add = |a: [f32; 4], b: [f32; 4]| core::array::from_fn(|i| a[i] + b[i]);
        let sub = |a: [f32; 4], b: [f32; 4]| core::array::from_fn(|i| a[i] - b[i]);
        let six: [[f32; 4]; 6] = [add(w, x), sub(w, x), add(w, y), sub(w, y), z, sub(w, z)];
        let mut planes = [[0.0; Self::LANES]; 4];
        let mut reach = [[0.0; Self::LANES]; 3];
        for lane in 0..Self::LANES {
            let p = six.get(lane).copied().unwrap_or([0.0, 0.0, 0.0, 1.0]);
            for k in 0..4 {
                planes[k][lane] = p[k];
            }
            for k in 0..3 {
                reach[k][lane] = p[k].abs();
            }
        }
        Frustum { planes, reach }
    }

    /// The six planes, each `[a, b, c, d]`.
    pub(crate) fn planes(&self) -> [[f32; 4]; 6] {
        core::array::from_fn(|i| core::array::from_fn(|k| self.planes[k][i]))
    }

    /// Whether the box centred at `centre` with half extents `half` reaches
    /// inside.
    #[inline]
    pub(crate) fn sees(&self, centre: [f32; 3], half: [f32; 3]) -> bool {
        let [a, b, c, d] = &self.planes;
        let [ra, rb, rc] = &self.reach;
        let mut inside = true;
        for i in 0..Self::LANES {
            let reach = ra[i] * half[0] + rb[i] * half[1] + rc[i] * half[2];
            inside &= a[i] * centre[0] + b[i] * centre[1] + c[i] * centre[2] + d[i] + reach >= 0.0;
        }
        inside
    }
}

/// A mesh's bounding box in its own space.
#[derive(Debug, Clone, Copy, PartialEq)]
pub(crate) struct Bounds {
    pub centre: [f32; 3],
    pub half: [f32; 3],
}

impl Bounds {
    pub(crate) const UNIT: Bounds = Bounds {
        centre: [0.0; 3],
        half: [1.0; 3],
    };

    /// The box around `positions`; an empty one at the origin for none.
    pub(crate) fn around(positions: impl Iterator<Item = [f32; 3]>) -> Bounds {
        let mut lo = [f32::MAX; 3];
        let mut hi = [f32::MIN; 3];
        let mut any = false;
        for p in positions {
            any = true;
            for i in 0..3 {
                lo[i] = lo[i].min(p[i]);
                hi[i] = hi[i].max(p[i]);
            }
        }
        if !any {
            return Bounds {
                centre: [0.0; 3],
                half: [0.0; 3],
            };
        }
        Bounds {
            centre: core::array::from_fn(|i| (lo[i] + hi[i]) * 0.5),
            half: core::array::from_fn(|i| (hi[i] - lo[i]) * 0.5),
        }
    }

    /// The world box of these bounds placed by `instance`.
    #[inline]
    pub(crate) fn placed(&self, instance: &SceneInstance) -> ([f32; 3], [f32; 3]) {
        let r = &instance.rows;
        // A box about its mesh's origin sits where the instance moves it.
        let centre = if self.centre == [0.0; 3] {
            [r[0][3], r[1][3], r[2][3]]
        } else {
            instance.place(self.centre)
        };
        let half = core::array::from_fn(|i| {
            r[i][0].abs() * self.half[0]
                + r[i][1].abs() * self.half[1]
                + r[i][2].abs() * self.half[2]
        });
        (centre, half)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn an_environment_drives_the_lighting_and_keeps_an_upward_face_as_bright() {
        // The default sky's environment exposes as the default lighting.
        let defaults = Lighting::default();
        let env = defaults.sky_environment();
        let lum = |c: [f32; 3]| 0.2126 * c[0] + 0.7152 * c[1] + 0.0722 * c[2];
        let sun = lum(defaults.color) * defaults.direction.normalize().y;
        let light = lum(env.irradiance([0.0, 1.0, 0.0])) + sun;
        assert!((light - DEFAULT_LIGHT).abs() < 0.002, "{light}");
        // A sky a thousand times as bright, its sun taken out: lit by it,
        // exposed down as far, fogged in its horizon's color.
        let (w, h) = (256usize, 128usize);
        let toward = vec3(-0.5, 0.7, 0.3).normalize();
        let mut map = vec![[300.0, 360.0, 450.0]; w * h];
        for y in 0..h {
            for x in 0..w {
                let (u, v) = ((x as f32 + 0.5) / w as f32, (y as f32 + 0.5) / h as f32);
                let (phi, theta) = (
                    (u - 0.5) * 2.0 * core::f32::consts::PI,
                    v * core::f32::consts::PI,
                );
                let d = vec3(
                    phi.sin() * theta.sin(),
                    theta.cos(),
                    -phi.cos() * theta.sin(),
                );
                if d.dot(toward) > 0.9995 {
                    map[y * w + x] = [4.0e6, 3.8e6, 3.4e6];
                }
            }
        }
        let env = Environment::from_equirect_sunlit(w as u32, h as u32, &map);
        let lit = Lighting::from_environment(&env);
        assert!(lit.direction.dot(toward) > 0.999, "{:?}", lit.direction);
        assert!(lit.intensity > 100.0 && lit.color[0] == 1.0 && lit.color[2] < 0.95);
        let up =
            lum(env.irradiance([0.0, 1.0, 0.0])) + lit.intensity * lum(lit.color) * lit.direction.y;
        assert!((up * lit.exposure - DEFAULT_LIGHT).abs() < 0.01);
        let fog = lit.fog.map(|c| c / lit.exposure);
        assert!((fog[0] - 300.0).abs() < 10.0 && fog[2] > fog[0], "{fog:?}");
        // With no sun, no direct light.
        let overcast =
            Lighting::from_environment(&Environment::from_equirect(16, 8, &[[2.0; 3]; 128]));
        assert_eq!(overcast.intensity, 0.0);
        assert!((overcast.exposure * 2.0 - DEFAULT_LIGHT).abs() < 0.05);
    }

    fn cam(eye: Vec3) -> Camera {
        Camera {
            eye,
            target: Vec3::ZERO,
            ..Camera::default()
        }
    }

    #[test]
    fn the_frustum_keeps_what_the_camera_sees() {
        let f = Frustum::of(&cam(vec3(0.0, 0.0, 10.0)).view_proj(1.0));
        assert!(f.sees([0.0; 3], [1.0; 3]), "in front");
        assert!(!f.sees([0.0, 0.0, 20.0], [1.0; 3]), "behind the camera");
        assert!(!f.sees([40.0, 0.0, 0.0], [1.0; 3]), "far to the side");
        assert!(
            f.sees([0.0, 0.0, -1.0e5], [1.0; 3]),
            "an infinite far plane"
        );
        // A box straddling the side plane is kept.
        let edge = 10.0 * (25f32.to_radians()).tan();
        assert!(f.sees([edge + 0.5, 0.0, 0.0], [1.0; 3]));
    }

    #[test]
    fn a_placed_box_bounds_its_turned_extent() {
        let i = instance(
            vec3(1.0, 2.0, 3.0),
            Quat::from_axis_angle(vec3(0.0, 1.0, 0.0), core::f32::consts::FRAC_PI_4),
            vec3(2.0, 1.0, 2.0),
            LinearStraight::new(1.0, 1.0, 1.0, 1.0),
        );
        let (centre, half) = Bounds::UNIT.placed(&i);
        assert_eq!(centre, [1.0, 2.0, 3.0]);
        let diagonal = 2.0 * 2f32.sqrt();
        assert!((half[0] - diagonal).abs() < 1e-5 && (half[1] - 1.0).abs() < 1e-5);
    }

    #[test]
    fn a_fitted_view_maps_onto_the_used_pixels() {
        let vp = Mat4::IDENTITY;
        let m = fit_view(&vp, [100, 50], [128, 64]);
        let px = |x: f32, y: f32| {
            let c = m.transform_vec4(viso_math::vec4(x, y, 0.5, 1.0));
            [(c.x + 1.0) * 0.5 * 128.0, (1.0 - c.y) * 0.5 * 64.0]
        };
        assert_eq!(px(-1.0, 1.0), [0.0, 0.0]);
        let corner = px(1.0, -1.0);
        assert!((corner[0] - 100.0).abs() < 1e-4 && (corner[1] - 50.0).abs() < 1e-4);
    }

    #[test]
    fn refilling_a_frame_reuses_its_batches() {
        let mut frame = SceneFrame::new();
        let one = instance(
            Vec3::ZERO,
            Quat::IDENTITY,
            vec3(1.0, 1.0, 1.0),
            LinearStraight::new(1.0, 0.0, 0.0, 1.0),
        );
        frame.push(Shape::Sphere, one);
        frame.push(Shape::Cube, one);
        frame.push(Shape::Sphere, one);
        frame.push_unlit(Shape::Sphere, one);
        let order: Vec<_> = frame.batches().map(|(t, m, b)| (t, m, b.len())).collect();
        assert_eq!(
            order,
            [
                (MaterialId::LIT, MeshId::from(Shape::Sphere), 2),
                (MaterialId::LIT, MeshId::from(Shape::Cube), 1),
                (MaterialId::UNLIT, MeshId::from(Shape::Sphere), 1),
            ]
        );
        frame.clear_instances();
        assert_eq!(frame.instance_count(), 0);
        frame.push(Shape::Cube, one);
        assert_eq!(frame.batches().count(), 1);
        assert_eq!(frame.batches.batches.len(), 3, "the storage is kept");
    }

    #[test]
    fn pushing_all_at_once_is_pushing_each() {
        let at = |x: f32| {
            let color = LinearStraight::new(1.0, 0.0, 0.0, 1.0);
            instance(
                vec3(x, 0.0, 0.0),
                Quat::IDENTITY,
                vec3(1.0, 1.0, 1.0),
                color,
            )
        };
        let (cubes, spheres) = ([at(1.0), at(2.0), at(3.0)], [at(4.0), at(5.0)]);
        let mut each = SceneFrame::new();
        let mut all = SceneFrame::new();
        each.push(Shape::Sphere, at(0.0));
        all.push(Shape::Sphere, at(0.0));
        for i in &cubes {
            each.push(Shape::Cube, *i);
        }
        for i in &spheres {
            each.push(Shape::Sphere, *i);
        }
        all.push_all(Shape::Cube, MaterialId::LIT, &cubes);
        all.push_all(Shape::Sphere, MaterialId::LIT, &spheres);
        all.push_all(Shape::Cone, MaterialId::LIT, &[]);
        assert!(all.batches().eq(each.batches()));
    }
}
