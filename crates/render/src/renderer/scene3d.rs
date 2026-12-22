//! The renderer's 3D scene API: frames handed to scene slots, uploaded meshes,
//! and the scene draws of the stream resolved to images of their targets.

use viso_gpu::GpuBackend;

use super::{PassTarget, Renderer, SegmentKind};
use crate::primitive::{Primitive, SceneSlot};
use crate::scene::bounds::Bounds;
use crate::scene::ingest::Instance;
use crate::scene3d::model::ModelAsset;
use crate::scene3d::{Lane, Look};
use crate::scene3d::{
    Material, MaterialId, MeshId, SceneFrame, SceneModel, SceneStats, SceneVertex, SkinnedVertex,
    VertexExtra,
};

/// The largest scene target edge, in pixels.
const MAX_TARGET: u32 = 8192;

impl Renderer {
    /// The scene lane, made by the first scene.
    ///
    /// # Panics
    ///
    /// Where scenes are not linked for this renderer's backend
    /// ([`scene3d::link_for`](crate::scene3d::link_for)).
    fn lane(&mut self) -> &mut dyn Lane {
        if self.scene3d.is_none() {
            let mut lane = crate::scene3d::make_lane(self.backend, self.surface_format).expect(
                "a renderer draws scenes once `scene3d::link_for` links them for its backend",
            );
            if let Some(bytes) = self.scene_budget {
                lane.set_upload_budget(bytes);
            }
            if self.scene_settled {
                lane.set_settled(true);
            }
            self.scene3d = Some(lane);
        }
        self.scene3d.as_deref_mut().expect("made above")
    }

    /// Hand `frame` to the scene in `slot`, taking back the frame the slot
    /// held (empty for a new slot) in its place: refill that one for the next
    /// frame, so a steady scene neither copies nor allocates. A frame whose
    /// batches the device read where they lie comes back only once it is
    /// done with them: until then the slot hands back an earlier frame it is
    /// done with, or an empty one, so every field is to be written again.
    ///
    /// The next upload that draws the slot renders the new frame. Its
    /// [`SceneDraw`](crate::SceneDraw) must carry a new revision so the rect
    /// it composites into redraws.
    pub fn swap_scene(&mut self, slot: SceneSlot, frame: &mut SceneFrame) {
        self.lane().swap(slot, frame);
    }

    /// Free the scene in `slot`: its frame, targets and buffers.
    pub fn release_scene<B: GpuBackend>(&mut self, backend: &mut B, slot: SceneSlot) {
        let lane = self.scene3d.as_mut();
        if let Some(color) = lane.and_then(|lane| lane.release(backend, slot)) {
            self.release_texture(backend, color);
        }
    }

    /// Upload a mesh of `vertices` and counter-clockwise triangle `indices`
    /// for scenes to draw by the returned id.
    pub fn create_scene_mesh<B: GpuBackend>(
        &mut self,
        backend: &mut B,
        vertices: &[SceneVertex],
        indices: &[u32],
    ) -> MeshId {
        self.lane().create_mesh(backend, vertices, None, indices)
    }

    /// Upload a skinned mesh of `vertices` in their bind pose and
    /// counter-clockwise triangle `indices`, for scenes to draw by the
    /// returned id with [`SceneFrame::push_skinned`]. Released like any
    /// mesh, with [`release_scene_mesh`](Self::release_scene_mesh).
    pub fn create_scene_skinned_mesh<B: GpuBackend>(
        &mut self,
        backend: &mut B,
        vertices: &[SkinnedVertex],
        indices: &[u32],
    ) -> MeshId {
        self.lane()
            .create_skinned_mesh(backend, vertices, None, indices)
    }

    /// [`create_scene_mesh`](Self::create_scene_mesh) of vertices that each
    /// carry their extra in `extras`, by index (the default past its end): a
    /// second texture coordinate set the material's maps may read and a
    /// color multiplying its base color. Each vertex takes 64 bytes rather
    /// than 48, and only such a mesh's draws read them.
    pub fn create_scene_mesh_extra<B: GpuBackend>(
        &mut self,
        backend: &mut B,
        vertices: &[SceneVertex],
        extras: &[VertexExtra],
        indices: &[u32],
    ) -> MeshId {
        self.lane()
            .create_mesh(backend, vertices, Some(extras), indices)
    }

    /// [`create_scene_skinned_mesh`](Self::create_scene_skinned_mesh) of
    /// vertices that each carry their extra in `extras`, as
    /// [`create_scene_mesh_extra`](Self::create_scene_mesh_extra)'s do: 80
    /// bytes a vertex rather than 64.
    pub fn create_scene_skinned_mesh_extra<B: GpuBackend>(
        &mut self,
        backend: &mut B,
        vertices: &[SkinnedVertex],
        extras: &[VertexExtra],
        indices: &[u32],
    ) -> MeshId {
        self.lane()
            .create_skinned_mesh(backend, vertices, Some(extras), indices)
    }

    /// Have still mesh `mesh` occlude, under
    /// [`SceneFrame::occlusion_culling`], by triangle `indices` over
    /// `positions` (in its own space), which must lie inside it: a few
    /// triangles standing in for a large mesh's many. A mesh of up to a
    /// thousand triangles occludes by its own until given others; `None`
    /// has it occlude by nothing. `false`, and nothing changed, for a mesh
    /// not uploaded or skinned, or triangles none or past the positions.
    pub fn set_scene_mesh_occluder(
        &mut self,
        mesh: MeshId,
        occluder: Option<(&[[f32; 3]], &[u32])>,
    ) -> bool {
        self.scene3d
            .as_mut()
            .is_some_and(|lane| lane.set_mesh_occluder(mesh, occluder))
    }

    /// Give still mesh `mesh` simpler `levels` (made by
    /// [`scene3d::lods`](crate::scene3d::lods) or
    /// [`scene3d::simplify`](crate::scene3d::simplify)), drawn under
    /// [`SceneFrame::lod_pixels`] where an instance is small enough on
    /// screen; replacing any it had, none for `&[]`. They share its
    /// vertices, each its own triangles, and go with it. `false`, and
    /// nothing changed, for a built-in shape, a mesh not uploaded or
    /// skinned, or a level without a triangle or with an index past its
    /// vertices.
    pub fn set_scene_mesh_lods<B: GpuBackend>(
        &mut self,
        backend: &mut B,
        mesh: MeshId,
        levels: &[crate::scene3d::Simplified],
    ) -> bool {
        let levels: Vec<(&[u32], f32)> = levels.iter().map(|l| (&l.indices[..], l.error)).collect();
        self.scene3d
            .as_mut()
            .is_some_and(|lane| lane.set_mesh_lods(backend, mesh, &levels))
    }

    /// Destroy a mesh [`create_scene_mesh`](Self::create_scene_mesh)
    /// uploaded. Its id may be handed out again; a frame that still names it
    /// draws whatever mesh holds the id then.
    pub fn release_scene_mesh<B: GpuBackend>(&mut self, backend: &mut B, mesh: MeshId) {
        if let Some(lane) = &mut self.scene3d {
            lane.release_mesh(backend, mesh);
        }
    }

    /// Make a material for scenes to draw instances in with
    /// [`SceneFrame::push_with`].
    pub fn create_scene_material<B: GpuBackend>(
        &mut self,
        backend: &mut B,
        material: &Material,
    ) -> MaterialId {
        self.lane()
            .create_material(backend, Look::Plain(material))
            .expect("a plain material is always made")
    }

    /// Make a material drawing `material` with `maps` over the first
    /// texture coordinates; it owns the images it uploads, destroyed with
    /// it by [`release_scene_material`](Self::release_scene_material).
    /// `None` where an image is empty or does not decode on the device.
    pub fn create_scene_material_mapped<B: GpuBackend>(
        &mut self,
        backend: &mut B,
        material: &Material,
        maps: &crate::scene3d::MaterialMaps,
    ) -> Option<MaterialId> {
        self.lane()
            .create_material(backend, Look::Mapped(material, maps))
    }

    /// Make `impostor`'s quad and its material (`material`'s surface, its
    /// base color tinting the pictures), for scenes to draw the mesh it was
    /// baked from far away with [`SceneFrame::push_with`], placed as that
    /// mesh would be: the quad turns to face the eye, painted from the
    /// pictures nearest its direction, and lit as any surface. The
    /// material owns the atlases; release the mesh and the material as
    /// any. `None` where an atlas does not decode on the device.
    pub fn create_scene_impostor<B: GpuBackend>(
        &mut self,
        backend: &mut B,
        impostor: &crate::scene3d::Impostor,
        material: &Material,
    ) -> Option<(MeshId, MaterialId)> {
        self.lane().create_impostor(backend, impostor, material)
    }

    /// Draw `mesh` by `impostor` (a quad
    /// [`create_scene_impostor`](Self::create_scene_impostor) made of it)
    /// past its simpler levels: where the impostor's
    /// [`error`](crate::scene3d::Impostor::error) is within the frame's
    /// [`lod_pixels`](crate::scene3d::SceneFrame::lod_pixels), an instance
    /// of `mesh` is drawn by the quad in the impostor's material,
    /// crossfading in from its coarsest level as a level does; `None` to
    /// stop. `false`, and nothing changed, for a built-in, skinned or
    /// level mesh, or an `impostor` that is not one. The impostor stays the
    /// caller's to release; released, `mesh` is drawn by its levels again.
    pub fn set_scene_mesh_impostor(&mut self, mesh: MeshId, impostor: Option<MeshId>) -> bool {
        self.scene3d
            .as_mut()
            .is_some_and(|lane| lane.set_mesh_impostor(mesh, impostor))
    }

    /// Make a material drawing `terrain`'s layers mixed by its splat map,
    /// for scenes to draw ground meshes in with [`SceneFrame::push_with`];
    /// it owns the images it uploads, destroyed with it by
    /// [`release_scene_material`](Self::release_scene_material). `None`
    /// where an image is empty or does not decode on the device.
    pub fn create_scene_terrain<B: GpuBackend>(
        &mut self,
        backend: &mut B,
        terrain: &crate::scene3d::Terrain,
    ) -> Option<MaterialId> {
        self.lane().create_material(backend, Look::Terrain(terrain))
    }

    /// Make a material drawing `river`'s flowing water, for scenes to draw
    /// a river's or a stream's mesh in with [`SceneFrame::push_with`]; it
    /// owns the images it uploads, destroyed with it by
    /// [`release_scene_material`](Self::release_scene_material). `None`
    /// where an image is empty or does not decode on the device.
    pub fn create_scene_river<B: GpuBackend>(
        &mut self,
        backend: &mut B,
        river: &crate::scene3d::River,
    ) -> Option<MaterialId> {
        self.lane().create_material(backend, Look::River(river))
    }

    /// Make a material drawing `particles` wherever a frame pushes a
    /// [`ParticleEmitter`](crate::scene3d::ParticleEmitter) of it; it owns
    /// its flipbook, destroyed with it by
    /// [`release_scene_material`](Self::release_scene_material). `None`
    /// where the flipbook does not decode on the device.
    pub fn create_scene_particles<B: GpuBackend>(
        &mut self,
        backend: &mut B,
        particles: &crate::scene3d::Particles,
    ) -> Option<MaterialId> {
        self.lane()
            .create_material(backend, Look::Particles(particles))
    }

    /// Make a material drawing the cloud of `splats` wherever a frame pushes
    /// it with [`SceneFrame::push_splats`], held on the device as one
    /// instance a splat until [`release_scene_material`](Self::release_scene_material);
    /// `None` for no splats. Its colors are seen from the eye by its
    /// higher harmonics where it has them (as many as its splats), worked
    /// out with each sort on the CPU.
    pub fn create_scene_splats<B: GpuBackend>(
        &mut self,
        backend: &mut B,
        splats: &crate::scene3d::Splats,
    ) -> Option<MaterialId> {
        self.lane().create_material(backend, Look::Splats(splats))
    }

    /// Make a material laying `decal` over what lies inside the boxes a
    /// frame pushes it in with [`SceneFrame::push_decal`]; it owns its
    /// images, destroyed with it by
    /// [`release_scene_material`](Self::release_scene_material). `None`
    /// where an image is empty or does not decode on the device.
    pub fn create_scene_decal<B: GpuBackend>(
        &mut self,
        backend: &mut B,
        decal: &crate::scene3d::Decal,
    ) -> Option<MaterialId> {
        self.lane().create_material(backend, Look::Decal(decal))
    }

    /// Make the material [`SceneFrame::push_silhouette_shadow`] lays
    /// `silhouette`'s picture on the ground in: unlit, blended, its
    /// coverage the picture's; it owns the picture, destroyed with it by
    /// [`release_scene_material`](Self::release_scene_material). `None`
    /// where the picture does not upload.
    ///
    /// [`SceneFrame::push_silhouette_shadow`]: crate::scene3d::SceneFrame::push_silhouette_shadow
    pub fn create_scene_silhouette<B: GpuBackend>(
        &mut self,
        backend: &mut B,
        silhouette: &crate::scene3d::Silhouette,
    ) -> Option<MaterialId> {
        let material = Material {
            base_color: viso_math::LinearStraight::new(1.0, 1.0, 1.0, 1.0),
            alpha: crate::scene3d::AlphaMode::Blend,
            unlit: true,
            ..Material::default()
        };
        let maps = crate::scene3d::MaterialMaps {
            color: Some(silhouette.image.clone()),
            ..Default::default()
        };
        self.lane()
            .create_material(backend, Look::Mapped(&material, &maps))
    }

    /// Make a material drawing `interior`'s facade with rooms behind its
    /// windows, for scenes to draw building meshes in with
    /// [`SceneFrame::push_with`]; it owns the images it uploads, destroyed
    /// with it by [`release_scene_material`](Self::release_scene_material).
    /// `None` where an image is empty or does not decode on the device.
    pub fn create_scene_interior<B: GpuBackend>(
        &mut self,
        backend: &mut B,
        interior: &crate::scene3d::Interior,
    ) -> Option<MaterialId> {
        self.lane()
            .create_material(backend, Look::Interior(interior))
    }

    /// Have `material` call `hooks` where its fragments are shaded: its
    /// base color, its cut, its normal, its roughness and metalness, its
    /// emission each given to the hook that changes it, the rest of its
    /// shading and all of its lighting as they were, its shadow cut where
    /// its fragments are. Programs are made for each set of hooks on its
    /// first draw, and kept; materials with the same hooks share them.
    /// `false`, and nothing changed, for a material drawn by a program of
    /// its own (particles, a decal, lines or glass) or none.
    pub fn hook_scene_material<B: GpuBackend>(
        &mut self,
        backend: &mut B,
        material: MaterialId,
        hooks: &crate::scene3d::MaterialHooks,
    ) -> bool {
        self.scene3d
            .as_mut()
            .is_some_and(|lane| lane.hook_material(backend, material, hooks))
    }

    /// Set the parameters of `material`'s hooks to `hooks`' (whose hooks
    /// must be those it calls); `false` for a material without hooks.
    pub fn set_scene_material_params<B: GpuBackend>(
        &mut self,
        backend: &mut B,
        material: MaterialId,
        hooks: &crate::scene3d::MaterialHooks,
    ) -> bool {
        self.scene3d
            .as_mut()
            .is_some_and(|lane| lane.set_hook_params(backend, material, hooks))
    }

    /// Destroy a material [`create_scene_material`](Self::create_scene_material)
    /// made. Its id may be handed out again; a frame that still names it
    /// draws in whatever material holds the id then. A built-in material
    /// stays.
    pub fn release_scene_material<B: GpuBackend>(&mut self, backend: &mut B, material: MaterialId) {
        if let Some(lane) = &mut self.scene3d {
            lane.release_material(backend, material);
        }
    }

    /// Upload `asset`'s geometry, materials and images for scenes to draw
    /// with [`SceneFrame::push_model`]. The asset may be let go of
    /// afterwards: the model keeps only its rig.
    pub fn create_scene_model<B: GpuBackend>(
        &mut self,
        backend: &mut B,
        asset: &ModelAsset,
    ) -> SceneModel {
        self.lane().create_model(backend, asset)
    }

    /// Destroy what [`create_scene_model`](Self::create_scene_model)
    /// uploaded for `model`. A frame that still draws it draws whatever
    /// takes its meshes' and materials' ids next.
    pub fn release_scene_model<B: GpuBackend>(&mut self, backend: &mut B, model: &SceneModel) {
        if let Some(lane) = &mut self.scene3d {
            lane.release_model(backend, model);
        }
    }

    /// The scene lane's counters since they were last taken.
    pub fn take_scene_stats(&mut self) -> SceneStats {
        self.scene3d
            .as_mut()
            .map(|lane| lane.take_stats())
            .unwrap_or_default()
    }

    /// Bounds the bytes of retained groups new to the device a frame
    /// uploads ([`UPLOAD_BUDGET`](crate::scene3d::UPLOAD_BUDGET) unless
    /// set); the first group of a frame is uploaded whatever its size. One
    /// held back draws its stand-in until a later frame uploads it.
    pub fn set_scene_upload_budget(&mut self, bytes: usize) {
        self.scene_budget = Some(bytes);
        if let Some(lane) = &mut self.scene3d {
            lane.set_upload_budget(bytes);
        }
    }

    /// Draws each scene frame whole when `settled`, as a recording or a
    /// golden wants it: every retained group it names uploaded whatever the
    /// budget, and a sky turned from those lit by before lit by its own
    /// light, made at once rather than off the frame.
    pub fn set_scene_settled(&mut self, settled: bool) {
        self.scene_settled = settled;
        if let Some(lane) = &mut self.scene3d {
            lane.set_settled(settled);
        }
    }

    /// Sizing and fill the scene of every scene draw among `primitives`.
    pub(super) fn place_scenes<B: GpuBackend>(
        &mut self,
        backend: &mut B,
        primitives: &[Primitive],
    ) {
        if self.scene3d.is_none() {
            return;
        }
        let max = backend.caps().max_texture_size.clamp(1, MAX_TARGET);
        let surface = super::physical_size(self.surface_size, self.scale);
        let scale = self.scale;
        for prim in primitives {
            if let Primitive::Scene(draw) = prim
                && let Some(retired) = self
                    .scene3d
                    .as_mut()
                    .and_then(|lane| lane.place(backend, draw, scale, max, surface))
            {
                self.release_texture(backend, retired);
            }
        }
    }

    /// Whether a draw into the surface follows draw `at`.
    pub(super) fn draws_over(&self, at: usize) -> bool {
        self.draws[at + 1..]
            .iter()
            .any(|seg| seg.target == PassTarget::Main && seg.count > 0)
    }

    /// The surface draw a scene renders straight into the surface in place
    /// of, and the scene's slot: the last surface draw that is one scene's
    /// whole picture, upright, unclipped and untinted over the whole surface
    /// of `viewport`, drawn nowhere else, on a frame drawn whole into the
    /// drawable. A frame drawn into the working target (one encoded, or one
    /// kept for a drawable that keeps nothing) composites the scene instead.
    /// What the surface draws before it lies under it.
    pub(super) fn direct_scene(
        &self,
        viewport: [f32; 2],
        whole: bool,
        views: bool,
    ) -> Option<(usize, usize)> {
        let lane = self.scene3d.as_deref()?;
        let into_work = self
            .output
            .as_ref()
            .is_some_and(|o| o.encodes() || self.keep_frame);
        if !whole || into_work || !self.backdrop_captures.is_empty() {
            return None;
        }
        let size = super::physical_size(viewport, self.scale);
        let texture_of = |bind_group| {
            self.texture_bindings
                .iter()
                .find(|tb| tb.bind_group == bind_group)
                .map(|tb| tb.texture)
        };
        // A draw through a texture table samples each instance's entry.
        let image_of = |bind_group, at: usize| match self.texture_tables.is_table(bind_group) {
            true => self
                .texture_tables
                .texture(bind_group, self.image_scratch.get(at)?.slot as u32),
            false => texture_of(bind_group),
        };
        let images = self.draws.iter().flat_map(|seg| {
            let (bind_group, count) = match seg.kind {
                SegmentKind::Image { bind_group } | SegmentKind::Erase { bind_group, .. } => {
                    (Some(bind_group), seg.count)
                }
                SegmentKind::ColorTransform { bind_group } => (Some(bind_group), 1),
                _ => (None, 0),
            };
            (seg.start..seg.start + count).filter_map(move |at| image_of(bind_group?, at as usize))
        });
        self.draws
            .iter()
            .enumerate()
            .rev()
            .filter(|(_, seg)| seg.target == PassTarget::Main)
            .find_map(|(at, seg)| {
                let SegmentKind::Image { bind_group } = seg.kind else {
                    return None;
                };
                if seg.count != 1
                    || !self.transforms.place(seg.space.slot).is_identity()
                    || self.transforms.clip(seg.space, seg.clip).is_some()
                    || self.transforms.rounds(seg.space, true) != [None; 2]
                {
                    return None;
                }
                let q = self.image_scratch.get(seg.start as usize)?;
                let whole = q.rect_pos == [0.0; 2]
                    && q.rect_size == viewport
                    && q.color == [1.0; 4]
                    && q.mask_radius == [0.0; 4]
                    && q.turn == [1.0, 0.0];
                let texture = image_of(bind_group, seg.start as usize).filter(|_| whole)?;
                if images.clone().filter(|&t| t == texture).count() != 1 {
                    return None;
                }
                let slot = lane.direct_slot(texture, size, self.surface_format, views)?;
                Some((at, slot))
            })
    }

    /// `prim`'s one instance with `fold` applied and its bounds, a scene
    /// draw resolved to the image of its target, or `None` for a kind that is
    /// not one instance in one store.
    pub(super) fn leaf_instance(&self, prim: &Primitive, fold: f32) -> Option<(Instance, Bounds)> {
        match prim {
            Primitive::Scene(draw) => {
                let (image, key) = self.scene3d.as_deref()?.image(draw)?;
                Some(Instance::image(&image, key, fold))
            }
            _ => {
                let (mut instance, bounds) = Instance::of(prim, fold)?;
                if let (Instance::Image(image, _), Some(peak)) =
                    (&mut instance, self.light_of(prim))
                {
                    image.tone = self.tone(peak);
                }
                Some((instance, bounds))
            }
        }
    }
}
