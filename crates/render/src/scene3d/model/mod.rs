//! Models: glTF 2.0 assets decoded to what the scene lane draws.
//!
//! [`ModelAsset::decode`] reads a `.glb`, or a `.gltf` whose buffers and
//! images are embedded or fetched through a resolver, into:
//!
//! - its meshes, each a list of [`ModelPrimitive`]s: indexed triangles with
//!   positions, normals (flat ones generated when the file has none), two
//!   texture coordinate sets, tangents, vertex colors, and the joints and
//!   weights of a skinned one;
//! - its metallic-roughness [`ModelMaterial`]s and the textures and images
//!   they sample, the images decoded to straight RGBA8;
//! - its [`ModelRig`]: the node hierarchy of its default scene, its skins and
//!   its animations. The rig is small and shared; a model resident in a
//!   renderer keeps it after the geometry and images are uploaded and let go
//!   of;
//! - its `KHR_lights_punctual` [`ModelLight`]s, each at a node;
//! - its primitives' `MSFT_lod` levels, merged into each primitive as
//!   [`ModelLod`]s over its vertices, their nodes and meshes let go of.
//!
//! [`ModelAsset::to_glb`] writes one back out, as the decoder reads it.
//!
//! The rig, its [`Pose`]s and their sampling are `viso-rig`'s, re-exported
//! here.
//!
//! Everything read is checked: an accessor reading past its view, an index
//! past its vertices, a node in a cycle, or a URI that leaves the asset's
//! directory makes the asset fail to decode rather than read out of bounds.
//!
//! An app decodes model assets through [`ModelAsset::decode_linked`], which
//! only decodes once something that draws models called [`ModelAsset::link`]:
//! an app drawing none links no glTF decoder, and no image decoder for it.

pub(crate) mod geometry;
mod gltf;
mod stand_in;
mod write;

use std::sync::{Arc, OnceLock};

use viso_math::{Mat4, Vec3, vec3};

pub use gltf::ModelError;
pub use viso_image::mips::ImageKind;
pub use viso_rig::{
    Channel, ChannelPath, Interpolation, ModelAnimation, ModelNode, ModelRig, ModelSkin, NodeMorph,
    Pose, Trs, ik,
};

/// How a model decodes, set by [`ModelAsset::link`].
type Decode = fn(&[u8], &mut dyn FnMut(&str) -> Option<Vec<u8>>) -> Result<ModelAsset, ModelError>;

/// The decoder, once something draws models.
static DECODE: OnceLock<Decode> = OnceLock::new();

/// How a model's stand-in is made, set by [`ModelAsset::link`].
type StandIn = fn(&ModelAsset, f32) -> Option<crate::scene3d::SceneMesh>;

/// What makes stand-ins, once something draws models.
static STAND_IN: OnceLock<StandIn> = OnceLock::new();

/// A decoded glTF asset: its geometry, materials, images, rig and lights.
#[derive(Debug, Clone, PartialEq)]
pub struct ModelAsset {
    pub rig: Arc<ModelRig>,
    pub meshes: Vec<ModelMesh>,
    pub materials: Vec<ModelMaterial>,
    pub textures: Vec<ModelTexture>,
    pub images: Vec<ModelImage>,
    pub lights: Vec<ModelLight>,
    /// Its [`stand_in`](ModelAsset::stand_in), where whoever decoded it
    /// made one: the facade's decoder does, off the frame's thread, and a
    /// window keeps it once the rest is uploaded and let go of.
    pub far: Option<Arc<crate::scene3d::SceneMesh>>,
}

/// A `KHR_lights_punctual` light at a node of the model: at the node's
/// origin, pointing along its `-z`.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct ModelLight {
    pub node: u32,
    pub kind: ModelLightKind,
    /// Linear.
    pub color: [f32; 3],
    /// In candela for a point or a spot light, in lux for a directional
    /// one.
    pub intensity: f32,
    /// How far it reaches; `None` for no bound.
    pub range: Option<f32>,
}

/// What kind of light a [`ModelLight`] is.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum ModelLightKind {
    Directional,
    Point,
    /// Its cone's inner and outer half angles, in radians.
    Spot {
        inner: f32,
        outer: f32,
    },
}

impl ModelLight {
    /// It as a scene light placed by `world`, its node's transform in the
    /// world, its intensity times `scale` (a scene's lights are relative to
    /// its sun's intensity, not in candela); `None` for a directional
    /// light, which a scene lights by its sun. A light of no bound reaches
    /// where it lights a surface it faces at a 256th of the sun.
    pub fn light(&self, world: &Mat4, scale: f32) -> Option<crate::scene3d::Light> {
        let intensity = self.intensity * scale;
        let range = self
            .range
            .unwrap_or_else(|| (intensity.max(0.0) * 256.0).sqrt())
            .max(1e-3);
        let at = world.transform_point(Vec3::ZERO);
        let light = crate::scene3d::Light::point(at, self.color, intensity, range);
        match self.kind {
            ModelLightKind::Directional => None,
            ModelLightKind::Point => Some(light),
            ModelLightKind::Spot { inner, outer } => {
                let ahead = world.transform_point(vec3(0.0, 0.0, -1.0)) - at;
                Some(light.spot(ahead, inner, outer))
            }
        }
    }
}

impl ModelAsset {
    /// The model in `bytes`, a `.glb` or a `.gltf`. A buffer or image the
    /// file names by a relative URI is read by `resolve`, given the URI
    /// decoded; data URIs and the binary chunk need none.
    ///
    /// # Errors
    ///
    /// Bytes that are not glTF 2.0, a required extension it does not
    /// support, or anything out of bounds or inconsistent.
    pub fn decode(
        bytes: &[u8],
        resolve: &mut dyn FnMut(&str) -> Option<Vec<u8>>,
    ) -> Result<ModelAsset, ModelError> {
        gltf::decode(bytes, resolve)
    }

    /// The model in `bytes`, which needs nothing beyond itself: a `.glb`, or
    /// a `.gltf` with its buffers and images in data URIs.
    ///
    /// # Errors
    ///
    /// As [`decode`](Self::decode), and a URI that is not a data URI.
    pub fn decode_embedded(bytes: &[u8]) -> Result<ModelAsset, ModelError> {
        gltf::decode(bytes, &mut |_| None)
    }

    /// The rig of the model in `bytes`, which needs nothing beyond itself,
    /// without decoding its images: the nodes, skins and clips a simulation
    /// plays and tests hits against, the same as [`decode`](Self::decode)'s.
    ///
    /// # Errors
    ///
    /// As [`decode_embedded`](Self::decode_embedded).
    pub fn decode_rig(bytes: &[u8]) -> Result<ModelRig, ModelError> {
        gltf::decode_rig(bytes)
    }

    /// Links the decoder [`decode_linked`](Self::decode_linked) uses. Called
    /// by what draws models, so only an app that can draw one links it.
    pub fn link() {
        DECODE.get_or_init(|| Self::decode);
        STAND_IN.get_or_init(|| Self::stand_in);
    }

    /// As [`decode`](Self::decode), once [`link`](Self::link)ed; `None`
    /// before, when nothing in the app draws a model.
    pub fn decode_linked(
        bytes: &[u8],
        resolve: &mut dyn FnMut(&str) -> Option<Vec<u8>>,
    ) -> Option<Result<ModelAsset, ModelError>> {
        DECODE.get().map(|decode| decode(bytes, resolve))
    }

    /// As [`stand_in`](Self::stand_in), once [`link`](Self::link)ed;
    /// `None` before.
    pub fn stand_in_linked(&self, detail: f32) -> Option<crate::scene3d::SceneMesh> {
        STAND_IN.get().and_then(|stand_in| stand_in(self, detail))
    }

    /// About the bytes it holds.
    pub fn bytes(&self) -> u64 {
        let mut n = 0u64;
        for mesh in &self.meshes {
            for p in &mesh.primitives {
                n += p.bytes();
            }
        }
        for image in &self.images {
            n += image.rgba.len() as u64;
            n += image.mips.iter().map(|m| m.len() as u64).sum::<u64>();
            if let Some(e) = &image.encoded {
                n += e.levels.iter().map(|l| l.len() as u64).sum::<u64>();
            }
        }
        n + self.rig.bytes()
    }
}

/// A glTF mesh: the primitives drawn together at a node.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct ModelMesh {
    pub name: String,
    pub primitives: Vec<ModelPrimitive>,
}

/// One primitive of a mesh: indexed, counter-clockwise triangles of one
/// material. Every attribute list is as long as `positions`, or empty when
/// the primitive has no such attribute.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct ModelPrimitive {
    pub positions: Vec<[f32; 3]>,
    /// Unit normals; always present (generated flat when the file has none).
    pub normals: Vec<[f32; 3]>,
    /// The first texture coordinate set, `TEXCOORD_0`.
    pub uvs: Vec<[f32; 2]>,
    /// The second, `TEXCOORD_1`: what a map whose [`TextureRef::uv_set`] is
    /// 1 reads.
    pub uvs1: Vec<[f32; 2]>,
    /// Unit tangents along `+u` with the bitangent's sign in `w`.
    pub tangents: Vec<[f32; 4]>,
    /// Linear RGBA vertex colors, `COLOR_0`.
    pub colors: Vec<[f32; 4]>,
    /// The four joints each vertex follows, as indices into its skin's
    /// joints.
    pub joints: Vec<[u16; 4]>,
    /// How much each joint moves the vertex, summing to one.
    pub weights: Vec<[f32; 4]>,
    pub indices: Vec<u32>,
    /// Its material, by index; `None` for the glTF default material.
    pub material: Option<u32>,
    /// Its bounding box in its mesh's space: `(min, max)`.
    pub bounds: ([f32; 3], [f32; 3]),
    /// Its morph targets: what each moves its vertices by at weight one,
    /// the node's weights mixing them ([`Pose::weights_of`]).
    pub targets: Vec<MorphTarget>,
    /// Its simpler levels, finest first (`MSFT_lod`'s): triangles over its
    /// own vertices, drawn where an instance is small enough on screen.
    pub lods: Vec<ModelLod>,
}

/// A simpler level of a primitive: its triangles, indices into the
/// primitive's vertices, and how far the primitive's points lie from them
/// at most, in its mesh's units.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct ModelLod {
    pub indices: Vec<u32>,
    pub error: f32,
}

/// A morph target: each vertex's offset, as long as the primitive's
/// positions, and its normal's (empty when the target leaves the normals).
#[derive(Debug, Clone, PartialEq, Default)]
pub struct MorphTarget {
    pub positions: Vec<[f32; 3]>,
    pub normals: Vec<[f32; 3]>,
}

impl ModelPrimitive {
    /// Whether joints move it.
    pub fn skinned(&self) -> bool {
        !self.joints.is_empty() && self.weights.len() == self.joints.len()
    }

    fn bytes(&self) -> u64 {
        (self.positions.len() * 12
            + self.normals.len() * 12
            + self.uvs.len() * 8
            + self.uvs1.len() * 8
            + self.tangents.len() * 16
            + self.colors.len() * 16
            + self.joints.len() * 8
            + self.weights.len() * 16
            + self.indices.len() * 4
            + self.lods.iter().map(|l| l.indices.len() * 4).sum::<usize>()
            + self
                .targets
                .iter()
                .map(|t| (t.positions.len() + t.normals.len()) * 12)
                .sum::<usize>()) as u64
    }
}

/// How a material's alpha covers what is behind it.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum AlphaMode {
    /// Fully opaque; alpha is ignored.
    Opaque,
    /// Opaque where alpha reaches the cutoff, absent elsewhere.
    Mask(f32),
    /// Blended over what is behind it.
    Blend,
}

/// A texture a material samples, and which texture coordinate set it reads.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct TextureRef {
    /// Into [`ModelAsset::textures`].
    pub texture: u32,
    /// `TEXCOORD_0` or `TEXCOORD_1`; a later set reads the first.
    pub uv_set: u32,
}

/// A glTF metallic-roughness material. Colors are linear.
#[derive(Debug, Clone, PartialEq)]
pub struct ModelMaterial {
    pub name: String,
    /// Linear RGBA, straight alpha.
    pub base_color: [f32; 4],
    /// sRGB RGBA; multiplies `base_color`.
    pub base_color_texture: Option<TextureRef>,
    pub metallic: f32,
    pub roughness: f32,
    /// Roughness in green, metalness in blue, multiplying the factors.
    pub metallic_roughness_texture: Option<TextureRef>,
    /// A tangent-space normal map.
    pub normal_texture: Option<TextureRef>,
    pub normal_scale: f32,
    /// Ambient occlusion in red.
    pub occlusion_texture: Option<TextureRef>,
    pub occlusion_strength: f32,
    /// Linear RGB light it emits, its strength folded in.
    pub emissive: [f32; 3],
    /// sRGB RGB; multiplies `emissive`.
    pub emissive_texture: Option<TextureRef>,
    pub alpha: AlphaMode,
    /// Its back faces are drawn too, lit by the flipped normal.
    pub double_sided: bool,
    /// `KHR_materials_unlit`: its base color as is.
    pub unlit: bool,
    /// `KHR_materials_specular`'s factor: how much of a dielectric's
    /// specular reflection it keeps, 1 all of it.
    pub specular: f32,
    /// `KHR_materials_clearcoat`'s factors: how much clear coat lies over
    /// it, and the coat's roughness.
    pub clearcoat: f32,
    pub clearcoat_roughness: f32,
    /// `KHR_materials_sheen`'s factors: the sheen's color, linear RGB
    /// (`[0.0; 3]` none), and its roughness.
    pub sheen: [f32; 3],
    pub sheen_roughness: f32,
    /// `KHR_materials_transmission`'s factor, `KHR_materials_ior`'s index
    /// and `KHR_materials_volume`'s thickness: glass where it transmits.
    pub transmission: f32,
    pub ior: f32,
    pub thickness: f32,
}

impl Default for ModelMaterial {
    /// The glTF default material: white, fully metallic, fully rough.
    fn default() -> ModelMaterial {
        ModelMaterial {
            name: String::new(),
            base_color: [1.0; 4],
            base_color_texture: None,
            metallic: 1.0,
            roughness: 1.0,
            metallic_roughness_texture: None,
            normal_texture: None,
            normal_scale: 1.0,
            occlusion_texture: None,
            occlusion_strength: 1.0,
            emissive: [0.0; 3],
            emissive_texture: None,
            alpha: AlphaMode::Opaque,
            double_sided: false,
            unlit: false,
            specular: 1.0,
            clearcoat: 0.0,
            clearcoat_roughness: 0.0,
            sheen: [0.0; 3],
            sheen_roughness: 0.0,
            transmission: 0.0,
            ior: 1.5,
            thickness: 0.0,
        }
    }
}

/// How a texture's coordinates wrap outside `[0, 1]`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum Wrap {
    #[default]
    Repeat,
    Clamp,
    Mirror,
}

/// A texture: an image and how it is sampled.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ModelTexture {
    /// Into [`ModelAsset::images`]; `None` when its image did not decode.
    pub image: Option<u32>,
    pub wrap: Wrap,
    /// Sampled at its nearest texel when magnified, rather than filtered.
    pub nearest: bool,
}

/// An image, decoded: straight-alpha RGBA8, rows top first, with the mip
/// chain below it built for what its materials sample it as.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ModelImage {
    pub width: u32,
    pub height: u32,
    pub rgba: Vec<u8>,
    /// What its texels hold: color when a material samples it as base color
    /// or emission, a normal map, or data.
    pub kind: ImageKind,
    /// The levels below `rgba`, each half the previous, down to 1×1.
    pub mips: Vec<Vec<u8>>,
    /// The image as a build converted it, its chain encoded in a block
    /// format the target samples; `rgba` and `mips` are then empty.
    pub encoded: Option<EncodedImage>,
}

/// An image a build converted: `width × height` (the image's size, whole
/// blocks) in `format`, its linear variant, each level encoded, largest
/// first.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct EncodedImage {
    pub format: viso_gpu::TextureFormat,
    pub levels: Vec<Vec<u8>>,
}

impl ModelImage {
    /// A `width × height` image of `kind` with its mip chain built: what a
    /// texture seen from afar or at a slant needs to sample smoothly.
    pub fn mipped(width: u32, height: u32, rgba: Vec<u8>, kind: ImageKind) -> ModelImage {
        let mips = viso_image::mips::chain(&rgba, width, height, kind);
        ModelImage {
            width,
            height,
            rgba,
            kind,
            mips,
            encoded: None,
        }
    }
}

#[cfg(test)]
mod tests;
