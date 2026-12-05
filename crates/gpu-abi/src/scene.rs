//! The interface of the 3D scene built-in ([`BuiltinShader::Scene`]):
//! the vertex, instance and uniform layouts the renderer writes, every backend's
//! scene program reads, and the CPU raster reproduces.
//!
//! A scene draw is a [`Geometry::InstancedMesh`]: vertex `i` of the mesh is
//! `vertices[i]` and instance `j` is `instances[j]`, both read by index in the
//! vertex stage; the uniform block is a uniform buffer the draw's bind group
//! holds. Positions are in a right-handed world, `y` up. The camera projects
//! with reversed Z (near at depth 1, far at 0), so the depth attachment clears
//! to `0.0` and a nearer fragment passes `Greater`.
//!
//! [`BuiltinShader::Scene`]: crate::BuiltinShader::Scene
//! [`Geometry::InstancedMesh`]: https://docs.rs/viso-gpu

use crate::instance::{AttrFormat, InstanceSchema, SchemaAttr};

/// How many uniform buffers a scene draw's bind group holds: the frame's
/// block, the material's and the skin's joint palette, in that order.
pub const UNIFORM_SLOTS: usize = 3;

/// How many joints a skinned mesh's palette holds at most: uniform slot 2
/// of a skinned program's draw, three rows of a joint's affine each,
/// `[m00 m01 m02 tx]`, `MAX_JOINTS * 48` bytes.
pub const MAX_JOINTS: usize = 256;

/// How many textures a scene draw's bind group holds, after its uniform
/// buffers: the material's base color, metallic-roughness, normal, occlusion
/// and emission maps, then the environment, the shadow atlas, the ambient
/// occlusion, the light map and the screen's reflections, in that order. A
/// pass over the scene's own images binds them in the slots its program
/// names.
pub const TEXTURE_SLOTS: usize = 10;

/// The texture slot of the screen's reflections ([`shade_ssr`]).
pub const REFLECT_SLOT: usize = 9;

/// How many samplers a scene draw's bind group holds, after its textures:
/// the material's, a linear clamp-to-edge and a nearest clamp-to-edge one.
pub const SAMPLER_SLOTS: usize = 3;

/// The texture slot of the light map ([`LIGHT_MAP_WIDTH`]).
pub const LIGHT_MAP_SLOT: usize = 8;

/// The sampler slot each texture slot is sampled through. A backend whose
/// texture unit carries its sampler state (GLES) binds this one with each
/// texture; the programs sample no texture through another.
pub const TEXTURE_SAMPLERS: [u8; TEXTURE_SLOTS] = [0, 0, 0, 0, 0, 1, 2, 1, 2, 1];

/// The bindings of the scene slots in the one descriptor set of a native
/// (Vulkan) device, beside the 2D programs' `tex` (0), `dst_tex` (1),
/// sampler (2) and uniform buffer (3), which slot 0 of each kind reuses.
pub const NATIVE_TEXTURE_BINDINGS: [u32; TEXTURE_SLOTS] = [0, 1, 4, 5, 6, 7, 8, 9, 14, 15];
pub const NATIVE_SAMPLER_BINDINGS: [u32; SAMPLER_SLOTS] = [2, 10, 11];
pub const NATIVE_UNIFORM_BINDINGS: [u32; UNIFORM_SLOTS] = [3, 12, 13];

/// A program of the scene lane. Every one is drawn as a
/// [`Geometry::InstancedMesh`] whose vertices are the program's
/// [`vertex_schema`](Self::vertex_schema) and whose instances are
/// [`SceneInstance`]s, with a bind group of [`UNIFORM_SLOTS`] uniform
/// buffers, [`TEXTURE_SLOTS`] textures and [`SAMPLER_SLOTS`] samplers in that
/// order; a pipeline names its program in the low byte of its `variant`.
///
/// [`Geometry::InstancedMesh`]: https://docs.rs/viso-gpu
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
#[repr(u8)]
pub enum SceneProgram {
    /// A mesh in its material: metallic-roughness shading lit by the
    /// directional light and the environment, or unlit, or a sprite's soft
    /// disc; tone mapped and fogged.
    Mesh = 0,
    /// A mesh's distance from the light, packed by [`pack_depth`] into an
    /// RGBA8 target: the shadow caster pass. A masked material discards
    /// what its mask cuts away; the frame's `view_proj` maps the world into
    /// the cascade's tile of the shadow atlas, with reversed depth.
    Depth = 1,
    /// [`Mesh`](Self::Mesh), its vertices [`SkinnedVertex`]es moved by
    /// their joints first ([`skin_vertex`]). Its joints may mirror some
    /// triangles and not others, so it discards a one-sided material's
    /// fragments that [`faces_away`] itself; a pipeline may cull too.
    SkinnedMesh = 2,
    /// [`Depth`](Self::Depth) of a skinned mesh.
    SkinnedDepth = 3,
    /// The sky where no mesh is drawn: a triangle over the whole target,
    /// its vertices' positions in clip space at the far plane, whose
    /// fragments see [`sky_radiance`] along their view ray, exposed and tone
    /// mapped as a mesh is. Uniform slot 1 holds the [`SkyUniforms`].
    Sky = 4,
    /// The ambient occlusion of every pixel of a view, a triangle over the
    /// target ([`shade_ao`]): taps of a hemisphere about the surface the
    /// view's depth (texture slot 6, [`pack_depth`]ed `1 - z`) holds there,
    /// each occluded by what stands in front of it; its far taps read the
    /// coarser levels [`AoDepthDown`](Self::AoDepthDown) makes, in slots 1
    /// to 3 ([`AO_LEVEL_SLOTS`]). Uniform slot 1 holds the [`AoUniforms`].
    Ao = 5,
    /// One axis of the depth-aware blur of [`Ao`](Self::Ao)'s output
    /// (texture slot 6), [`shade_ao_blur`].
    AoBlur = 6,
    /// [`Mesh`](Self::Mesh) of a mesh whose vertices each carry a
    /// [`VertexExtra`]: a second texture coordinate set and a color.
    ExtraMesh = 7,
    /// [`Depth`](Self::Depth) of a mesh whose vertices carry
    /// [`VertexExtra`]s.
    ExtraDepth = 8,
    /// [`SkinnedMesh`](Self::SkinnedMesh) of a skinned mesh whose vertices
    /// carry [`VertexExtra`]s.
    ExtraSkinnedMesh = 9,
    /// [`SkinnedDepth`](Self::SkinnedDepth) of a skinned mesh whose
    /// vertices carry [`VertexExtra`]s.
    ExtraSkinnedDepth = 10,
    /// A bloom downsample ([`shade_bloom_down`]): thirteen taps of the level
    /// above (texture slot 7) into a target half its size, the first from
    /// the picture keeping only what is brighter than the threshold.
    /// Uniform slot 1 holds the [`PostUniforms`].
    BloomDown = 11,
    /// A bloom upsample ([`shade_bloom_up`]): a tent of the level below
    /// (slot 7) averaged with this level's downsample (slot 5).
    BloomUp = 12,
    /// The scene's last pass ([`shade_post`]): its picture (slot 7)
    /// anti-aliased by FXAA when asked, the bloom (slot 5) added.
    Post = 13,
    /// The temporal resolve ([`shade_taa`]): the jittered picture (slot 7)
    /// blended into the history (slot 5), reprojected by the view's depth
    /// (slot 6, [`pack_depth`]ed `1 - z`) and held to the picture's
    /// neighbourhood; where the motion target (slot 4, through the nearest
    /// sampler in sampler slot 0) holds how far the surface moved, read at
    /// the nearest depth about the pixel, the history is looked up that far
    /// back instead. Uniform slot 1 holds the [`TaaUniforms`].
    Taa = 14,
    /// A view's motion vectors, which its temporal resolve reads
    /// ([`shade_motion`]): the instances that moved (`motion.xyz` nonzero;
    /// the others draw nothing), their vertices placed by
    /// [`Depth`](Self::Depth)'s vertex stage, each fragment kept only where
    /// it is the surface the view's depth (texture slot 6, [`pack_depth`]ed
    /// `1 - z`) holds, writing how far that surface moved on the target
    /// since the fill before. Uniform slot 1 holds the [`MotionUniforms`].
    Motion = 15,
    /// [`Motion`](Self::Motion) of a skinned mesh, posed as
    /// [`SkinnedDepth`](Self::SkinnedDepth) poses it. It moves by its
    /// instance's `motion` alone: how its joints moved is not drawn.
    SkinnedMotion = 16,
    /// [`Motion`](Self::Motion) of a mesh whose vertices carry
    /// [`VertexExtra`]s.
    ExtraMotion = 17,
    /// [`SkinnedMotion`](Self::SkinnedMotion) of a skinned mesh whose
    /// vertices carry [`VertexExtra`]s.
    ExtraSkinnedMotion = 18,
    /// The light bounced once onto every pixel of a view
    /// ([`shade_gi`]), a triangle over the occlusion target: taps about the
    /// surface the view's depth (texture slot 6) holds, each looked up in
    /// the fill before's picture (slot 0). Uniform slot 1 holds the
    /// [`AoUniforms`].
    Gi = 19,
    /// [`Mesh`](Self::Mesh) of an opaque metallic-roughness material that
    /// binds no map, under the directional light and the sky alone: no
    /// shadows, no point or spot lights, no occlusion or bounce light, no
    /// reflections, no fog, every instance whole and its tint opaque. It
    /// makes the picture [`shade_mesh`] makes of such a draw, from a
    /// fragment holding only the paths it takes there, so fewer registers
    /// and no discard keep the GPU's hidden-surface removal on.
    LitMesh = 20,
    /// The picture's brightness, metered for its exposure: one texel, the
    /// centre-weighted mean log2 luminance of 64 taps of the picture
    /// (slot 7), eased from the last fill's (slot 5) by a fraction
    /// ([`shade_meter`]). Uniform slot 1 holds the [`PostUniforms`].
    Meter = 21,
    /// The depth of field's last pass ([`shade_dof`]): the picture (slot
    /// 7) where it is sharp, its blur (slot 5, half its size) where the
    /// view's depth (slot 6, [`pack_depth`]ed `1 - z`) puts it out of focus
    /// or a blurred surface in front spreads over it; the blur's texels
    /// weighed by how near their blur in the downsample (slot 4, through
    /// a linear sampler in sampler slot 0) is the pixel's. Uniform slot 1 holds the
    /// [`DofUniforms`].
    Dof = 22,
    /// The depth of field's downsample ([`shade_dof_down`]): the picture
    /// (slot 7) at half its size, each texel's alpha its signed blur by
    /// the nearest of the view's depths (slot 6) under it.
    DofDown = 23,
    /// The depth of field's blur ([`shade_dof_gather`]): a disc of the
    /// downsample (slot 7) gathered about each texel, each tap kept as far
    /// as its own blur reaches; alpha how much of it a blurred surface in
    /// front covers.
    DofGather = 24,
    /// Outlines off the view's depth ([`shade_outline`]): the picture
    /// (slot 7) drawn over in a color where the depth (slot 6,
    /// [`pack_depth`]ed `1 - z`) steps away behind the pixel's surface or
    /// creases. Uniform slot 1 holds the [`OutlineUniforms`].
    Outline = 25,
    /// The motion blur's streaks ([`shade_motion_streak`]): each pixel's
    /// streak, by the motion target (slot 4) or the view's depth (slot 6)
    /// reprojected, and that depth. Uniform slot 1 holds the
    /// [`MotionBlurUniforms`].
    MotionStreak = 26,
    /// The motion blur's tiles ([`shade_motion_tile`]): each texel the
    /// longest streak (slot 6) of a tile of the picture's pixels.
    MotionTile = 27,
    /// The motion blur's neighbourhoods ([`shade_motion_near`]): each
    /// tile's longest streak of itself and the eight about it (slot 7).
    MotionNear = 28,
    /// The motion blur ([`shade_motion_blur`]): the picture (slot 7)
    /// gathered along its tile's neighbourhood's streak (slot 5), each tap
    /// weighed by which of it and the pixel is in front and how far each
    /// one's own streak (slot 6) reaches.
    MotionBlur = 29,
    /// The sun's light the fog scatters toward the eye, marched at half the
    /// picture's size ([`shade_shaft_march`]): along each texel's ray to the
    /// view's depth (slot 6, [`pack_depth`]ed `1 - z`), each step lit where
    /// the shadow atlas (slot 0, its cascades as the frame's block places
    /// them) holds it in the light. Through froxels, each texel of their
    /// atlas instead the light one slice of its cell's ray scatters toward
    /// the eye and what its volumes let through. Uniform slot 1 holds the
    /// [`ShaftUniforms`].
    ShaftMarch = 30,
    /// The light shafts over the picture ([`shade_shafts`]): the picture
    /// (slot 7) and the march (slot 5) brought up to its size, each of the
    /// four nearest texels weighed by how near the depth it marched to is
    /// the pixel's; or the froxels' sum where the view's depth ends the
    /// pixel's ray.
    Shafts = 31,
    /// The screen's reflections ([`shade_ssr`]), at the ambient
    /// occlusion's size: each texel's mirror ray marched through the view's
    /// depth (slot 6, [`pack_depth`]ed `1 - z`), the surface it meets
    /// looked up where the fill before drew it (slot 0). Uniform slot 1
    /// holds the [`SsrUniforms`].
    Ssr = 32,
    /// The water's reflections at the ambient occlusion's size
    /// ([`shade_water_trace`]): the water's ring mesh about the camera, its
    /// vertices moved by the swell ([`water_vertex`]), each fragment's
    /// mirrored ray marched through the view's depth of the opaque draws
    /// (texture slot 6, [`pack_depth`]ed `1 - z`), what it meets looked up
    /// where the fill before drew it (slot 0). Uniform slot 1 holds the
    /// [`WaterUniforms`].
    WaterTrace = 33,
    /// What lies under the water lets through it ([`shade_water_filter`]):
    /// the ring mesh again, each fragment the share of each color the water
    /// and its foam let through to the view, by the view's depth (slot 6),
    /// multiplied into the picture.
    WaterFilter = 34,
    /// The water's own light over what [`WaterFilter`](Self::WaterFilter)
    /// let through ([`shade_water`]): the sky (the environment, slot 5)
    /// and the sun it mirrors, the reflections
    /// [`WaterTrace`](Self::WaterTrace) found (slot 0), the light it
    /// scatters and its foam, added to the picture; the shadow atlas is
    /// slot 8.
    Water = 35,
    /// Grass ([`shade_grass`]): tiles of blades grown from a template of
    /// [`GRASS_BLADES`] squared ([`grass_vertex`]), each instance a tile
    /// ([`grass_tile`]), lit as thin two-sided blades; the shadow atlas is
    /// slot 8. Uniform slot 1 holds the [`GrassUniforms`].
    Grass = 36,
    /// Glass ([`shade_glass`]): a mesh in a [`Shading::Glass`] material,
    /// drawn over a copy of the picture under it (texture slot 7) that it
    /// refracts, absorbs, blurs by its roughness and reflects the sun and
    /// the environment over; hidden where the view's depth (slot 9,
    /// [`pack_depth`]ed `1 - z`) holds something nearer; a rough one blurs
    /// through the levels of that picture in slot 3. Its bind group is the
    /// mesh program's but for those three slots.
    Glass = 37,
    /// The picture under the glass copied into the glass's target
    /// ([`shade_behind`]): slot 7 as it is, over the whole target.
    Behind = 38,
    /// Particles ([`shade_particle`]): billboards of a template of
    /// [`PARTICLE_CHUNK`] quads placed by [`particle_vertex`] from their
    /// instance, a [`particle_chunk`]; the flipbook is slot 0, the shadow
    /// atlas slot 6, the view's depth slot 9. Uniform slot 1 holds the
    /// [`ParticleUniforms`].
    Particles = 39,
    /// Decals ([`shade_decal`]): a box's back faces in a decal's material,
    /// laying its picture (slot 0, its normal map slot 2) over the opaque
    /// surfaces in it the view's depth (slot 9) holds; the shadow atlas is
    /// slot 6. Its bind group is the mesh program's but for slot 9.
    Decal = 40,
    /// The mesh programs for materials with a sheen ([`MATERIAL_SHEEN`])
    /// or parallax ([`MATERIAL_PARALLAX`]), their vertices and bindings
    /// those of [`Mesh`](Self::Mesh), [`SkinnedMesh`](Self::SkinnedMesh),
    /// [`ExtraMesh`](Self::ExtraMesh) and
    /// [`ExtraSkinnedMesh`](Self::ExtraSkinnedMesh): a program without
    /// them carries none of their work.
    DetailMesh = 41,
    DetailSkinnedMesh = 42,
    DetailExtraMesh = 43,
    DetailExtraSkinnedMesh = 44,
    /// Lines ([`shade_line`]): segments of a width in pixels and quads of
    /// the target, each an instance ([`line_segment`], [`screen_segment`],
    /// [`screen_quad`]) of a quad template placed by [`line_vertex`]. Its
    /// bind group is the particle program's; it reads none of it but the
    /// frame's block.
    Lines = 45,
    /// Gaussian splats ([`shade_splat`]): a quad template placed by
    /// [`splat_vertex`] over each instance, a [`splat_instance`]. Uniform
    /// slot 1 holds the [`SplatUniforms`]; its bind group is the particle
    /// program's.
    Splats = 46,
    /// Gaussian splats as shadow casters ([`shade_splat_depth`]): placed
    /// as [`Splats`](Self::Splats) places them under a shadow tile's
    /// frame, each fragment kept by a 4 × 4 ordered threshold of its
    /// alpha, offset by the splat's [`splat_seed`], writing the
    /// [`pack_depth`]ed depth of its centre. Uniform slot 1 holds the
    /// [`SplatUniforms`]; its bind group is the depth program's.
    SplatDepth = 47,
    /// One more path a pixel of a traced view ([`shade_trace`]): a
    /// triangle over the target, each fragment's path through the world
    /// (texture slot 8, [`TRACE_WORLD_SLOT`]) blended into the mean so far
    /// (slot 6, [`TRACE_HISTORY_SLOT`]). Uniform slot 1 holds the
    /// [`TraceUniforms`].
    Trace = 48,
    /// A traced view's mean (slot 6) exposed and tone mapped as the sky is
    /// ([`shade_trace_show`]), denoised where its block says (the filtered
    /// light in slot 2 over the first surfaces in slots 0 and 1).
    TraceShow = 49,
    /// The first surface the ray through each pixel's centre meets
    /// ([`shade_trace_guide`]): its albedo and distance, or its normal,
    /// as the block's `spare[0]` names.
    TraceGuide = 50,
    /// One pass of a traced view's denoising ([`shade_trace_filter`]):
    /// the light arriving at each first surface parted from the mean, or
    /// an edge-stopping wavelet step over it.
    TraceFilter = 51,
    /// A lightmap baked on the device ([`shade_lightmap_bake`]): each
    /// texel's point (slots 0 to 2, [`LIGHTMAP_POINT_SLOTS`]) traced
    /// against the world (slot 8) for the sun's visibility and the sky's
    /// occlusion. Uniform slot 1 holds the [`TraceUniforms`].
    LightmapBake = 52,
    /// One ring of a device lightmap's texels no triangle covers filled
    /// from those it does ([`shade_lightmap_dilate`]), the last pass's
    /// read in slot 6.
    LightmapDilate = 53,
    /// One still lamp's light over a device lightmap's texels added to
    /// what the lamps before it left ([`shade_lightmap_lamp`]), slot 6.
    LightmapLamp = 54,
    /// A device lightmap's lamps' light, in slot 6, as the RGBM texels a
    /// baked lamp map holds ([`shade_lightmap_pack`]).
    LightmapPack = 55,
    /// One level of the view's depth, half the finer level's size in
    /// slot 6, the occlusion's far horizon taps read
    /// ([`shade_ao_depth_down`]). Uniform slot 1 holds the [`AoUniforms`],
    /// its texel the level's.
    AoDepthDown = 56,
    /// A device lightmap's hard sun shadow ([`shade_lightmap_mask`]): at
    /// each of [`SUN_FIELD_SPLIT`]² points over a texel, whether the sun's
    /// centre is seen, a bit each. Uniform slot 1 holds the bake's
    /// [`TraceUniforms`].
    LightmapMask = 57,
    /// A device lightmap's sun as a distance field
    /// ([`shade_lightmap_field`]): the baked and filled lightmap in slot 6
    /// with its blue and alpha the field the masks in slot 7 make.
    LightmapField = 58,
    /// Grass as shadow casters and into the view's depth
    /// ([`shade_world_depth`]): its tiles' blades grown as
    /// [`Grass`](Self::Grass) grows them under the frame's block, writing
    /// the [`pack_depth`]ed `1 - z` of each fragment. Its bind group is the
    /// grass program's, its frame a shadow tile's or the view's.
    GrassDepth = 59,
    /// A coarser level of the view's depth the screen's reflections march
    /// through ([`shade_ssr_depth_down`]): each texel the nearest of the
    /// four of the level below (slot 6). Uniform slot 1 holds the
    /// [`AoUniforms`], its texel the level's.
    SsrDepthDown = 60,
    /// The water's surface into the view's depth ([`shade_world_depth`]):
    /// its ring mesh moved as [`Water`](Self::Water) moves it, writing the
    /// [`pack_depth`]ed `1 - z` of each fragment, so the temporal resolve
    /// reprojects and the depth of field blurs by the surface, not what
    /// lies under it. Its bind group is the water program's.
    WaterDepth = 61,
    /// The froxels' sum along each cell's ray ([`shade_froxel_sum`]): the
    /// light each slice of the march (slot 5) scatters, dimmed by the
    /// slices before it. Uniform slot 1 holds the [`ShaftUniforms`].
    FroxelSum = 62,
    /// The blurred levels of the picture under the glass packed into their
    /// atlas ([`shade_behind_blur`], [`blur_atlas_size`]): each brought down
    /// a half at a time beforehand by [`Behind`](Self::Behind), read here
    /// from slots 7, 5, 6 and 4. The glass reads the atlas in slot 3.
    BehindBlur = 63,
    /// [`Glass`](Self::Glass) over a skinned mesh: its vertices
    /// [`SkinnedVertex`]es moved by their joints' palette in uniform slot 2.
    SkinnedGlass = 64,
    /// [`Glass`](Self::Glass) over vertices that each carry a
    /// [`VertexExtra`].
    ExtraGlass = 65,
    /// [`SkinnedGlass`](Self::SkinnedGlass) over vertices that each carry a
    /// [`VertexExtra`].
    ExtraSkinnedGlass = 66,
    /// Each ray of a batch of irradiance probes traced through the world
    /// (slot 8) on the device ([`shade_probe_trace`]): the light it brings
    /// and whether it met a back. Uniform slot 1 holds the [`TraceUniforms`].
    ProbeTrace = 67,
    /// A batch's rays gathered into its probes' states
    /// ([`shade_probe_gather`]), the others kept or cleared.
    ProbeGather = 68,
    /// The probes' states as the light map's probe texels
    /// ([`shade_probe_pack`]).
    ProbePack = 69,
    /// [`LitMesh`](Self::LitMesh) of a faceted mesh (each triangle's
    /// vertices share one normal) in a one-sided material that reflects
    /// no specular: its picture is one color a triangle, which the vertex
    /// stage works out and the fragment returns. The same picture, lit
    /// once a vertex instead of once a pixel.
    FlatMesh = 70,
    /// [`Mesh`](Self::Mesh) of draws none of whose fragments is dropped:
    /// an opaque material that is no sprite, cut by no hook and dithered
    /// by no band or reveal, its instances whole and their tint opaque.
    /// The picture [`Mesh`](Self::Mesh) makes of them, from its fragment
    /// without the discards it never takes there, which keeps the GPU's
    /// hidden-surface removal on. Its vertex stage drops an instance that is
    /// not whole there (fading, in a band, tinted clear): the full program,
    /// drawn after it in a material whose `fade[1]` is set, draws those and
    /// leaves out the ones [`SceneInstance::drawn_before`].
    WholeMesh = 71,
    /// [`WholeMesh`](Self::WholeMesh) of [`ExtraMesh`](Self::ExtraMesh),
    /// [`DetailMesh`](Self::DetailMesh) and
    /// [`DetailExtraMesh`](Self::DetailExtraMesh).
    WholeExtraMesh = 72,
    WholeDetailMesh = 73,
    WholeDetailExtraMesh = 74,
    /// [`Depth`](Self::Depth) of the draws [`WholeMesh`](Self::WholeMesh)
    /// and the lean programs draw: its fragment without the discards, its
    /// vertex stage dropping an instance that is not whole there.
    WholeDepth = 75,
    /// [`WholeDepth`](Self::WholeDepth) of [`ExtraDepth`](Self::ExtraDepth).
    WholeExtraDepth = 76,
    /// [`WaterFilter`](Self::WaterFilter) and [`Water`](Self::Water) in one
    /// draw, where the device blends two sources: the light added, the
    /// share let through multiplying what lies under it
    /// ([`BlendMode::Filtered`](crate::BlendMode::Filtered)).
    WaterLit = 77,
}

impl SceneProgram {
    /// Every program, by its code.
    pub const ALL: [SceneProgram; 78] = [
        SceneProgram::Mesh,
        SceneProgram::Depth,
        SceneProgram::SkinnedMesh,
        SceneProgram::SkinnedDepth,
        SceneProgram::Sky,
        SceneProgram::Ao,
        SceneProgram::AoBlur,
        SceneProgram::ExtraMesh,
        SceneProgram::ExtraDepth,
        SceneProgram::ExtraSkinnedMesh,
        SceneProgram::ExtraSkinnedDepth,
        SceneProgram::BloomDown,
        SceneProgram::BloomUp,
        SceneProgram::Post,
        SceneProgram::Taa,
        SceneProgram::Motion,
        SceneProgram::SkinnedMotion,
        SceneProgram::ExtraMotion,
        SceneProgram::ExtraSkinnedMotion,
        SceneProgram::Gi,
        SceneProgram::LitMesh,
        SceneProgram::Meter,
        SceneProgram::Dof,
        SceneProgram::DofDown,
        SceneProgram::DofGather,
        SceneProgram::Outline,
        SceneProgram::MotionStreak,
        SceneProgram::MotionTile,
        SceneProgram::MotionNear,
        SceneProgram::MotionBlur,
        SceneProgram::ShaftMarch,
        SceneProgram::Shafts,
        SceneProgram::Ssr,
        SceneProgram::WaterTrace,
        SceneProgram::WaterFilter,
        SceneProgram::Water,
        SceneProgram::Grass,
        SceneProgram::Glass,
        SceneProgram::Behind,
        SceneProgram::Particles,
        SceneProgram::Decal,
        SceneProgram::DetailMesh,
        SceneProgram::DetailSkinnedMesh,
        SceneProgram::DetailExtraMesh,
        SceneProgram::DetailExtraSkinnedMesh,
        SceneProgram::Lines,
        SceneProgram::Splats,
        SceneProgram::SplatDepth,
        SceneProgram::Trace,
        SceneProgram::TraceShow,
        SceneProgram::TraceGuide,
        SceneProgram::TraceFilter,
        SceneProgram::LightmapBake,
        SceneProgram::LightmapDilate,
        SceneProgram::LightmapLamp,
        SceneProgram::LightmapPack,
        SceneProgram::AoDepthDown,
        SceneProgram::LightmapMask,
        SceneProgram::LightmapField,
        SceneProgram::GrassDepth,
        SceneProgram::SsrDepthDown,
        SceneProgram::WaterDepth,
        SceneProgram::FroxelSum,
        SceneProgram::BehindBlur,
        SceneProgram::SkinnedGlass,
        SceneProgram::ExtraGlass,
        SceneProgram::ExtraSkinnedGlass,
        SceneProgram::ProbeTrace,
        SceneProgram::ProbeGather,
        SceneProgram::ProbePack,
        SceneProgram::FlatMesh,
        SceneProgram::WholeMesh,
        SceneProgram::WholeExtraMesh,
        SceneProgram::WholeDetailMesh,
        SceneProgram::WholeDetailExtraMesh,
        SceneProgram::WholeDepth,
        SceneProgram::WholeExtraDepth,
        SceneProgram::WaterLit,
    ];

    /// The vertex layout it reads.
    pub const fn vertex_schema(self) -> InstanceSchema {
        match self {
            SceneProgram::SkinnedMesh
            | SceneProgram::SkinnedDepth
            | SceneProgram::SkinnedMotion
            | SceneProgram::DetailSkinnedMesh
            | SceneProgram::SkinnedGlass => SKINNED_VERTEX_SCHEMA,
            SceneProgram::ExtraMesh
            | SceneProgram::ExtraDepth
            | SceneProgram::ExtraMotion
            | SceneProgram::DetailExtraMesh
            | SceneProgram::WholeExtraMesh
            | SceneProgram::WholeDetailExtraMesh
            | SceneProgram::WholeExtraDepth
            | SceneProgram::ExtraGlass => EXTRA_VERTEX_SCHEMA,
            SceneProgram::ExtraSkinnedMesh
            | SceneProgram::ExtraSkinnedDepth
            | SceneProgram::ExtraSkinnedMotion
            | SceneProgram::DetailExtraSkinnedMesh
            | SceneProgram::ExtraSkinnedGlass => EXTRA_SKINNED_VERTEX_SCHEMA,
            _ => VERTEX_SCHEMA,
        }
    }

    /// The bytes of one of its vertices.
    pub const fn vertex_size(self) -> usize {
        let base = if self.skinned() {
            SkinnedVertex::SIZE
        } else {
            SceneVertex::SIZE
        };
        if self.extra() {
            base + VertexExtra::SIZE
        } else {
            base
        }
    }

    /// Whether each of its vertices carries a [`VertexExtra`] after it.
    pub const fn extra(self) -> bool {
        matches!(
            self,
            SceneProgram::ExtraMesh
                | SceneProgram::ExtraDepth
                | SceneProgram::ExtraSkinnedMesh
                | SceneProgram::ExtraSkinnedDepth
                | SceneProgram::ExtraMotion
                | SceneProgram::ExtraSkinnedMotion
                | SceneProgram::DetailExtraMesh
                | SceneProgram::DetailExtraSkinnedMesh
                | SceneProgram::WholeExtraMesh
                | SceneProgram::WholeDetailExtraMesh
                | SceneProgram::WholeExtraDepth
                | SceneProgram::ExtraGlass
                | SceneProgram::ExtraSkinnedGlass
        )
    }

    /// The program that draws what it draws from vertices that each carry a
    /// [`VertexExtra`]; a screen program is its own.
    pub const fn with_extra(self) -> SceneProgram {
        match self {
            SceneProgram::Mesh | SceneProgram::LitMesh | SceneProgram::FlatMesh => {
                SceneProgram::ExtraMesh
            }
            SceneProgram::Depth => SceneProgram::ExtraDepth,
            SceneProgram::SkinnedMesh => SceneProgram::ExtraSkinnedMesh,
            SceneProgram::SkinnedDepth => SceneProgram::ExtraSkinnedDepth,
            SceneProgram::Motion => SceneProgram::ExtraMotion,
            SceneProgram::SkinnedMotion => SceneProgram::ExtraSkinnedMotion,
            SceneProgram::DetailMesh => SceneProgram::DetailExtraMesh,
            SceneProgram::DetailSkinnedMesh => SceneProgram::DetailExtraSkinnedMesh,
            SceneProgram::WholeMesh => SceneProgram::WholeExtraMesh,
            SceneProgram::WholeDetailMesh => SceneProgram::WholeDetailExtraMesh,
            SceneProgram::WholeDepth => SceneProgram::WholeExtraDepth,
            SceneProgram::Glass => SceneProgram::ExtraGlass,
            SceneProgram::SkinnedGlass => SceneProgram::ExtraSkinnedGlass,
            other => other,
        }
    }

    /// The mesh program that draws what it draws in a material with a
    /// sheen or parallax; any other program is its own.
    pub const fn with_detail(self) -> SceneProgram {
        match self {
            SceneProgram::Mesh => SceneProgram::DetailMesh,
            SceneProgram::SkinnedMesh => SceneProgram::DetailSkinnedMesh,
            SceneProgram::ExtraMesh => SceneProgram::DetailExtraMesh,
            SceneProgram::ExtraSkinnedMesh => SceneProgram::DetailExtraSkinnedMesh,
            SceneProgram::WholeMesh => SceneProgram::WholeDetailMesh,
            SceneProgram::WholeExtraMesh => SceneProgram::WholeDetailExtraMesh,
            other => other,
        }
    }

    /// The mesh or depth program that draws what it draws where no fragment
    /// is dropped ([`WholeMesh`](Self::WholeMesh),
    /// [`WholeDepth`](Self::WholeDepth)); a skinned one, which drops the
    /// fragments facing away, and any other program are their own.
    pub const fn with_whole(self) -> SceneProgram {
        match self {
            SceneProgram::Mesh => SceneProgram::WholeMesh,
            SceneProgram::ExtraMesh => SceneProgram::WholeExtraMesh,
            SceneProgram::DetailMesh => SceneProgram::WholeDetailMesh,
            SceneProgram::DetailExtraMesh => SceneProgram::WholeDetailExtraMesh,
            SceneProgram::Depth => SceneProgram::WholeDepth,
            SceneProgram::ExtraDepth => SceneProgram::WholeExtraDepth,
            other => other,
        }
    }

    /// Whether it covers the target rather than drawing a mesh in the
    /// world: its vertices' positions are clip-space `x` and `y`, its
    /// instance unread.
    pub const fn screen(self) -> bool {
        matches!(
            self,
            SceneProgram::Sky
                | SceneProgram::Ao
                | SceneProgram::AoBlur
                | SceneProgram::BloomDown
                | SceneProgram::BloomUp
                | SceneProgram::Post
                | SceneProgram::Taa
                | SceneProgram::Gi
                | SceneProgram::Meter
                | SceneProgram::Dof
                | SceneProgram::DofDown
                | SceneProgram::DofGather
                | SceneProgram::Outline
                | SceneProgram::MotionStreak
                | SceneProgram::MotionTile
                | SceneProgram::MotionNear
                | SceneProgram::MotionBlur
                | SceneProgram::ShaftMarch
                | SceneProgram::Shafts
                | SceneProgram::FroxelSum
                | SceneProgram::Ssr
                | SceneProgram::Behind
                | SceneProgram::BehindBlur
                | SceneProgram::Trace
                | SceneProgram::TraceShow
                | SceneProgram::TraceGuide
                | SceneProgram::TraceFilter
                | SceneProgram::LightmapBake
                | SceneProgram::LightmapDilate
                | SceneProgram::LightmapLamp
                | SceneProgram::LightmapPack
                | SceneProgram::AoDepthDown
                | SceneProgram::LightmapMask
                | SceneProgram::LightmapField
                | SceneProgram::SsrDepthDown
                | SceneProgram::ProbeTrace
                | SceneProgram::ProbeGather
                | SceneProgram::ProbePack
        )
    }

    /// Whether its vertices are [`SkinnedVertex`]es.
    pub const fn skinned(self) -> bool {
        matches!(
            self,
            SceneProgram::SkinnedMesh
                | SceneProgram::SkinnedDepth
                | SceneProgram::ExtraSkinnedMesh
                | SceneProgram::ExtraSkinnedDepth
                | SceneProgram::SkinnedMotion
                | SceneProgram::ExtraSkinnedMotion
                | SceneProgram::DetailSkinnedMesh
                | SceneProgram::DetailExtraSkinnedMesh
                | SceneProgram::SkinnedGlass
                | SceneProgram::ExtraSkinnedGlass
        )
    }

    /// Whether it is a program that drops no fragment
    /// ([`WholeMesh`](Self::WholeMesh), [`WholeDepth`](Self::WholeDepth)).
    pub const fn whole(self) -> bool {
        matches!(
            self,
            SceneProgram::WholeMesh
                | SceneProgram::WholeExtraMesh
                | SceneProgram::WholeDetailMesh
                | SceneProgram::WholeDetailExtraMesh
                | SceneProgram::WholeDepth
                | SceneProgram::WholeExtraDepth
        )
    }

    /// Whether it draws glass ([`shade_glass`]), over whichever vertices.
    pub const fn glass(self) -> bool {
        matches!(
            self,
            SceneProgram::Glass
                | SceneProgram::SkinnedGlass
                | SceneProgram::ExtraGlass
                | SceneProgram::ExtraSkinnedGlass
        )
    }

    /// Whether it draws shadow casters, writing [`pack_depth`]ed depth.
    pub const fn casts(self) -> bool {
        matches!(
            self,
            SceneProgram::Depth
                | SceneProgram::SkinnedDepth
                | SceneProgram::ExtraDepth
                | SceneProgram::ExtraSkinnedDepth
                | SceneProgram::WholeDepth
                | SceneProgram::WholeExtraDepth
        )
    }

    /// Whether it draws the water: its vertices the ring mesh's, placed by
    /// [`water_vertex`], its instance unread.
    pub const fn water(self) -> bool {
        matches!(
            self,
            SceneProgram::WaterTrace
                | SceneProgram::WaterFilter
                | SceneProgram::Water
                | SceneProgram::WaterLit
                | SceneProgram::WaterDepth
        )
    }

    /// Whether it draws grass: its vertices a tile's template, grown by
    /// [`grass_vertex`] from its instance, a [`grass_tile`].
    pub const fn grass(self) -> bool {
        matches!(self, SceneProgram::Grass | SceneProgram::GrassDepth)
    }

    /// Whether it draws particles: its vertices a chunk's template, placed
    /// by [`particle_vertex`] from its instance, a [`particle_chunk`].
    pub const fn particles(self) -> bool {
        matches!(self, SceneProgram::Particles)
    }

    /// Whether it is the line program, whose instances are no mesh's.
    pub const fn lines(self) -> bool {
        matches!(self, SceneProgram::Lines)
    }

    /// Whether it draws Gaussian splats, or their depth from a light: its
    /// vertices a quad's template, placed by [`splat_vertex`] over its
    /// instance, no mesh's.
    pub const fn splats(self) -> bool {
        matches!(self, SceneProgram::Splats | SceneProgram::SplatDepth)
    }

    /// Whether it draws a view's motion vectors.
    pub const fn moves(self) -> bool {
        matches!(
            self,
            SceneProgram::Motion
                | SceneProgram::SkinnedMotion
                | SceneProgram::ExtraMotion
                | SceneProgram::ExtraSkinnedMotion
        )
    }

    /// The program a pipeline's `variant` names.
    pub fn of_variant(variant: u32) -> Option<SceneProgram> {
        Self::ALL.get((variant & 0xff) as usize).copied()
    }
}

/// The vertex attributes of a scene mesh, [`SceneVertex`]'s fields: the
/// pipeline's `instance_schema` (its vertex-rate stream).
pub const VERTEX_SCHEMA: InstanceSchema = InstanceSchema {
    attributes: &[
        SchemaAttr {
            name: "position",
            format: AttrFormat::Float3,
        },
        SchemaAttr {
            name: "normal",
            format: AttrFormat::Float3,
        },
        SchemaAttr {
            name: "uv",
            format: AttrFormat::Float2,
        },
        SchemaAttr {
            name: "tangent",
            format: AttrFormat::Float4,
        },
    ],
};

/// The vertex attributes of a skinned scene mesh, [`SkinnedVertex`]'s
/// fields.
pub const SKINNED_VERTEX_SCHEMA: InstanceSchema = InstanceSchema {
    attributes: &[
        SchemaAttr {
            name: "position",
            format: AttrFormat::Float3,
        },
        SchemaAttr {
            name: "normal",
            format: AttrFormat::Float3,
        },
        SchemaAttr {
            name: "uv",
            format: AttrFormat::Float2,
        },
        SchemaAttr {
            name: "tangent",
            format: AttrFormat::Float4,
        },
        SchemaAttr {
            name: "joints",
            format: AttrFormat::Uint2,
        },
        SchemaAttr {
            name: "weights",
            format: AttrFormat::Uint2,
        },
    ],
};

/// The two attributes of a [`VertexExtra`], after a vertex's own.
const EXTRA_ATTRS: [SchemaAttr; 2] = [
    SchemaAttr {
        name: "uv1",
        format: AttrFormat::Float2,
    },
    SchemaAttr {
        name: "color",
        format: AttrFormat::Uint2,
    },
];

/// The vertex attributes of a scene mesh whose vertices carry
/// [`VertexExtra`]s: [`VERTEX_SCHEMA`]'s, then the extra's.
pub const EXTRA_VERTEX_SCHEMA: InstanceSchema = InstanceSchema {
    attributes: &[
        VERTEX_SCHEMA.attributes[0],
        VERTEX_SCHEMA.attributes[1],
        VERTEX_SCHEMA.attributes[2],
        VERTEX_SCHEMA.attributes[3],
        EXTRA_ATTRS[0],
        EXTRA_ATTRS[1],
    ],
};

/// The vertex attributes of a skinned scene mesh whose vertices carry
/// [`VertexExtra`]s: [`SKINNED_VERTEX_SCHEMA`]'s, then the extra's.
pub const EXTRA_SKINNED_VERTEX_SCHEMA: InstanceSchema = InstanceSchema {
    attributes: &[
        SKINNED_VERTEX_SCHEMA.attributes[0],
        SKINNED_VERTEX_SCHEMA.attributes[1],
        SKINNED_VERTEX_SCHEMA.attributes[2],
        SKINNED_VERTEX_SCHEMA.attributes[3],
        SKINNED_VERTEX_SCHEMA.attributes[4],
        SKINNED_VERTEX_SCHEMA.attributes[5],
        EXTRA_ATTRS[0],
        EXTRA_ATTRS[1],
    ],
};

/// The instance attributes of a scene draw, [`SceneInstance`]'s fields
/// (`rows` as three `Float4`s): its instance-rate stream, at the locations
/// after the vertex attributes.
pub const INSTANCE_SCHEMA: InstanceSchema = InstanceSchema {
    attributes: &[
        SchemaAttr {
            name: "row0",
            format: AttrFormat::Float4,
        },
        SchemaAttr {
            name: "row1",
            format: AttrFormat::Float4,
        },
        SchemaAttr {
            name: "row2",
            format: AttrFormat::Float4,
        },
        SchemaAttr {
            name: "color",
            format: AttrFormat::Float4,
        },
        SchemaAttr {
            name: "motion",
            format: AttrFormat::Float4,
        },
    ],
};

/// One vertex of a scene mesh, in the mesh's own space: position, unit
/// normal, texture coordinate, and the unit tangent along `+u` with the
/// bitangent's handedness in `w` (`cross(normal, tangent) * w` points along
/// `-v`, up the image). Only a normal-mapped material reads the tangent.
/// 48 bytes.
#[derive(Debug, Clone, Copy, PartialEq, Default)]
#[repr(C)]
pub struct SceneVertex {
    pub position: [f32; 3],
    pub normal: [f32; 3],
    pub uv: [f32; 2],
    pub tangent: [f32; 4],
}

/// One vertex of a skinned scene mesh: a [`SceneVertex`] in its bind pose,
/// and the four joints that move it with how much each does. `joints` holds
/// four 16-bit indices into the palette, two to a word, the first in the low
/// half; `weights` four 16-bit fractions of `65535` the same way. 64 bytes.
#[derive(Debug, Clone, Copy, PartialEq, Default)]
#[repr(C)]
pub struct SkinnedVertex {
    pub position: [f32; 3],
    pub normal: [f32; 3],
    pub uv: [f32; 2],
    pub tangent: [f32; 4],
    pub joints: [u32; 2],
    pub weights: [u32; 2],
}

impl SkinnedVertex {
    /// Its size in bytes, as the programs read it.
    pub const SIZE: usize = 64;

    /// `vertex`, moved by `joints` (indices into the palette) by `weights`
    /// (each in `[0, 1]`, summing to one), packed.
    pub fn new(vertex: SceneVertex, joints: [u16; 4], weights: [f32; 4]) -> SkinnedVertex {
        let unit = |w: f32| (w.clamp(0.0, 1.0) * 65535.0 + 0.5) as u32;
        let pair = |a: u32, b: u32| a | b << 16;
        SkinnedVertex {
            position: vertex.position,
            normal: vertex.normal,
            uv: vertex.uv,
            tangent: vertex.tangent,
            joints: [
                pair(joints[0].into(), joints[1].into()),
                pair(joints[2].into(), joints[3].into()),
            ],
            weights: [
                pair(unit(weights[0]), unit(weights[1])),
                pair(unit(weights[2]), unit(weights[3])),
            ],
        }
    }

    /// Its four joints.
    pub fn joint_indices(&self) -> [usize; 4] {
        let [a, b] = self.joints;
        [a & 0xffff, a >> 16, b & 0xffff, b >> 16].map(|j| j as usize)
    }

    /// Its four weights, normalized to sum to one.
    pub fn joint_weights(&self) -> [f32; 4] {
        let [a, b] = self.weights;
        let w = [a & 0xffff, a >> 16, b & 0xffff, b >> 16].map(|w| w as f32 / 65535.0);
        let sum = w[0] + w[1] + w[2] + w[3];
        if sum > 0.0 {
            w.map(|x| x / sum)
        } else {
            [1.0, 0.0, 0.0, 0.0]
        }
    }

    /// Its bytes, little-endian, in field order.
    pub fn write_to(&self, out: &mut [u8]) {
        let words = self
            .position
            .iter()
            .chain(&self.normal)
            .chain(&self.uv)
            .chain(&self.tangent)
            .map(|f| f.to_bits())
            .chain(self.joints)
            .chain(self.weights);
        for (chunk, w) in out[..Self::SIZE]
            .as_chunks_mut::<4>()
            .0
            .iter_mut()
            .zip(words)
        {
            chunk.copy_from_slice(&w.to_le_bytes());
        }
    }

    /// It, read back from `bytes` as [`write_to`](Self::write_to) wrote it.
    pub fn read_from(bytes: &[u8]) -> SkinnedVertex {
        let word = |i: usize| {
            let c = &bytes[i * 4..i * 4 + 4];
            u32::from_le_bytes([c[0], c[1], c[2], c[3]])
        };
        let f = |i: usize| f32::from_bits(word(i));
        SkinnedVertex {
            position: [f(0), f(1), f(2)],
            normal: [f(3), f(4), f(5)],
            uv: [f(6), f(7)],
            tangent: [f(8), f(9), f(10), f(11)],
            joints: [word(12), word(13)],
            weights: [word(14), word(15)],
        }
    }
}

/// What a vertex of a mesh that has them carries past its [`SceneVertex`]
/// or [`SkinnedVertex`]: a second texture coordinate set, which a
/// material's map may read in place of the first, and a linear, straight
/// RGBA color multiplying the material's base color. `color` holds four
/// 16-bit fractions of `65535`, two to a word, the first in the low half.
/// The [`SceneProgram::extra`] programs read it right after the vertex it
/// belongs to. 16 bytes.
#[derive(Debug, Clone, Copy, PartialEq)]
#[repr(C)]
pub struct VertexExtra {
    pub uv1: [f32; 2],
    pub color: [u32; 2],
}

impl Default for VertexExtra {
    /// The first texture coordinate, white.
    fn default() -> VertexExtra {
        VertexExtra::new([0.0; 2], [1.0; 4])
    }
}

impl VertexExtra {
    /// Its size in bytes, as the programs read it.
    pub const SIZE: usize = 16;

    /// Second texture coordinate `uv1` and color `color` (each channel
    /// clamped to `[0, 1]`), packed.
    pub fn new(uv1: [f32; 2], color: [f32; 4]) -> VertexExtra {
        let unit = |c: f32| (c.clamp(0.0, 1.0) * 65535.0 + 0.5) as u32;
        let pair = |a: f32, b: f32| unit(a) | unit(b) << 16;
        VertexExtra {
            uv1,
            color: [pair(color[0], color[1]), pair(color[2], color[3])],
        }
    }

    /// Its color.
    pub fn rgba(&self) -> [f32; 4] {
        let [a, b] = self.color;
        [a & 0xffff, a >> 16, b & 0xffff, b >> 16].map(|c| c as f32 / 65535.0)
    }

    /// Its bytes, little-endian, in field order.
    pub fn write_to(&self, out: &mut [u8]) {
        let words = [self.uv1[0].to_bits(), self.uv1[1].to_bits()]
            .into_iter()
            .chain(self.color);
        for (chunk, w) in out[..Self::SIZE]
            .as_chunks_mut::<4>()
            .0
            .iter_mut()
            .zip(words)
        {
            chunk.copy_from_slice(&w.to_le_bytes());
        }
    }

    /// It, read back from `bytes` as [`write_to`](Self::write_to) wrote it.
    pub fn read_from(bytes: &[u8]) -> VertexExtra {
        let word = |i: usize| {
            let c = &bytes[i * 4..i * 4 + 4];
            u32::from_le_bytes([c[0], c[1], c[2], c[3]])
        };
        VertexExtra {
            uv1: [f32::from_bits(word(0)), f32::from_bits(word(1))],
            color: [word(2), word(3)],
        }
    }
}

/// `v` moved by its joints: the weighted sum of the palette's affines
/// (`palette[3 j + r]` row `r` of joint `j`'s), applied to its position,
/// its normal through the sum's cofactor (turned back out where the sum
/// mirrors) and its tangent through the sum. A joint index past
/// [`MAX_JOINTS`] reads the last joint; one past the palette given stays in
/// place.
pub fn skin_vertex(v: &SkinnedVertex, palette: &[[f32; 4]]) -> SceneVertex {
    let w = v.joint_weights();
    let identity = [
        [1.0, 0.0, 0.0, 0.0],
        [0.0, 1.0, 0.0, 0.0],
        [0.0, 0.0, 1.0, 0.0],
    ];
    let mut rows = [[0.0f32; 4]; 3];
    for (j, w) in v.joint_indices().into_iter().zip(w) {
        let j = j.min(MAX_JOINTS - 1);
        for (r, row) in rows.iter_mut().enumerate() {
            let m = palette.get(j * 3 + r).copied().unwrap_or(identity[r]);
            for k in 0..4 {
                row[k] += m[k] * w;
            }
        }
    }
    let skin = SceneInstance {
        rows,
        ..SceneInstance::default()
    };
    SceneVertex {
        position: skin.place(v.position),
        normal: skin.turn_normal(v.normal),
        uv: v.uv,
        tangent: skin.turn_tangent(v.tangent),
    }
}

/// One instance of a scene mesh: the affine from the mesh's space to the
/// world, as three rows `[m00 m01 m02 tx]`; its tint, premultiplied
/// linear light, which multiplies its material's color; in `motion.xyz`
/// how far it moved in the latest step, which it is drawn back along by the
/// frame's lag ([`FrameUniforms::motion`]); and in `motion.w` the distance
/// from the camera at which it is gone, `0.0` for never: over the last
/// [`FADE_BAND`] of it, its fragments are dropped in an ordered dither
/// ([`SceneInstance::fade`], [`dither_keeps`]). 80 bytes.
///
/// Normals are carried to the world through the cofactor of the affine's
/// linear part, so a non-uniform scale (a box's half extents) keeps faces
/// lit by their true orientation; tangents by the linear part itself.
#[derive(Debug, Clone, Copy, PartialEq, Default)]
#[repr(C)]
pub struct SceneInstance {
    pub rows: [[f32; 4]; 3],
    pub color: [f32; 4],
    pub motion: [f32; 4],
}

/// The most point and spot lights a frame lights its scene with.
pub const MAX_LIGHTS: usize = 1024;

/// How many columns and rows the screen is cut into for its lights, and how
/// many slices the view's depth is: a cluster is a column, a row and a slice.
pub const CLUSTERS_X: usize = 16;
pub const CLUSTERS_Y: usize = 9;
pub const CLUSTER_SLICES: usize = 24;

/// How many clusters the view is cut into.
pub const CLUSTERS: usize = CLUSTERS_X * CLUSTERS_Y * CLUSTER_SLICES;

/// The most lights one cluster lists: the brightest that reach it.
pub const CLUSTER_LIGHTS: usize = 255;

/// The most entries every cluster's list holds together.
pub const CLUSTER_ENTRIES: usize = 65536;

/// The light map, texture slot 8: a table of `RGBA32F` texels the mesh
/// programs read one at a time through the nearest sampler,
/// `LIGHT_MAP_WIDTH` texels to a row. Rows from 0 hold the lights,
/// [`LIGHT_TEXELS`] texels apiece; row [`LIGHT_MAP_CLUSTER_ROW`] each
/// cluster's list, four to a texel; from row [`LIGHT_MAP_ENTRY_ROW`] the
/// lists' entries, eight to a texel.
pub const LIGHT_MAP_WIDTH: u32 = 1024;

/// The texels of one light in the light map:
///
/// - its position, and its range, past which it lights nothing;
/// - its color times its intensity, and its kind: a spot's cosine of its
///   outer half angle, below `-1.5` for a point light, below `-2.5` for a
///   rectangle;
/// - a spot's unit direction and the cosine of its inner half angle; a
///   rectangle's first half side;
/// - a rectangle's second half side, the side it lights the one their
///   cross product faces; for a light that casts, one more than its first
///   shadow view in row
///   [`LIGHT_MAP_SHADOW_ROW`] and how many it has: one for a spot, six for
///   a point light, a cube face each, `+x`, `-x`, `+y`, `-y`, `+z`, `-z`.
///
/// A light whose range is negative casts, and its last texel is read.
pub const LIGHT_TEXELS: usize = 4;

/// The light map's row of the clusters' lists: per cluster, a float of the
/// first entry times 256 plus how many it lists.
pub const LIGHT_MAP_CLUSTER_ROW: u32 = (MAX_LIGHTS * LIGHT_TEXELS) as u32 / LIGHT_MAP_WIDTH;

/// The light map's first row of entries: two to a float, the even one
/// times 1024 plus the odd one, each an index into its lights.
pub const LIGHT_MAP_ENTRY_ROW: u32 = LIGHT_MAP_CLUSTER_ROW + 2;

/// The light map's row of shadow views, [`SHADOW_VIEW_TEXELS`] texels
/// apiece.
pub const LIGHT_MAP_SHADOW_ROW: u32 = LIGHT_MAP_CLUSTER_ROW + 1;

/// The texels of one shadow view of a light in the light map:
///
/// - four rows that take a world point `p` to the view's clip space,
///   `dot(row.xyz, p) + row.w` for x, y, z and w (reversed depth: `1.0` at
///   its near plane, `0.0` at the light's range);
/// - its tile in the shadow atlas: its least corner and its size, in the
///   atlas's coordinates;
/// - the world size of a texel a metre from the light, the depth bias a
///   metre from it, one over the tile's edge in texels, and how dark the
///   shadow makes the light.
pub const SHADOW_VIEW_TEXELS: usize = 6;

// The programs spell the rows' first texels, 4096, 5120 and 6144.
const _: () =
    assert!(LIGHT_MAP_CLUSTER_ROW == 4 && LIGHT_MAP_SHADOW_ROW == 5 && LIGHT_MAP_ENTRY_ROW == 6);
const _: () = assert!(CLUSTERS / 4 <= LIGHT_MAP_WIDTH as usize);
const _: () = assert!(LOCAL_SHADOWS * SHADOW_VIEW_TEXELS <= LIGHT_MAP_WIDTH as usize);

/// The light map's first row of irradiance probes ([`FrameUniforms::probes`]):
/// [`PROBE_TEXELS`] texels a probe, cascade by cascade, each cascade's
/// probes `x` fastest, then `y`, then `z`, a probe at a cell's place modulo
/// the cascade's counts (so a cascade that follows the eye rewrites only
/// the probes it moved onto). A probe's texel holds its irradiance over π
/// at unit normal `n` as `a · (1 + dot(r, n))`: the three channels' `a`s
/// (red negative for a probe inside geometry, which weighs nothing), and
/// in `w` the ratio `r` of their luminance's first band to its constant,
/// packed by [`pack_probe_ratio`].
pub const LIGHT_MAP_PROBE_ROW: u32 =
    LIGHT_MAP_ENTRY_ROW + (CLUSTER_ENTRIES / 8) as u32 / LIGHT_MAP_WIDTH;

/// The texels of one irradiance probe in the light map.
pub const PROBE_TEXELS: usize = 1;

/// The most cascades of irradiance probes a frame reads.
pub const PROBE_CASCADES: usize = 3;

/// The most irradiance probes the light map holds, every cascade's.
pub const MAX_PROBES: usize = 8192;

const _: () = assert!((MAX_PROBES * PROBE_TEXELS).is_multiple_of(LIGHT_MAP_WIDTH as usize));
// The mesh programs read the probes from texel 14336, one a probe.
const _: () = assert!(LIGHT_MAP_PROBE_ROW == 14 && LIGHT_MAP_WIDTH == 1024 && PROBE_TEXELS == 1);

/// The light map's height in texels.
pub const LIGHT_MAP_HEIGHT: u32 =
    LIGHT_MAP_PROBE_ROW + (MAX_PROBES * PROBE_TEXELS) as u32 / LIGHT_MAP_WIDTH;

/// A probe's ratio `r` of its luminance's first band to its constant, each
/// of its three held to `[-2, 2]` in eight bits, as one whole float.
pub fn pack_probe_ratio(r: [f32; 3]) -> f32 {
    let q = r.map(|v| ((v.clamp(-2.0, 2.0) + 2.0) * (255.0 / 4.0) + 0.5) as u32);
    ((q[0] * 256 + q[1]) * 256 + q[2]) as f32
}

/// The ratio [`pack_probe_ratio`] packed into `v`.
pub fn unpack_probe_ratio(v: f32) -> [f32; 3] {
    let x = (v * (1.0 / 65536.0)).floor();
    let rest = v - x * 65536.0;
    let y = (rest * (1.0 / 256.0)).floor();
    let z = rest - y * 256.0;
    [x, y, z].map(|q| q * (4.0 / 255.0) - 2.0)
}

/// The irradiance over π at world point `p` facing unit `n` of the frame's
/// probes ([`FrameUniforms::probes`]), `fetch` reading the light map's
/// probe texel `i` (from [`LIGHT_MAP_PROBE_ROW`]), and the share of the
/// light it stands for: the rest is the environment's. `None` outside every
/// cascade or where none of the probes about it counts.
///
/// Each cascade holding `p` (nudged a fifth of a cell along `n`), finest
/// first, takes what the finer ones left of the share, all of it a cell in
/// from its edge, fading to none at the edge: its eight probes about the
/// point trilinearly, each weighed too by how far it lies in front of the
/// surface, squared, plus a little; one inside geometry by nothing.
pub fn probe_irradiance(
    probes: &[[f32; 4]; PROBE_CASCADES + 1],
    fetch: impl Fn(usize) -> [f32; 4],
    p: [f32; 3],
    n: [f32; 3],
) -> Option<([f32; 3], f32)> {
    let counts = probes[PROBE_CASCADES];
    if counts[3] <= 0.0 {
        return None;
    }
    let per = (counts[0] * counts[1] * counts[2]) as usize;
    let (mut light, mut left) = ([0.0f32; 3], 1.0f32);
    for (c, cascade) in probes[..PROBE_CASCADES].iter().enumerate() {
        let spacing = cascade[3];
        if spacing <= 0.0 || left <= 0.0 {
            break;
        }
        let q: [f32; 3] = core::array::from_fn(|k| (p[k] + n[k] * spacing * 0.2) / spacing);
        let cell = q.map(f32::floor);
        let inside =
            (0..3).all(|k| cell[k] >= cascade[k] && cell[k] + 1.0 <= cascade[k] + counts[k] - 1.0);
        if !inside {
            continue;
        }
        // How far in from its edge, in cells.
        let depth = (0..3).fold(f32::MAX, |d, k| {
            d.min(q[k] - cascade[k])
                .min(cascade[k] + counts[k] - 1.0 - q[k])
        });
        let f: [f32; 3] = core::array::from_fn(|k| q[k] - cell[k]);
        let (mut sum, mut weight) = ([0.0f32; 3], 0.0f32);
        for corner in 0..8 {
            let o = [
                (corner & 1) as f32,
                ((corner >> 1) & 1) as f32,
                (corner >> 2) as f32,
            ];
            let at: [f32; 3] = core::array::from_fn(|k| cell[k] + o[k]);
            let slot: [f32; 3] =
                core::array::from_fn(|k| at[k] - counts[k] * (at[k] / counts[k]).floor());
            let i = c * per + ((slot[2] * counts[1] + slot[1]) * counts[0] + slot[0]) as usize;
            let t = fetch(i * PROBE_TEXELS);
            if t[0] < 0.0 {
                continue;
            }
            let tri = (0..3).fold(1.0, |w, k| w * if o[k] > 0.5 { f[k] } else { 1.0 - f[k] });
            // Toward the probe from the point, against the normal.
            let to: [f32; 3] = core::array::from_fn(|k| at[k] * spacing - p[k]);
            let len = (to[0] * to[0] + to[1] * to[1] + to[2] * to[2])
                .sqrt()
                .max(1e-6);
            let front = ((to[0] * n[0] + to[1] * n[1] + to[2] * n[2]) / len + 1.0) * 0.5;
            let w = tri * (front * front + 0.2);
            let r = unpack_probe_ratio(t[3]);
            let turn = (1.0 + r[0] * n[0] + r[1] * n[1] + r[2] * n[2]).max(0.0);
            for k in 0..3 {
                sum[k] += w * t[k] * turn;
            }
            weight += w;
        }
        if weight <= 1e-6 {
            continue;
        }
        let share = left * depth.clamp(0.0, 1.0);
        for k in 0..3 {
            light[k] += share * sum[k] / weight;
        }
        left -= share;
    }
    (left < 1.0).then_some((light, 1.0 - left))
}

/// The light map coordinate of its texel `i`, row by row, for a map one
/// over `inv_height` texels tall.
#[inline]
pub fn light_map_uv(i: usize, inv_height: f32) -> [f32; 2] {
    let w = LIGHT_MAP_WIDTH as usize;
    [
        ((i % w) as f32 + 0.5) * (1.0 / LIGHT_MAP_WIDTH as f32),
        ((i / w) as f32 + 0.5) * inv_height,
    ]
}

/// The cluster world point `p` is in under `frame`: its column from the
/// left and row from the bottom by where its point in the clusters' clip
/// space falls ([`FrameUniforms::cluster_proj`]), and
/// its slice by the log of its depth along the view
/// ([`FrameUniforms::cluster`] and [`FrameUniforms::light_params`]).
#[inline]
pub fn cluster_of(frame: &FrameUniforms, p: [f32; 3]) -> usize {
    let m = &frame.cluster_proj;
    let clip: [f32; 4] =
        core::array::from_fn(|i| m[i] * p[0] + m[4 + i] * p[1] + m[8 + i] * p[2] + m[12 + i]);
    let w = clip[3].max(1e-4);
    let at = |v: f32, n: usize| {
        let t = (v / w * 0.5 + 0.5).clamp(0.0, 0.9999);
        (t * n as f32) as usize
    };
    let a = frame.cluster;
    let depth = a[0] * p[0] + a[1] * p[1] + a[2] * p[2] + a[3];
    let s = cluster_slice(frame, depth);
    (s * CLUSTERS_Y + at(clip[1], CLUSTERS_Y)) * CLUSTERS_X + at(clip[0], CLUSTERS_X)
}

/// The slice of the view's depth `depth` lies in under `frame`.
#[inline]
pub fn cluster_slice(frame: &FrameUniforms, depth: f32) -> usize {
    let lp = frame.light_params;
    let s = (depth.max(1e-4).log2() * lp[1] + lp[2]).floor();
    s.clamp(0.0, (CLUSTER_SLICES - 1) as f32) as usize
}

/// The frame's uniform block, uniform slot 0 of every scene draw. 1056 bytes.
#[derive(Debug, Clone, Copy, PartialEq)]
#[repr(C)]
pub struct FrameUniforms {
    /// World to clip space, column-major.
    pub view_proj: [f32; 16],
    /// The camera's position; `w` the exposure lit colors are scaled by
    /// before tone mapping.
    pub camera: [f32; 4],
    /// The unit direction toward the light; `w` its intensity: a white
    /// diffuse surface facing a light of intensity 1 reflects its color.
    pub light_dir: [f32; 4],
    /// The light's color, linear; `w` how fast the fog thins with height,
    /// per unit up (`0.0`: as thick at every height).
    pub light_color: [f32; 4],
    /// The fog's color, linear, and in `w` its density per unit of distance
    /// (`0.0`: no fog).
    pub fog: [f32; 4],
    /// How strongly the environment lights: `x` its diffuse light, `y` its
    /// reflections; `z` how far from the eye the fog begins; `w` `1.0`
    /// when the frame draws into a picture past white
    /// ([`past_white`](Self::past_white)).
    pub ambient: [f32; 4],
    /// The environment's diffuse irradiance over π as nine spherical
    /// harmonic terms, each scaled so the irradiance at unit normal `n` is
    /// [`sh_irradiance`]`(sh, n)`.
    pub sh: [[f32; 4]; 9],
    /// Each of the [`SHADOW_CASCADES`] cascades, four rows apiece: three that
    /// take a world point `p` to `dot(row.xyz, p) + row.w` — the cascade's
    /// x and y in `[-1, 1]` (y up) and its depth from the light in `[0, 1]`
    /// — then its depth bias (one texel of world distance in depth units),
    /// in `x`, the world size of one of its texels, in `y`, and in `z` and
    /// `w` where its tile lies on the world's texel grid, across and down,
    /// in texels modulo 64: what turns its filter.
    pub shadow: [[f32; 4]; SHADOW_CASCADES * 4],
    /// How dark the shadow makes the direct light, `0.0` casting none; the
    /// size of one texel of a cascade's tile, `1 / resolution`; the radius
    /// of the sun's penumbra in world units; `1.0` to tint each cascade's
    /// fragments for the debug view.
    pub shadow_params: [f32; 4],
    /// How much of the shadow atlas a cascade's tile spans across and down;
    /// then unused.
    pub shadow_atlas: [f32; 4],
    /// How much of the environment's light the ambient occlusion (texture
    /// slot 7) takes away, `0.0` none; then one over the target's width
    /// and height in pixels, which take a fragment's pixel to the
    /// occlusion's coordinate.
    pub occlusion: [f32; 4],
    /// How many lights the light map (texture slot 8) holds, `0.0` for
    /// none, when it is not read; then the scale and the bias that take
    /// the log2 of a depth along the view to its cluster slice; then one
    /// over the light map's height in texels.
    pub light_params: [f32; 4],
    /// The view's unit forward axis and its offset: a world point's depth
    /// along the view is `dot(cluster.xyz, p) + cluster.w`.
    pub cluster: [f32; 4],
    /// How far behind the latest step the frame draws, in `x`: `0.0` where
    /// the step left everything, `1.0` where it found it. An instance is
    /// drawn at its place less its `motion` times this. In `y`, the height
    /// a thinning fog is `fog.w` thick at.
    pub motion: [f32; 4],
    /// What revealing materials ([`MATERIAL_REVEAL`]) are dithered out in
    /// front of: a target's position, and the radius about it the corridor
    /// from the eye reaches, negative for a cylinder (an orthographic
    /// view), `0.0` for none.
    pub reveal: [f32; 4],
    /// The irradiance probes the light map holds ([`LIGHT_MAP_PROBE_ROW`]),
    /// whose light stands in for the environment's diffuse light where
    /// they are: each of [`PROBE_CASCADES`] cascades, finest first, its
    /// least cell (`xyz`, in cells of its spacing from the world's origin,
    /// a probe at each cell's corner) and its spacing in `w`, `0.0` past
    /// the last; then how many probes each holds along `x`, `y` and `z`,
    /// and in `w` one over the light map's height when they are read
    /// (`0.0`: not).
    pub probes: [[f32; 4]; PROBE_CASCADES + 1],
    /// The screen's reflections ([`REFLECT_SLOT`], read at a fragment's
    /// pixel as the ambient occlusion is): how much of them stands in for
    /// the environment's (`0.0`: none, not read), then the roughness from
    /// which they fade into it and the one past which none is left; then
    /// how far a ray reaches, in world units, as glass marches its own.
    pub reflect: [f32; 4],
    /// The frame's water's waves, the swell's first: each one's wavevector
    /// (`x` and `z`, its direction times its wavenumber), its phase now,
    /// and its height; a zero wavevector for none.
    pub water_waves: [[f32; 4]; WATER_WAVES],
    /// The frame's water over its surfaces: how much of each of red, green
    /// and blue it takes per world unit and its level; then the gain on its
    /// surface's focusing of the sun into caustics (`1.0` as refraction
    /// does, `0.0` none), `1.0` while there is one, else `0.0`, and `1.0`
    /// while the eye is under it (the fog the water then, the sky below the
    /// horizon its depths), else `0.0`; then unused.
    pub water: [[f32; 4]; 2],
    /// The frame's wind: its direction's `x` and `z` (a unit vector), its
    /// strength (`0.0` still, `1.0` bending grass most of its height) and
    /// its gusts' wavenumber along it; then the gusts' phase now and a
    /// blade's flutter's, in radians, how far through its cycle flowing
    /// water's ripples are (`0.0` to `1.0`, whether the wind blows or not),
    /// and the scene's clock in seconds, modulo an hour (what a material's
    /// hooks read as their time).
    pub wind: [[f32; 4]; 2],
    /// World to the clip space the lights' clusters are laid out in,
    /// column-major: [`view_proj`](Self::view_proj), but for a view of a
    /// pair drawn at once, whose clusters both views share.
    pub cluster_proj: [f32; 16],
    /// Clip to world space, column-major: the inverse of `view_proj` but
    /// for its sub-pixel step aside, which the sky unprojects a fragment's
    /// view ray by.
    pub inv_view_proj: [f32; 16],
}

/// A material's uniform block, uniform slot 1 of a scene draw. 256 bytes.
#[derive(Debug, Clone, Copy, PartialEq, Default)]
#[repr(C)]
pub struct MaterialUniforms {
    /// Linear RGBA, straight alpha; multiplies the base color texture.
    pub base_color: [f32; 4],
    /// Linear RGB emission, which multiplies the emission texture; and
    /// how far a dielectric's specular reflection is turned down, 0 not at
    /// all, 1 to none (`1 −` the material's specular factor).
    pub emissive: [f32; 4],
    /// Metalness, roughness, the normal map's scale and the occlusion
    /// map's strength; the first two multiply the metallic-roughness
    /// texture's blue and green.
    pub params: [f32; 4],
    /// The [`Shading`] code, the [`Alpha`] code, the alpha cutoff of a
    /// masked material, and the [`MATERIAL_NORMAL_MAP`],
    /// [`MATERIAL_DOUBLE_SIDED`], [`MATERIAL_UV1`] and
    /// [`MATERIAL_VERTEX_OCCLUSION`] flags.
    pub mode: [f32; 4],
    /// Under [`MATERIAL_COAT`]: how much clear coat lies over it (`0.0` to
    /// `1.0`), the coat's roughness, how far its flakes turn the base's
    /// normal (`0.0` none) and how many flakes lie along one unit of its
    /// first texture coordinates.
    pub coat: [f32; 4],
    /// Under [`Shading::Glass`]: how much of the light it lets through
    /// (`0.0` to `1.0`, the rest diffused by its base color), its index of
    /// refraction, its thickness in world units (`0.0` a thin pane), then
    /// unused.
    pub glass: [f32; 4],
    /// Under [`MATERIAL_TERRAIN`]: the roughness of each of its four
    /// layers.
    pub layers: [f32; 4],
    /// Under [`MATERIAL_TERRAIN`]: its layers' repeats per world unit, how
    /// wide the band of height over which neighbouring layers mix (`0.0`
    /// a hard edge), the world units its layers' heights span for their
    /// relief (`0.0` flat), and `1.0` for cliffs: the sides projected
    /// along `x` and `z` beside the ground's.
    pub terrain: [f32; 4],
    /// Under [`MATERIAL_INTERIOR`]: how many rooms lie across one unit of
    /// the first texture coordinates along `u` and along `v`, how large a
    /// room's back wall is in its picture (`0.5` a cube), how many pictures
    /// the strip in slot 4 holds; then the share of rooms lit (`0.0` to
    /// `1.0`) and how bright an unlit one is beside a lit one, then unused.
    pub interior: [[f32; 4]; 2],
    /// Under [`MATERIAL_FLOW`]: the color deep water scatters back, how
    /// far its ripples slide along the flow in one cycle (in units of the
    /// first texture coordinates); then how many times its ripples' map
    /// repeats across one unit of them and how much foam it whips up where
    /// it is shallow, then unused.
    pub flow: [[f32; 4]; 2],
    /// Under [`MATERIAL_SWAY`]: how far the strongest wind moves its top,
    /// a share of its height; its height above its instance's origin, in
    /// world units (cloth: how far it hangs); how much its leaves shiver;
    /// and `1.0` for cloth, which sways by its texture coordinates' `v`
    /// rather than its height, else `0.0`.
    pub sway: [f32; 4],
    /// Under [`MATERIAL_SHEEN`]: the color of the sheen over it, linear
    /// RGB, and its roughness.
    pub sheen: [f32; 4],
    /// Under [`MATERIAL_PARALLAX`]: how deep its height (the normal map's
    /// alpha) reaches, in units of its first texture coordinates; then,
    /// above `0`, the width of a vertex occlusion map in the occlusion
    /// map's slot, baked on the device ([`VERTEX_OCCLUSION_WIDTH`]), which
    /// the vertex stage reads each vertex's occlusion from in place of its
    /// color's alpha; then, under [`MATERIAL_BAKED_SUN`], the lightmap's
    /// width and height in texels, which its sun field's edge is filtered
    /// by.
    pub parallax: [f32; 4],
    /// The band of each 4 × 4 block's dither thresholds a draw in it keeps
    /// ([`dither_band`]; `0.0` all of them), over what its instances keep:
    /// one side of a crossfade between two draws; then `1.0` where a full
    /// mesh program's draw follows [`SceneProgram::WholeMesh`]'s of the same
    /// instances and leaves out those [`SceneInstance::drawn_before`]; then
    /// unused.
    pub fade: [f32; 4],
}

/// The sky's uniform block, uniform slot 1 of a [`SceneProgram::Sky`]
/// draw: the Preetham daylight model for one sun, as [`sky_radiance`]
/// evaluates it, with its stars; or a dome of the environment. 176 bytes.
#[derive(Debug, Clone, Copy, PartialEq, Default)]
#[repr(C)]
pub struct SkyUniforms {
    /// The Perez coefficients `A`, `B`, `C` and `D` of the sky's
    /// luminance `Y` and its chromaticities `x` and `y`.
    pub perez_y: [f32; 4],
    pub perez_x: [f32; 4],
    pub perez_yc: [f32; 4],
    /// Their `E`s, then what the luminance is scaled by into the scene's
    /// linear light.
    pub perez_e: [f32; 4],
    /// The zenith's `Y`, `x` and `y` over the Perez function toward the
    /// zenith, so a channel is this times its Perez function; then how much
    /// below the horizon is dimmed.
    pub zenith: [f32; 4],
    /// The unit direction toward the sun the model is evaluated for, never
    /// lower than the model holds for.
    pub sun_model: [f32; 4],
    /// The unit direction toward the sun, and the angular radius of its
    /// disc (`0.0` when it shows none).
    pub sun: [f32; 4],
    /// The disc's radiance, linear RGB.
    pub sun_radiance: [f32; 4],
    /// How much of the day sky shows (`0.0` at night), and how much of the
    /// twilight's glow.
    pub blend: [f32; 4],
    /// How bright the stars of the night are (`0.0` none), how many cells
    /// of them lie along an edge of each face of a cube about the eye, the
    /// share of the cells that hold one, and how far they have turned about
    /// `y`, in radians.
    pub stars: [f32; 4],
    /// A dome of the environment drawn instead of the model where its first
    /// is above `0.0`: what its light is scaled by; whether it is read from
    /// the full map in texture slot 0 (`0.0`) or the prefiltered atlas in
    /// slot 5 (`1.0`), and at which of the atlas's levels.
    pub dome: [f32; 4],
}

/// The ambient occlusion passes' uniform block, uniform slot 1 of an
/// [`SceneProgram::Ao`], [`SceneProgram::AoBlur`] or [`SceneProgram::Gi`]
/// draw, whose frame block is the view's. 192 bytes.
#[derive(Debug, Clone, Copy, PartialEq, Default)]
#[repr(C)]
pub struct AoUniforms {
    /// Clip to world space, column-major: the inverse of the frame's
    /// `view_proj`, which a texel's depth is unprojected by.
    pub inv_view_proj: [f32; 16],
    /// The hemisphere's radius, in world units; how far off its surface
    /// a point's horizons are measured from, and how much farther per unit
    /// of distance from the camera; the slices of the view searched.
    pub params: [f32; 4],
    /// One texel of the passes' targets in their coordinates, then their
    /// width and height in texels.
    pub texel: [f32; 4],
    /// The blur's step, one texel along its axis, in the coordinates; its
    /// third the last pass's mark, which keeps the bounced light.
    pub step: [f32; 4],
    /// The view of the fill before, column-major: where the bounced light
    /// is looked up.
    pub prev_view_proj: [f32; 16],
    /// How far, in world units, light bounces from, then the largest
    /// coordinates the fill before's picture holds; the steps each way
    /// along a slice the occlusion searches.
    pub gi: [f32; 4],
}

/// The post passes' uniform block, uniform slot 1 of a
/// [`SceneProgram::BloomDown`], [`SceneProgram::BloomUp`] or
/// [`SceneProgram::Post`] draw. 144 bytes; the last six rows are read by
/// the last pass alone.
#[derive(Debug, Clone, Copy, PartialEq, Default)]
#[repr(C)]
pub struct PostUniforms {
    /// One texel of the texture in slot 7 in its coordinates, then the
    /// largest coordinates it holds the picture at.
    pub texel: [f32; 4],
    /// The bloom's threshold and soft knee, its strength, and whether the
    /// pass thresholds (a downsample) or anti-aliases (the last pass):
    /// `1.0` or `0.0`.
    pub params: [f32; 4],
    /// The largest coordinates the texture in slot 5 holds the picture at;
    /// then `1.0` when the picture is past white, so the last pass tone
    /// maps it; then `1.0` when the last pass divides its exposure by the
    /// metered brightness in slot 6.
    pub bound: [f32; 4],
    /// What multiplies a picture past white before its curve, the contrast
    /// and saturation after it, and the curve, a [`ToneCurve`] code.
    pub grade: [f32; 4],
    /// The white balance's gain on each channel, then the grain's strength.
    pub balance: [f32; 4],
    /// The vignette's strength and softness, the chromatic aberration's
    /// reach as a fraction of the way to the edge, and the grain's seed.
    pub screen: [f32; 4],
    /// The color the picture fades towards, and how far, `0` none.
    pub fade: [f32; 4],
    /// How far the picture is zoomed in about its centre, `1` none, then
    /// how far it is moved, as a fraction of its width and height; then
    /// the size of the look's table.
    pub lens: [f32; 4],
    /// The color the bloom is added in, then how much of the look's
    /// table is mixed in.
    pub glow: [f32; 4],
    /// The fraction of the picture's height black bars cover at its top
    /// and at its bottom each, `0` none; then unused.
    pub bars: [f32; 4],
}

/// The curve a picture past white is tone mapped by into `[0, 1]`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default)]
#[repr(u8)]
pub enum ToneCurve {
    /// The Khronos PBR Neutral curve: hues kept, only the highlights rolled.
    #[default]
    Neutral = 0,
    /// Each channel over one plus itself.
    Reinhard = 1,
    /// The ACES filmic fit: contrasty, highlights desaturating.
    Aces = 2,
    /// AgX: highlights desaturating towards white without hue shifts.
    Agx = 3,
    /// The Uncharted 2 filmic curve, white at 11.2.
    Filmic = 4,
    /// None: clamped.
    Linear = 5,
}

impl ToneCurve {
    /// The curve of code `code`, [`ToneCurve::Neutral`] for none.
    pub fn of_code(code: f32) -> ToneCurve {
        match code as u32 {
            1 => ToneCurve::Reinhard,
            2 => ToneCurve::Aces,
            3 => ToneCurve::Agx,
            4 => ToneCurve::Filmic,
            5 => ToneCurve::Linear,
            _ => ToneCurve::Neutral,
        }
    }
}

/// The temporal resolve's uniform block, uniform slot 1 of a
/// [`SceneProgram::Taa`] draw. 160 bytes.
#[derive(Debug, Clone, Copy, PartialEq, Default)]
#[repr(C)]
pub struct TaaUniforms {
    /// Clip to world space of this frame without its jitter, column-major:
    /// a texel's depth is unprojected by it.
    pub inv_view_proj: [f32; 16],
    /// World to clip space of the frame before, without its jitter.
    pub prev_view_proj: [f32; 16],
    /// One texel of the targets in their coordinates, then the largest
    /// coordinates holding the picture.
    pub texel: [f32; 4],
    /// How much of this frame's picture is kept, `1.0` where the history
    /// is new; `1.0` when the picture is past white, so the blend weighs
    /// each by its brightness; `1.0` when the motion target (texture slot
    /// 4) holds half floats, else `0.0`, [`pack_motion`]ed texels; `1.0`
    /// for an accumulation, the first its share of the mean and the
    /// history neither moved nor clamped.
    pub params: [f32; 4],
}

/// The depth of field's uniform block, uniform slot 1 of a
/// [`SceneProgram::Dof`], [`SceneProgram::DofDown`] or
/// [`SceneProgram::DofGather`] draw, whose frame block is the one the
/// view's depth was drawn with. 112 bytes.
#[derive(Debug, Clone, Copy, PartialEq, Default)]
#[repr(C)]
pub struct DofUniforms {
    /// Clip to world space of the view's depth, column-major: a texel's
    /// depth is unprojected by it.
    pub inv_view_proj: [f32; 16],
    /// One texel of the texture in slot 7 in its coordinates, then the
    /// largest coordinates it holds the picture at.
    pub texel: [f32; 4],
    /// The distance from the camera in focus, how far either side of it
    /// stays sharp (and over how much farther the blur grows to its
    /// most), the most blur, a radius in texels of the target the pass
    /// draws; then `1.0` where the downsample holds half floats, its alpha
    /// the signed blur in its texels, else `0.0`, the blur over the most
    /// mapped into `[0, 1]`.
    pub params: [f32; 4],
    /// The largest coordinates the texture in slot 5 holds the picture
    /// at; then one texel of the downsample in its coordinates.
    pub bound: [f32; 4],
}

/// The outline pass's uniform block, uniform slot 1 of a
/// [`SceneProgram::Outline`] draw. 96 bytes.
#[derive(Debug, Clone, Copy, PartialEq, Default)]
#[repr(C)]
pub struct OutlineUniforms {
    /// One texel of the picture in its coordinates, then the largest
    /// coordinates it holds the picture at.
    pub texel: [f32; 4],
    /// How far the line reaches in from an edge, in texels; how much
    /// farther, as a share of the pixel's depth, a neighbour must be for
    /// a silhouette; how sharply the depth must bend, likewise, for a
    /// crease (`0` none); then unused.
    pub params: [f32; 4],
    /// The line's color, premultiplied linear.
    pub color: [f32; 4],
    /// The highlight's line around what the highlight mask (texture slot
    /// 4, depth packed as the view's) holds: how far out it reaches, in
    /// texels (`0` none); the share of its opacity where what it outlines
    /// is behind the view's depth; then unused.
    pub highlight: [f32; 4],
    /// The highlight's color, premultiplied linear.
    pub highlight_color: [f32; 4],
    /// The box the highlight's line can be in, `[x0, y0, x1, y1]` in the
    /// target's coordinates: the mask is read only there.
    pub highlight_rect: [f32; 4],
}

/// The light shafts' uniform block, uniform slot 1 of a
/// [`SceneProgram::ShaftMarch`], [`SceneProgram::FroxelSum`] or [`SceneProgram::Shafts`] draw. 656
/// bytes.
#[derive(Debug, Clone, Copy, PartialEq, Default)]
#[repr(C)]
pub struct ShaftUniforms {
    /// Clip to world space of the view as drawn, column-major: a texel's
    /// depth is unprojected by it.
    pub inv_view_proj: [f32; 16],
    /// One texel of the picture in its coordinates, then the largest
    /// coordinates it holds the picture at.
    pub texel: [f32; 4],
    /// One texel of the march (or the froxels' atlas) in its
    /// coordinates, then how many of its texels across and down hold it.
    pub march: [f32; 4],
    /// How much of the light the fog scatters (`0` none); how much of it
    /// goes forward, the Henyey-Greenstein `g` in `(-1, 1)`; the steps
    /// along a ray; then the share of a step the march starts at, past
    /// its pixel's own.
    pub params: [f32; 4],
    /// How far a march reaches, in world units; `1.0` where the picture
    /// is past white, else tone mapped; through froxels their slices along
    /// a ray (else `0.0`) and the picture's pixels across a cell.
    pub reach: [f32; 4],
    /// `1.0` where the march gathers the point and spot lights, else
    /// `0.0`; how many of [`volumes`](Self::volumes) it passes through;
    /// through froxels the cells across and down the picture.
    pub lights: [f32; 4],
    /// The fog volumes, four rows each: the centre of its box and its
    /// density per world unit; its half size and the share of it over
    /// which it thins out toward its faces; the linear color it scatters
    /// and how much its noise breaks it up (`0.0` none); one over its
    /// noise's feature size and the noise's drift, in its lattice's units,
    /// modulo the 256 it repeats over.
    pub volumes: [[f32; 4]; 4 * FOG_VOLUMES],
}

/// The most fog volumes a frame's light shafts pass through.
pub const FOG_VOLUMES: usize = 8;

/// The screen's reflections' uniform block, uniform slot 1 of a
/// [`SceneProgram::Ssr`] draw. 176 bytes.
#[derive(Debug, Clone, Copy, PartialEq, Default)]
#[repr(C)]
pub struct SsrUniforms {
    /// Clip to world space, column-major: the inverse of the frame's
    /// `view_proj`, which a texel's depth is unprojected by.
    pub inv_view_proj: [f32; 16],
    /// The view of the fill before, column-major: where what a ray meets
    /// is looked up.
    pub prev_view_proj: [f32; 16],
    /// One texel of the target in its coordinates, then its width and
    /// height in texels.
    pub texel: [f32; 4],
    /// How far a ray reaches, in world units; how far behind a surface it
    /// may pass and still meet it, likewise; the most steps of its march;
    /// then the share of a texel its march starts past a texel and a half
    /// off its own.
    pub params: [f32; 4],
    /// The largest coordinates the fill before's picture holds; then
    /// unused.
    pub bound: [f32; 4],
}

/// The most steps a screen reflection's ray's march takes.
pub const SSR_STEPS: u32 = 64;

/// The waves of a water's block: the swell's, which move its surface, then
/// the ripples', which only turn its normal.
pub const WATER_WAVES: usize = 8;

/// The swell's waves of a water's block, its first.
pub const WATER_SWELLS: usize = 4;

/// The most steps a water's reflection march takes.
pub const WATER_TRACE_STEPS: u32 = 32;

/// A water's uniform block, uniform slot 1 of a [`SceneProgram::Water`]
/// or [`SceneProgram::WaterFilter`] draw. 480 bytes.
#[derive(Debug, Clone, Copy, PartialEq, Default)]
#[repr(C)]
pub struct WaterUniforms {
    /// Each wave: its direction's `x` and `z` (a unit vector), its
    /// wavenumber (`2π` over its length, `0.0` for none) and its height,
    /// the swell's first ([`WATER_SWELLS`]).
    pub waves: [[f32; 4]; WATER_WAVES],
    /// Each wave: how far across it moves the surface (its sharpness over
    /// its wavenumber and [`WATER_SWELLS`]); its phase now, in radians;
    /// its slope's share of the surface's folding (its sharpness over
    /// [`WATER_SWELLS`]); then unused. A ripple moves nothing across and
    /// folds nothing.
    pub motion: [[f32; 4]; WATER_WAVES],
    /// The world `x` and `z` the mesh is centred on, the water's level,
    /// and the world units of one of the mesh's.
    pub place: [f32; 4],
    /// How far apart the mesh's vertices are per unit of distance from
    /// its centre and at least, in world units; the foam's time; and how
    /// far a reflection march reaches, in world units.
    pub mesh: [f32; 4],
    /// The linear color the water scatters back of the light reaching it,
    /// then how much foam it whips up.
    pub scatter: [f32; 4],
    /// How much of each of red, green and blue it takes per world unit
    /// of water the view passes through; then the reflection march's
    /// steps (`0.0`: none).
    pub absorb: [f32; 4],
    /// Clip to world space, column-major: the inverse of the frame's
    /// `view_proj`, which the view's depth is unprojected by.
    pub inv_view_proj: [f32; 16],
    /// The view of the fill before, column-major: where what a march
    /// meets is looked up.
    pub prev_view_proj: [f32; 16],
    /// One texel of the view's depth in its coordinates, then its width
    /// and height in texels.
    pub texel: [f32; 4],
    /// The largest coordinates the fill before's picture holds; the share
    /// of a step the march starts at, past its texel's own; and `1.0`
    /// where [`SceneProgram::Water`] reads the march's reflections, else
    /// `0.0`.
    pub bound: [f32; 4],
}

/// The blades a side of a grass tile: its template holds this squared.
pub const GRASS_BLADES: u32 = 16;

/// The vertices of one blade of a grass tile's template: three pairs up it,
/// then its tip.
pub const GRASS_BLADE_VERTICES: u32 = 7;

/// The most things trampling a frame's grass.
pub const GRASS_TRAMPLERS: usize = 8;

/// A grass's uniform block, uniform slot 1 of a [`SceneProgram::Grass`]
/// draw. 224 bytes.
#[derive(Debug, Clone, Copy, PartialEq, Default)]
#[repr(C)]
pub struct GrassUniforms {
    /// The tallest blade's height and a blade's width at its root, in
    /// world units; the distance to which the finest level holds every
    /// blade and past which they thin; and the grass's reach.
    pub shape: [f32; 4],
    /// The coarsest level of its tiles; then unused.
    pub place: [f32; 4],
    /// The linear color at a blade's root, then how much of the dry color
    /// a blade's tint takes at most.
    pub root: [f32; 4],
    /// The linear color at its tip, then how much of the sun comes through
    /// a blade lit from behind.
    pub tip: [f32; 4],
    /// The dry color, linear; then unused.
    pub dry: [f32; 4],
    /// A flower's head's color, linear; then unused.
    pub flower: [f32; 4],
    /// What tramples it: each a sphere's centre and radius (`0.0` none),
    /// pushing the blades in it away and down.
    pub trample: [[f32; 4]; GRASS_TRAMPLERS],
}

/// Particles' uniform block, uniform slot 1 of a
/// [`SceneProgram::Particles`] draw: how they are born, move and look. 160
/// bytes.
#[derive(Debug, Clone, Copy, PartialEq, Default)]
#[repr(C)]
pub struct ParticleUniforms {
    /// The color at birth, linear and straight.
    pub birth: [f32; 4],
    /// The color at death.
    pub death: [f32; 4],
    /// How long one lives, in seconds; how much shorter at most, a share;
    /// the shares of its life it fades in over and out over.
    pub life: [f32; 4],
    /// Its launch speed, in world units a second; how much slower at most,
    /// a share; the half-angle of the cone it is launched in about the
    /// axis, in radians; how fast it turns, in radians a second.
    pub launch: [f32; 4],
    /// Gravity's pull, in world units a second squared (negative rises);
    /// its drag, per second; how much of the wind's speed it drifts toward;
    /// then unused.
    pub forces: [f32; 4],
    /// Its size at birth and at death, half across, in world units; how
    /// much smaller at most, a share; how far it stretches along its
    /// motion across the view per unit of speed (`0.0` turns instead).
    pub size: [f32; 4],
    /// How bright it glows, a factor of its color; the share of it lit by
    /// the sun and the sky; how far from what lies behind it it fades,
    /// in world units (`0.0` not at all); the share of its light it adds
    /// rather than covers.
    pub look: [f32; 4],
    /// Its flipbook's columns and rows (`0.0`: none, a soft disc), its
    /// frames, and their rate a second (`0.0`: once over its life).
    pub flipbook: [f32; 4],
    /// How many are born a second; how many there are (a burst's, or as
    /// many as are reborn in turn); `1.0` for a burst, all born at once;
    /// then unused.
    pub emit: [f32; 4],
    /// Unused.
    pub spare: [f32; 4],
}

/// The most steps a light shafts march takes.
pub const SHAFT_STEPS: u32 = 64;

/// The motion blur's uniform block, uniform slot 1 of a
/// [`SceneProgram::MotionStreak`], [`SceneProgram::MotionTile`],
/// [`SceneProgram::MotionNear`] or [`SceneProgram::MotionBlur`] draw. 176
/// bytes.
#[derive(Debug, Clone, Copy, PartialEq, Default)]
#[repr(C)]
pub struct MotionBlurUniforms {
    /// Clip to world space of this frame without its jitter, column-major:
    /// a texel's depth is unprojected by it.
    pub inv_view_proj: [f32; 16],
    /// World to clip space of the frame before, without its jitter.
    pub prev_view_proj: [f32; 16],
    /// One texel of the picture in its coordinates, then the largest
    /// coordinates holding it.
    pub texel: [f32; 4],
    /// How much of a fill's motion a streak spans; the longest half
    /// streak, in the picture's texels; `1.0` when the motion target
    /// (texture slot 4) and the tiles hold half floats, else `0.0`,
    /// [`pack_motion`]ed texels, and the streaks hold half floats too;
    /// the picture's texels across a tile.
    pub params: [f32; 4],
    /// One texel of the tiles in their coordinates, then the largest
    /// coordinates holding them.
    pub tile: [f32; 4],
}

/// The motion pass's uniform block, uniform slot 1 of a
/// [`SceneProgram::Motion`] draw (and of its skinned and extra kin), whose
/// frame block is the one the view's depth was drawn with. 144 bytes.
#[derive(Debug, Clone, Copy, PartialEq, Default)]
#[repr(C)]
pub struct MotionUniforms {
    /// World to clip space of the fill before, without its jitter,
    /// column-major.
    pub prev_view_proj: [f32; 16],
    /// How much of its `motion` an instance moved since the fill before;
    /// the jitter the frame's `view_proj` adds to clip-space `x` and `y`
    /// over `w`, which the displacement leaves out; `1.0` when the target
    /// holds half floats, the displacement as is, else `0.0`, packed by
    /// [`pack_motion`].
    pub params: [f32; 4],
    /// One over the target's width and height in pixels, which take a
    /// fragment's pixel to the view depth's coordinate; then unused.
    pub texel: [f32; 4],
    /// The [`MaterialUniforms::sway`] of the swaying material its draws
    /// are in, whose vertices the wind moved since the fill before; zero
    /// (no height) for draws that do not sway.
    pub sway: [f32; 4],
    /// The [`FrameUniforms::wind`] of the fill before.
    pub prev_wind: [[f32; 4]; 2],
}

/// How a material colors its fragments: [`MaterialUniforms::mode`]`[0]`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
#[repr(u8)]
pub enum Shading {
    /// Metallic-roughness shading, lit by the light and the environment.
    Lit = 0,
    /// Its color as is, fogged: debug geometry and glowing surfaces.
    Unlit = 1,
    /// A soft disc across the mesh's texture coordinates, unlit and fogged:
    /// a particle on a camera-facing quad.
    Sprite = 2,
    /// Glass: drawn after the rest by [`SceneProgram::Glass`] over what
    /// lies behind it, which it refracts and tints, as
    /// [`MaterialUniforms::glass`] holds.
    Glass = 3,
}

/// How a material's alpha covers what is behind it:
/// [`MaterialUniforms::mode`]`[1]`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
#[repr(u8)]
pub enum Alpha {
    /// Opaque; the instance's alpha is its coverage of the scene's target.
    Opaque = 0,
    /// Opaque where the base color's alpha reaches the cutoff, absent
    /// elsewhere.
    Mask = 1,
    /// Blended over what is behind it by the base color's alpha.
    Blend = 2,
}

/// [`MaterialUniforms::mode`]`[3]` flag: the material samples a normal map.
pub const MATERIAL_NORMAL_MAP: u32 = 1;
/// [`MaterialUniforms::mode`]`[3]` flag: a back face is lit by its flipped
/// normal.
pub const MATERIAL_DOUBLE_SIDED: u32 = 2;
/// [`MaterialUniforms::mode`]`[3]` flags: map `k` (base color,
/// metallic-roughness, normal, occlusion, emission, in texture slot order)
/// reads the second texture coordinate set where `MATERIAL_UV1 << k` is
/// set. A mesh without one reads the first in its place.
pub const MATERIAL_UV1: u32 = 4;
/// [`MaterialUniforms::mode`]`[3]` flag: the vertex color's alpha is the
/// vertex's baked ambient occlusion, which the ambient light takes, and the
/// vertex is opaque.
pub const MATERIAL_VERTEX_OCCLUSION: u32 = 128;
/// [`MaterialUniforms::mode`]`[3]` flag: the occlusion map's green is the
/// sun's baked visibility (a lightmap), and the directional light takes the
/// lesser of it and the shadow map's share.
pub const MATERIAL_BAKED_SUN: u32 = 256;
/// [`MaterialUniforms::mode`]`[3]` flags: map `k` (in texture slot order, as
/// [`MATERIAL_UV1`]) is not bound where `MATERIAL_UNMAPPED << k` is set, so
/// the fragment takes white for it rather than sampling the default white
/// texture: the same color, without the read. The renderer sets them from
/// the maps a material has on the device.
pub const MATERIAL_UNMAPPED: u32 = 512;
/// [`MaterialUniforms::mode`]`[3]` flag: its fragments between the eye and
/// the frame's [`FrameUniforms::reveal`] target are dithered out, as a
/// fading instance's are, so the target shows through.
pub const MATERIAL_REVEAL: u32 = 16384;
/// [`MaterialUniforms::mode`]`[3]` flag: a clear coat lies over it, and
/// flakes may turn its base, as [`MaterialUniforms::coat`] holds: car paint.
pub const MATERIAL_COAT: u32 = 32768;

/// [`MaterialUniforms::mode`]`[3]` flag: a terrain, its first four texture
/// slots holding layers (color, and height in alpha) tiled across the
/// world's `x` and `z`, the fifth the splat map that weighs them by its
/// four channels across the first texture coordinates; each point shows the layers whose weighted height stands
/// highest, mixed over [`MaterialUniforms::terrain`]'s band.
pub const MATERIAL_TERRAIN: u32 = 65536;

/// [`MaterialUniforms::mode`]`[3]` flag: a facade over rooms, its base
/// color's alpha its wall (`1`) or window (`0`). Behind a window, the room
/// of its cell of the first texture coordinates: the ray from the eye met
/// with the room's walls, floor, ceiling or back, its color read from a
/// picture of the room seen straight on (one of a strip of them, slot 4)
/// and lit by the material's emission, as far as the room is lit. Over it,
/// the window's glass reflects.
pub const MATERIAL_INTERIOR: u32 = 131072;

/// [`MaterialUniforms::mode`]`[3]` flag: water flowing over what lies
/// under it, drawn as [`Shading::Glass`] is. Its normal is its ripples'
/// map (slot 2) read twice along the flow (the map in slot 4 over the first
/// texture coordinates, its red and green the direction; along `u` without
/// one), half a cycle apart, each faded out as it restarts; what lies under
/// it is tinted by its base color once per world unit of water the view
/// passes through to it and veiled by the color deep water scatters, and
/// foams where it is shallow.
pub const MATERIAL_FLOW: u32 = 262144;

/// [`MaterialUniforms::mode`]`[3]` flag: the frame's wind sways it, by
/// [`MaterialUniforms::sway`], as [`sway`] moves each vertex: a plant or a
/// tree bending more the higher it reaches, its leaves shivering, or cloth
/// rippling from where it hangs.
pub const MATERIAL_SWAY: u32 = 524288;

/// [`MaterialUniforms::mode`]`[3]` flag, drawn by the detail mesh programs
/// ([`SceneProgram::DetailMesh`]): a sheen lies over it, as over
/// cloth and velvet, by [`MaterialUniforms::sheen`]: a lobe of the light
/// grazing it (Charlie's distribution, Neubelt's visibility), and of the
/// sky by its albedo, the layers under it dimmed by as much.
pub const MATERIAL_SHEEN: u32 = 1_048_576;

/// [`MaterialUniforms::mode`]`[3]` flag, drawn by the detail mesh programs
/// ([`SceneProgram::DetailMesh`]): its first texture coordinates are moved
/// to where the view ray meets its height, the normal map's
/// alpha (slot 2, over the first texture coordinates: `1` its top, `0`
/// [`MaterialUniforms::parallax`]`[0]` deep), marched from 8 steps
/// straight on to 32 grazing and met between the last two.
pub const MATERIAL_PARALLAX: u32 = 2_097_152;

/// [`MaterialUniforms::mode`]`[3]` flag, on a mesh whose vertices carry
/// [`VertexExtra`]s (a quad, its corners `±1`): an impostor. Its quad turns
/// across the sphere [`MaterialUniforms::interior`]`[0]` (centre, radius)
/// to face the eye, and its base color and normal maps are atlases of
/// pictures from the `interior[1][0]` × that directions of
/// [`impostor_direction`], three of them dithered between
/// ([`impostor_corner`], [`impostor_pick`]); a caster reads the one that
/// weighs most.
pub const MATERIAL_IMPOSTOR: u32 = 4_194_304;

/// [`MaterialUniforms::mode`]`[3]` flag, on a lightmapped mesh: texture
/// slot 4 holds the lamps' baked light, the irradiance the still point,
/// spot and rectangle lights leave on each texel as [`pack_lamp`] stores
/// it, read at the second texture coordinates. The diffuse color takes it,
/// and the emission is the material's color alone.
pub const MATERIAL_BAKED_LAMPS: u32 = 8_388_608;

/// The most baked lamp light [`pack_lamp`] stores, in each channel.
pub const BAKED_LAMP_RANGE: f32 = 16.0;

/// Linear `light` (each channel `0` up to [`BAKED_LAMP_RANGE`]) as the
/// RGBM texel a baked lamp map holds: the colour over a shared scale in
/// alpha, so a dim texel keeps its precision.
pub fn pack_lamp(light: [f32; 3]) -> [u8; 4] {
    let l = light.map(|c| {
        if c.is_finite() {
            c.clamp(0.0, BAKED_LAMP_RANGE)
        } else {
            0.0
        }
    });
    let most = l[0].max(l[1]).max(l[2]) / BAKED_LAMP_RANGE;
    if most <= 0.0 {
        return [0; 4];
    }
    let m = (most * 255.0).ceil().clamp(1.0, 255.0);
    let k = 255.0 / (m / 255.0 * BAKED_LAMP_RANGE);
    let c = l.map(|c| (c * k + 0.5).min(255.0) as u8);
    [c[0], c[1], c[2], m as u8]
}

/// The light an RGBM `texel` ([`pack_lamp`]'s, read as unit floats) holds.
#[inline]
pub fn unpack_lamp(texel: [f32; 4]) -> [f32; 3] {
    let k = texel[3] * BAKED_LAMP_RANGE;
    [texel[0] * k, texel[1] * k, texel[2] * k]
}

/// The width of the environment atlas, uniform texture slot 5: the
/// prefiltered radiance of every direction, an equirectangular map per
/// roughness level, the level `k` map `ENV_WIDTH >> k` by
/// `ENV_WIDTH >> (k + 1)` texels at row `ENV_WIDTH - (ENV_WIDTH >> k)`.
pub const ENV_WIDTH: u32 = 256;
/// The atlas's height.
pub const ENV_HEIGHT: u32 = 256;
/// How many roughness levels the atlas holds: level `k` is the radiance
/// seen by a surface of roughness `k / (ENV_LEVELS - 1)`.
pub const ENV_LEVELS: u32 = 6;

/// How many cascades the directional light's shadow is split into. The
/// shadow atlas, texture slot 6, holds them as square tiles in a 2 × 2
/// block at its top left, nearest first, across then down, each texel a
/// [`pack_depth`]ed depth from the light; it is sampled through the
/// nearest sampler.
pub const SHADOW_CASCADES: usize = 4;

/// How many views of point and spot lights' shadows the atlas holds at
/// most: a spot's one, a point light's six cube faces. They are tiles a
/// half to a sixteenth of a cascade's edge in the two cascade tiles' room
/// below the cascades', each a view of the light map's shadow row
/// ([`SHADOW_VIEW_TEXELS`]).
pub const LOCAL_SHADOWS: usize = 32;

/// How many tiles the shadow atlas holds: the cascades', then the lights'.
pub const SHADOW_TILES: usize = SHADOW_CASCADES + LOCAL_SHADOWS;

macro_rules! as_bytes {
    ($ty:ty, $size:expr) => {
        impl $ty {
            /// Its size in bytes, as the shaders read it.
            pub const SIZE: usize = $size;

            /// Its bytes, little-endian 32-bit words in field order.
            pub fn write_to(&self, out: &mut [u8]) {
                const _: () = assert!(core::mem::size_of::<$ty>() == $size);
                let words: &[u32] = {
                    // SAFETY: the type is `repr(C)` of `f32` and `u32` fields
                    // and arrays only (asserted size, no padding, 4-aligned),
                    // so it is a valid `[u32; SIZE / 4]`.
                    unsafe {
                        core::slice::from_raw_parts((self as *const $ty).cast::<u32>(), $size / 4)
                    }
                };
                for (chunk, w) in out[..$size].chunks_exact_mut(4).zip(words) {
                    chunk.copy_from_slice(&w.to_le_bytes());
                }
            }

            /// The bytes of `items`, end to end, as [`write_to`](Self::write_to)
            /// writes each.
            #[cfg(target_endian = "little")]
            #[inline]
            pub fn as_bytes(items: &[Self]) -> &[u8] {
                // SAFETY: as in `write_to`, each item is a valid
                // `[u32; SIZE / 4]` with no padding, so the slice is
                // `len * SIZE` initialized bytes, borrowed as long as
                // `items`; on a little-endian target they are the words'
                // little-endian bytes.
                unsafe {
                    core::slice::from_raw_parts(items.as_ptr().cast::<u8>(), items.len() * $size)
                }
            }

            /// Its bytes appended to `out`, as [`write_to`](Self::write_to)
            /// writes them.
            #[inline]
            pub fn append_to(&self, out: &mut Vec<u8>) {
                Self::append_all(core::slice::from_ref(self), out);
            }

            /// The bytes of each of `items` appended to `out`, end to end,
            /// as [`write_to`](Self::write_to) writes one: a single copy on
            /// a little-endian target.
            #[inline]
            pub fn append_all(items: &[Self], out: &mut Vec<u8>) {
                #[cfg(target_endian = "little")]
                {
                    // SAFETY: as in `write_to`, each item is a valid
                    // `[u32; SIZE / 4]` with no padding, so the slice is
                    // `len * SIZE` initialized bytes; on a little-endian
                    // target they are the words' little-endian bytes.
                    let bytes = unsafe {
                        core::slice::from_raw_parts(
                            items.as_ptr().cast::<u8>(),
                            items.len() * $size,
                        )
                    };
                    out.extend_from_slice(bytes);
                }
                #[cfg(not(target_endian = "little"))]
                for item in items {
                    let start = out.len();
                    out.resize(start + $size, 0);
                    item.write_to(&mut out[start..]);
                }
            }

            /// It, read back from `bytes` as [`write_to`](Self::write_to)
            /// wrote it.
            pub fn read_from(bytes: &[u8]) -> Self {
                let mut words = [0u32; $size / 4];
                for (w, chunk) in words.iter_mut().zip(bytes[..$size].chunks_exact(4)) {
                    *w = u32::from_le_bytes([chunk[0], chunk[1], chunk[2], chunk[3]]);
                }
                // SAFETY: as in `write_to`: every bit pattern of the words is
                // a valid value of each `f32` and `u32` field.
                unsafe { core::mem::transmute::<[u32; $size / 4], $ty>(words) }
            }
        }
    };
}

as_bytes!(SceneVertex, 48);
as_bytes!(SceneInstance, 80);
as_bytes!(FrameUniforms, 1056);

impl Default for FrameUniforms {
    /// Every field zero: no lights.
    fn default() -> FrameUniforms {
        FrameUniforms::read_from(&[0; FrameUniforms::SIZE])
    }
}
as_bytes!(MaterialUniforms, 256);
as_bytes!(SkyUniforms, 176);
as_bytes!(AoUniforms, 192);
as_bytes!(PostUniforms, 160);
as_bytes!(TaaUniforms, 160);
as_bytes!(MotionUniforms, 144);
as_bytes!(DofUniforms, 112);
as_bytes!(OutlineUniforms, 96);
as_bytes!(ShaftUniforms, 656);
as_bytes!(SsrUniforms, 176);
as_bytes!(WaterUniforms, 480);
as_bytes!(GrassUniforms, 224);
as_bytes!(ParticleUniforms, 160);
as_bytes!(MotionBlurUniforms, 176);
as_bytes!(SplatUniforms, 64);
as_bytes!(TraceUniforms, 304);

/// The part of an instance's fade distance (`motion.w`) over which it
/// dithers out.
pub const FADE_BAND: f32 = 0.2;

/// Whether a fragment of an instance at `fade` ([`SceneInstance::fade`])
/// at `pixel` (from the target's top left, a pixel's centre at `+ 0.5`)
/// is kept: by a 4 × 4 ordered threshold, so a fading instance drops an
/// even share of its pixels rather than its whole self at once; a fade of
/// [`dither_band`] keeps the thresholds of its band.
#[inline]
pub fn dither_keeps(fade: f32, pixel: [f32; 2]) -> bool {
    if fade >= 1.0 {
        return true;
    }
    let (x, y) = (pixel[0] as u32 & 3, pixel[1] as u32 & 3);
    let a = x ^ y;
    let v = ((a & 1) << 3) | ((y & 1) << 2) | ((a >> 1) & 1) << 1 | ((y >> 1) & 1);
    if fade < 0.0 {
        let n = (-fade - 1.0).round() as u32;
        let (lo, hi) = (n / 17, n % 17);
        return lo <= v && v < hi;
    }
    fade > (v as f32 + 0.5) / 16.0
}

/// An instance's fade distance (`motion.w`) that keeps, instead, the 4 × 4
/// thresholds `lo ≤ v < hi` (each `0..=16`) at whatever distance: a
/// crossfade between two levels of a mesh, one drawn with the thresholds
/// the other drops.
#[inline]
pub fn dither_band(lo: u32, hi: u32) -> f32 {
    -(1.0 + (lo.min(16) * 17 + hi.min(16)) as f32)
}

/// How many of the 16 thresholds a fade of `fade` (`0..=1`) keeps: its
/// band's top, `0..hi` kept as [`dither_keeps`] keeps them.
#[inline]
pub fn dither_kept(fade: f32) -> u32 {
    (fade * 16.0 - 0.5).ceil().clamp(0.0, 16.0) as u32
}

impl SceneInstance {
    /// Whether a full mesh program drawn after [`SceneProgram::WholeMesh`]
    /// leaves it out, seen from `eye`: its tint opaque, it never fades or
    /// is nearer than its fade band by a margin, so every instance is drawn
    /// by one of the two however each rounds its distance.
    #[inline]
    pub fn drawn_before(&self, eye: [f32; 3]) -> bool {
        let at = self.motion[3];
        if self.color[3] <= 0.0 || at < 0.0 {
            return false;
        }
        let r = &self.rows;
        at == 0.0 || at - length(sub([r[0][3], r[1][3], r[2][3]], eye)) >= (FADE_BAND + 0.01) * at
    }

    /// How much of it is drawn seen from `eye`: `1.0` nearer than its fade
    /// band (or without a fade distance), down to `0.0` at the distance,
    /// by how far its origin is; or its [`dither_band`].
    #[inline]
    pub fn fade(&self, eye: [f32; 3]) -> f32 {
        let at = self.motion[3];
        if at < 0.0 {
            // A band of thresholds, at any distance.
            return at;
        }
        if at == 0.0 {
            return 1.0;
        }
        let r = &self.rows;
        let d = length(sub([r[0][3], r[1][3], r[2][3]], eye));
        ((at - d) / (FADE_BAND * at)).clamp(0.0, 1.0)
    }

    /// `p`, a point of the mesh, in the world.
    #[inline]
    pub fn place(&self, p: [f32; 3]) -> [f32; 3] {
        let r = &self.rows;
        core::array::from_fn(|i| r[i][0] * p[0] + r[i][1] * p[1] + r[i][2] * p[2] + r[i][3])
    }

    /// `p` where a frame `lag` behind the latest step draws it: its place
    /// less `lag` of the step's motion.
    #[inline]
    pub fn place_lagging(&self, p: [f32; 3], lag: f32) -> [f32; 3] {
        let w = self.place(p);
        core::array::from_fn(|i| w[i] - self.motion[i] * lag)
    }

    /// Whether the linear part mirrors: its determinant is negative.
    #[inline]
    pub fn mirrors(&self) -> bool {
        let r = &self.rows;
        let col = |j: usize| [r[0][j], r[1][j], r[2][j]];
        dot(col(0), cross(col(1), col(2))) < 0.0
    }

    /// `n`, a normal of the mesh, in the world, not normalized: the cofactor
    /// of the linear part applied to it, turned back out by a mirroring
    /// instance.
    #[inline]
    pub fn turn_normal(&self, n: [f32; 3]) -> [f32; 3] {
        let r = &self.rows;
        let col = |j: usize| [r[0][j], r[1][j], r[2][j]];
        let (c0, c1, c2) = (col(0), col(1), col(2));
        let (k0, k1, k2) = (cross(c1, c2), cross(c2, c0), cross(c0, c1));
        let side = if self.mirrors() { -1.0 } else { 1.0 };
        core::array::from_fn(|i| (k0[i] * n[0] + k1[i] * n[1] + k2[i] * n[2]) * side)
    }

    /// `t`, a tangent of the mesh with its handedness in `w`, in the world:
    /// the linear part applied to it, the handedness flipped by a mirroring
    /// instance.
    #[inline]
    pub fn turn_tangent(&self, t: [f32; 4]) -> [f32; 4] {
        let r = &self.rows;
        let side = if self.mirrors() { -1.0 } else { 1.0 };
        [
            r[0][0] * t[0] + r[0][1] * t[1] + r[0][2] * t[2],
            r[1][0] * t[0] + r[1][1] * t[1] + r[1][2] * t[2],
            r[2][0] * t[0] + r[2][1] * t[1] + r[2][2] * t[2],
            t[3] * side,
        ]
    }
}

impl FrameUniforms {
    /// Whether the frame draws into a picture past white: lit light and the
    /// sky as they are (exposed, not tone mapped), unlit colors as the
    /// light the curve takes to them, all tone mapped by the last post
    /// pass.
    #[inline]
    pub fn past_white(&self) -> bool {
        self.ambient[3] > 0.5
    }

    /// `p`, a world point, in clip space.
    #[inline]
    pub fn clip(&self, p: [f32; 3]) -> [f32; 4] {
        let m = &self.view_proj;
        core::array::from_fn(|i| m[i] * p[0] + m[4 + i] * p[1] + m[8 + i] * p[2] + m[12 + i])
    }
}

impl MaterialUniforms {
    /// Its shading.
    #[inline]
    pub fn shading(&self) -> Shading {
        let code = self.mode[0];
        if code > 2.5 {
            Shading::Glass
        } else if code > 1.5 {
            Shading::Sprite
        } else if code > 0.5 {
            Shading::Unlit
        } else {
            Shading::Lit
        }
    }

    /// Its alpha mode.
    #[inline]
    pub fn alpha(&self) -> Alpha {
        let code = self.mode[1];
        if code > 1.5 {
            Alpha::Blend
        } else if code > 0.5 {
            Alpha::Mask
        } else {
            Alpha::Opaque
        }
    }

    /// Its flags.
    #[inline]
    pub fn flags(&self) -> u32 {
        self.mode[3] as u32
    }
}

mod decal;
mod glass;
mod grass;
mod hooks;
mod impostor;
mod lines;
mod particles;
mod post;
mod screen;
mod shade;
mod splats;
mod sun_field;
mod sway;
mod trace;
mod water;

pub use decal::{affine_inverse, shade_decal};
pub use glass::{
    BLUR_LEVELS, blur_atlas_size, glass_blurs, shade_behind, shade_behind_blur, shade_glass,
};
pub use grass::{GrassVertex, grass_tile, grass_vertex, shade_grass};
pub use hooks::{CpuHooks, HOOK_PARAMS, HOOKED_MATERIAL_SIZE, HookPoint, Hooked, SurfaceHooks};
pub use impostor::{
    IMPOSTOR_MIN_VIEWS, ImpostorCorner, eye_of, impostor_basis, impostor_corner,
    impostor_direction, impostor_dominant, impostor_grid, impostor_pick, impostor_tile_uv,
    impostor_views,
};
pub use lines::{
    LINE_QUAD, LINE_SCREEN, LINE_WORLD, LineVertex, line_segment, line_vertex, screen_quad,
    screen_segment, shade_line,
};
pub use particles::{
    MIN_PARTICLE_PIXELS, PARTICLE_CHUNK, PARTICLE_WIND_SPEED, PARTICLES_NEVER_STOP, ParticleVertex,
    particle_chunk, particle_vertex, shade_particle,
};
pub use post::{
    DOF_TAPS, MOTION_BLUR_TAPS, MOTION_TILE_TAPS, shade_bloom_down, shade_bloom_up, shade_dof,
    shade_dof_down, shade_dof_gather, shade_froxel_sum, shade_meter, shade_motion_blur,
    shade_motion_near, shade_motion_streak, shade_motion_tile, shade_outline, shade_post,
    shade_shaft_march, shade_shafts, shade_taa,
};
pub use screen::{
    AO_LEVEL_SLOTS, AO_LEVELS, AO_REACH, SSR_LEVEL_SLOTS, SSR_LEVELS, shade_ao, shade_ao_blur,
    shade_ao_depth_down, shade_gi, shade_sky, shade_ssr, shade_ssr_depth_down, sky_radiance,
};
pub use splats::{
    SPLAT_DILATION, SPLAT_LEAST_ALPHA, SPLAT_LEAST_CAST, SPLAT_MAX_RADIUS, SPLAT_REACH,
    SplatUniforms, SplatVertex, shade_splat, shade_splat_depth, splat_instance, splat_seed,
    splat_vertex, splat_vertex_above,
};
pub use sun_field::{
    FieldTexel, SUN_FIELD_MASK_SLOT, SUN_FIELD_MOST_WIDTH, SUN_FIELD_REACH, SUN_FIELD_SPLIT,
    SUN_FIELD_STEP_SLOTS, SUN_FIELD_WIDEST, SunEdge, pack_sun_field, sun_field_edge,
    sun_field_offset, sun_field_width, sun_from_field,
};
pub use sway::{Bend, bend_normal, sway, sway_in, sway_reach};
pub use trace::{
    LIGHTMAP_BAKED_SLOT, LIGHTMAP_POINT_SLOTS, LIGHTMAP_RAYS, PROBE_CLEARED, PROBE_INFO_ROWS,
    PROBE_INFO_SLOT, PROBE_KEPT, PROBE_LIST_SLOT, PROBE_MAX_BATCH, PROBE_MAX_RAYS, PROBE_RAYS_SLOT,
    PROBE_READ_SLOT, PROBE_STATE_ROWS, PROBE_STATE_TEXELS, TRACE_ALBEDO_SLOT, TRACE_DIMS,
    TRACE_FILTER_SLOT, TRACE_HISTORY_SLOT, TRACE_LEAF, TRACE_MAX_BOUNCES, TRACE_MAX_PASSES,
    TRACE_MAX_TRIANGLES, TRACE_NODE_TEXELS, TRACE_NORMAL_SLOT, TRACE_STEPS, TRACE_TRIANGLE_TEXELS,
    TRACE_WIDTH, TRACE_WORLD_SLOT, TraceUniforms, VERTEX_OCCLUSION_WIDTH, bake_sample, probe_ray,
    probe_seed, probe_texel, shade_lightmap_bake, shade_lightmap_dilate, shade_lightmap_field,
    shade_lightmap_lamp, shade_lightmap_mask, shade_lightmap_pack, shade_probe_gather,
    shade_probe_pack, shade_probe_trace, shade_trace, shade_trace_filter, shade_trace_guide,
    shade_trace_show, trace_enter, trace_frame, trace_held, trace_luminance, trace_meet,
    trace_path, trace_pcg, trace_random, trace_ray, vertex_occlusion_uv,
};
pub use water::{
    shade_water, shade_water_filter, shade_water_trace, water_normal, water_swell, water_vertex,
};

pub use shade::{
    KERNEL_RING, KERNEL_TAPS, MOTION_RANGE, MeshFragment, SceneTextures, ShadowTile, cascade_tint,
    cluster_entry, cluster_span, cube_face, disc, env_atlas_uv, env_brdf, env_direction_uv,
    faces_away, kernel_tap, kernel_turn, light_texel, light_visibility, motion_texel, pack_depth,
    pack_motion, read_motion, rect_lit, reveal_keep, sh_irradiance, shade_depth,
    shade_depth_hooked, shade_mesh, shade_mesh_hooked, shade_motion, shade_world_depth,
    shadow_cascade, shadow_view_texel, shadow_visibility, tone_curve, tonemap, unpack_depth,
    unpack_motion, untonemap,
};

#[inline]
pub(crate) fn add(a: [f32; 3], b: [f32; 3]) -> [f32; 3] {
    [a[0] + b[0], a[1] + b[1], a[2] + b[2]]
}

#[inline]
pub(crate) fn sub(a: [f32; 3], b: [f32; 3]) -> [f32; 3] {
    [a[0] - b[0], a[1] - b[1], a[2] - b[2]]
}

#[inline]
pub(crate) fn scale(a: [f32; 3], s: f32) -> [f32; 3] {
    [a[0] * s, a[1] * s, a[2] * s]
}

#[inline]
pub(crate) fn dot(a: [f32; 3], b: [f32; 3]) -> f32 {
    a[0] * b[0] + a[1] * b[1] + a[2] * b[2]
}

#[inline]
pub(crate) fn cross(a: [f32; 3], b: [f32; 3]) -> [f32; 3] {
    [
        a[1] * b[2] - a[2] * b[1],
        a[2] * b[0] - a[0] * b[2],
        a[0] * b[1] - a[1] * b[0],
    ]
}

#[inline]
pub(crate) fn length(a: [f32; 3]) -> f32 {
    dot(a, a).sqrt()
}

/// `a` scaled to unit length; the zero vector stays zero.
#[inline]
pub fn normalize(a: [f32; 3]) -> [f32; 3] {
    let len = length(a);
    if len > 0.0 { scale(a, 1.0 / len) } else { a }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn two_bands_split_a_fades_pixels_between_them() {
        let pixels: Vec<[f32; 2]> = (0..16)
            .map(|k| [(k % 4) as f32 + 0.5, (k / 4) as f32 + 0.5])
            .collect();
        for fade in [0.0, 0.3, 0.5, 0.97, 1.0] {
            let hi = dither_kept(fade);
            // A band of the thresholds a fade keeps keeps what it does.
            for p in &pixels {
                assert_eq!(dither_keeps(dither_band(0, hi), *p), dither_keeps(fade, *p));
            }
            for cut in 0..=16 {
                let (finer, coarser) = (dither_band(0, cut.min(hi)), dither_band(cut, hi));
                for p in &pixels {
                    let (a, b) = (dither_keeps(finer, *p), dither_keeps(coarser, *p));
                    assert!(!(a && b), "{fade} {cut}");
                    assert_eq!(a || b, dither_keeps(fade, *p), "{fade} {cut}");
                }
            }
        }
        let mut i = SceneInstance::default();
        i.motion[3] = dither_band(3, 9);
        assert_eq!(i.fade([100.0, 0.0, 0.0]), dither_band(3, 9));
    }

    #[test]
    fn a_skinned_vertex_packs_and_blends_its_joints() {
        let base = SceneVertex {
            position: [1.0, 0.0, 0.0],
            normal: [0.0, 1.0, 0.0],
            uv: [0.25, 0.75],
            tangent: [1.0, 0.0, 0.0, 1.0],
        };
        let v = SkinnedVertex::new(base, [3, 1, 0, 0], [0.75, 0.25, 0.0, 0.0]);
        let mut bytes = [0u8; SkinnedVertex::SIZE];
        v.write_to(&mut bytes);
        let v = SkinnedVertex::read_from(&bytes);
        assert_eq!(v.joint_indices(), [3, 1, 0, 0]);
        let w = v.joint_weights();
        assert!((w[0] - 0.75).abs() < 1e-4 && (w[1] - 0.25).abs() < 1e-4);
        // Joint 3 lifts by 4, joint 1 turns a quarter about z.
        let mut palette = vec![[0.0f32; 4]; MAX_JOINTS * 3];
        for j in 0..MAX_JOINTS {
            palette[j * 3] = [1.0, 0.0, 0.0, 0.0];
            palette[j * 3 + 1] = [0.0, 1.0, 0.0, 0.0];
            palette[j * 3 + 2] = [0.0, 0.0, 1.0, 0.0];
        }
        palette[3 * 3 + 1][3] = 4.0;
        palette[3] = [0.0, -1.0, 0.0, 0.0];
        palette[4] = [1.0, 0.0, 0.0, 0.0];
        let moved = skin_vertex(&v, &palette);
        let p = moved.position;
        assert!(
            (p[0] - 0.75).abs() < 1e-4 && (p[1] - 3.25).abs() < 1e-4,
            "{p:?}"
        );
        assert_eq!(moved.uv, [0.25, 0.75]);
    }

    #[test]
    fn the_layouts_round_trip_through_their_bytes() {
        let instance = SceneInstance {
            rows: [
                [1.0, 2.0, 3.0, 4.0],
                [5.0, 6.0, 7.0, 8.0],
                [9.0, 10.0, 11.0, 12.0],
            ],
            color: [0.1, 0.2, 0.3, 1.0],
            motion: [0.5, -0.5, 0.25, 0.0],
        };
        let mut bytes = [0u8; SceneInstance::SIZE];
        instance.write_to(&mut bytes);
        assert_eq!(SceneInstance::read_from(&bytes), instance);
        assert_eq!(&bytes[12..16], &4.0f32.to_le_bytes(), "row 0's translation");
        let schema_bytes =
            |s: InstanceSchema| s.attributes.iter().map(|a| a.format.size()).sum::<usize>();
        assert_eq!(schema_bytes(VERTEX_SCHEMA), SceneVertex::SIZE);
        assert_eq!(schema_bytes(INSTANCE_SCHEMA), SceneInstance::SIZE);
        for program in SceneProgram::ALL {
            assert_eq!(
                schema_bytes(program.vertex_schema()),
                program.vertex_size(),
                "{program:?}"
            );
            assert_eq!(SceneProgram::of_variant(program as u32), Some(program));
            assert_eq!(program.with_extra().skinned(), program.skinned());
            assert_eq!(program.with_extra().casts(), program.casts());
        }
        let extra = VertexExtra::new([0.25, -2.0], [1.0, 0.5, 0.0, 2.0]);
        let mut bytes = [0u8; VertexExtra::SIZE];
        extra.write_to(&mut bytes);
        let back = VertexExtra::read_from(&bytes);
        assert_eq!(back, extra);
        assert_eq!(back.uv1, [0.25, -2.0]);
        let c = back.rgba();
        assert!(c[0] == 1.0 && (c[1] - 0.5).abs() < 1e-4 && c[2] == 0.0 && c[3] == 1.0);
        assert_eq!(VertexExtra::default().rgba(), [1.0; 4]);
    }

    /// A box scaled flat keeps its top face's normal pointing up.
    #[test]
    fn a_normal_follows_the_inverse_transpose() {
        let flat = SceneInstance {
            rows: [
                [4.0, 0.0, 0.0, 0.0],
                [0.0, 0.5, 0.0, 0.0],
                [0.0, 0.0, 1.0, 0.0],
            ],
            color: [1.0; 4],
            motion: [0.0; 4],
        };
        let tilted = normalize(flat.turn_normal(normalize([1.0, 1.0, 0.0])));
        // Squashed in y and stretched in x, the slope's normal turns toward y.
        assert!(tilted[1] > 0.99, "{tilted:?}");
    }

    /// A mirrored instance keeps its normals pointing out of the surface
    /// and flips its bitangents' handedness.
    #[test]
    fn a_mirror_keeps_normals_outward() {
        let mirror = SceneInstance {
            rows: [
                [-1.0, 0.0, 0.0, 0.0],
                [0.0, 1.0, 0.0, 0.0],
                [0.0, 0.0, 1.0, 0.0],
            ],
            color: [1.0; 4],
            motion: [0.0; 4],
        };
        assert!(mirror.mirrors());
        assert_eq!(mirror.turn_normal([1.0, 0.0, 0.0]), [-1.0, 0.0, 0.0]);
        assert_eq!(
            mirror.turn_tangent([0.0, 0.0, 1.0, 1.0]),
            [0.0, 0.0, 1.0, -1.0]
        );
    }
}
