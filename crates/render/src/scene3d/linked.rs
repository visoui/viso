//! The scene lane as the renderer reaches it: through a table made for
//! each backend [`link_for`] links, so an app that draws no scene links
//! none of the lane, its programs or what it uploads.

use std::any::{Any, TypeId};
use std::marker::PhantomData;
use std::sync::{Mutex, PoisonError};

use viso_gpu::backend::{Dispatch, DrawCommand, RenderPass, RenderTarget};
use viso_gpu::scene::{SkinnedVertex, VertexExtra};
use viso_gpu::{GpuBackend, SamplerDesc, TextureFormat, TextureId};

use super::model::ModelAsset;
use super::{
    Decal, Impostor, Interior, Material, MaterialHooks, MaterialId, MaterialMaps, MeshId,
    Particles, River, SceneFrame, SceneLane, SceneModel, SceneStats, SceneVertex, Splats, Terrain,
};
use crate::primitive::{ImageDraw, SceneDraw, SceneSlot};

/// What makes a lane, for each backend linked.
type Make = fn(TextureFormat) -> Box<dyn Lane>;

/// The backends linked, each with what makes its lanes.
static LINKED: Mutex<Vec<(TypeId, Make)>> = Mutex::new(Vec::new());

/// Links scenes for renderers drawing with `backend`'s type: from now on
/// such a renderer draws the scenes it is handed. Before, it draws none,
/// and handing it a scene or making what one draws with panics.
///
/// [`link`] links the build's backend; a renderer driven by another (a
/// test's software raster on a GPU target) is linked with this.
pub fn link_for<B: GpuBackend>(backend: &B) {
    let _ = backend;
    linked::<B>();
}

/// [`link_for`] the build's backend, [`viso_gpu::Backend`]: called by what
/// shows a scene in a window, so only an app that can show one links them.
pub fn link() {
    linked::<viso_gpu::Backend>();
}

fn linked<B: GpuBackend>() {
    let backend = TypeId::of::<B>();
    let mut linked = LINKED.lock().unwrap_or_else(PoisonError::into_inner);
    if !linked.iter().any(|&(of, _)| of == backend) {
        B::link_scenes();
        linked.push((backend, |format| Box::new(Over::<B>::new(format))));
    }
}

/// A lane drawing with the backend `backend` names, its views in
/// `format`; `None` while that backend is not linked.
pub(crate) fn make(backend: TypeId, format: TextureFormat) -> Option<Box<dyn Lane>> {
    let linked = LINKED.lock().unwrap_or_else(PoisonError::into_inner);
    let &(_, make) = linked.iter().find(|&&(of, _)| of == backend)?;
    Some(make(format))
}

/// A look a material is made in.
pub(crate) enum Look<'a> {
    Plain(&'a Material),
    Mapped(&'a Material, &'a MaterialMaps),
    Terrain(&'a Terrain),
    River(&'a River),
    Particles(&'a Particles),
    Splats(&'a Splats),
    Decal(&'a Decal),
    Interior(&'a Interior),
}

/// A scene lane over the backend it was made for, which every `backend`
/// passed to it is.
pub(crate) trait Lane {
    fn swap(&mut self, slot: SceneSlot, frame: &mut SceneFrame);
    fn release(&mut self, backend: &mut dyn Any, slot: SceneSlot) -> Option<TextureId>;
    fn create_mesh(
        &mut self,
        backend: &mut dyn Any,
        vertices: &[SceneVertex],
        extras: Option<&[VertexExtra]>,
        indices: &[u32],
    ) -> MeshId;
    fn create_skinned_mesh(
        &mut self,
        backend: &mut dyn Any,
        vertices: &[SkinnedVertex],
        extras: Option<&[VertexExtra]>,
        indices: &[u32],
    ) -> MeshId;
    fn set_mesh_occluder(&mut self, mesh: MeshId, occluder: Option<(&[[f32; 3]], &[u32])>) -> bool;
    fn set_mesh_lods(
        &mut self,
        backend: &mut dyn Any,
        mesh: MeshId,
        levels: &[(&[u32], f32)],
    ) -> bool;
    fn set_mesh_impostor(&mut self, mesh: MeshId, impostor: Option<MeshId>) -> bool;
    fn release_mesh(&mut self, backend: &mut dyn Any, mesh: MeshId);
    fn create_material(&mut self, backend: &mut dyn Any, look: Look<'_>) -> Option<MaterialId>;
    fn create_impostor(
        &mut self,
        backend: &mut dyn Any,
        impostor: &Impostor,
        material: &Material,
    ) -> Option<(MeshId, MaterialId)>;
    fn hook_material(
        &mut self,
        backend: &mut dyn Any,
        material: MaterialId,
        hooks: &MaterialHooks,
    ) -> bool;
    fn set_hook_params(
        &mut self,
        backend: &mut dyn Any,
        material: MaterialId,
        hooks: &MaterialHooks,
    ) -> bool;
    fn release_material(&mut self, backend: &mut dyn Any, material: MaterialId);
    fn create_model(&mut self, backend: &mut dyn Any, asset: &ModelAsset) -> SceneModel;
    fn release_model(&mut self, backend: &mut dyn Any, model: &SceneModel);
    fn take_stats(&mut self) -> SceneStats;
    fn set_upload_budget(&mut self, bytes: usize);
    fn set_settled(&mut self, settled: bool);
    fn place(
        &mut self,
        backend: &mut dyn Any,
        draw: &SceneDraw,
        scale: f32,
        max_size: u32,
        surface: [u32; 2],
    ) -> Option<TextureId>;
    fn direct_slot(
        &self,
        texture: TextureId,
        size: [u32; 2],
        format: TextureFormat,
        views: bool,
    ) -> Option<usize>;
    fn image(&self, draw: &SceneDraw) -> Option<(ImageDraw, u64)>;
    fn stereo(&self, slot: usize) -> bool;
    fn encode(
        &mut self,
        commands: &mut Vec<DrawCommand>,
        passes: &mut Vec<RenderPass>,
        dispatches: &mut Vec<Dispatch>,
        direct: Option<(usize, RenderTarget, Option<TextureId>)>,
    ) -> bool;
}

/// The lane drawing with `B`.
struct Over<B> {
    lane: SceneLane,
    backend: PhantomData<fn(&mut B)>,
}

impl<B: GpuBackend> Over<B> {
    fn new(format: TextureFormat) -> Over<B> {
        let mut lane = SceneLane::default();
        lane.set_views_format(format);
        Over {
            lane,
            backend: PhantomData,
        }
    }
}

/// `backend` as the backend `B` it is.
fn of<B: GpuBackend>(backend: &mut dyn Any) -> &mut B {
    backend
        .downcast_mut()
        .expect("a lane is driven by the backend it was made for")
}

impl<B: GpuBackend> Lane for Over<B> {
    fn swap(&mut self, slot: SceneSlot, frame: &mut SceneFrame) {
        self.lane.swap(slot, frame);
    }

    fn release(&mut self, backend: &mut dyn Any, slot: SceneSlot) -> Option<TextureId> {
        self.lane.release(of::<B>(backend), slot)
    }

    fn create_mesh(
        &mut self,
        backend: &mut dyn Any,
        vertices: &[SceneVertex],
        extras: Option<&[VertexExtra]>,
        indices: &[u32],
    ) -> MeshId {
        let backend = of::<B>(backend);
        match extras {
            Some(extras) => self
                .lane
                .create_mesh_extra(backend, vertices, extras, indices),
            None => self.lane.create_mesh(backend, vertices, indices),
        }
    }

    fn create_skinned_mesh(
        &mut self,
        backend: &mut dyn Any,
        vertices: &[SkinnedVertex],
        extras: Option<&[VertexExtra]>,
        indices: &[u32],
    ) -> MeshId {
        let backend = of::<B>(backend);
        match extras {
            Some(extras) => self
                .lane
                .create_skinned_mesh_extra(backend, vertices, extras, indices),
            None => self.lane.create_skinned_mesh(backend, vertices, indices),
        }
    }

    fn set_mesh_occluder(&mut self, mesh: MeshId, occluder: Option<(&[[f32; 3]], &[u32])>) -> bool {
        self.lane.set_mesh_occluder(mesh, occluder)
    }

    fn set_mesh_lods(
        &mut self,
        backend: &mut dyn Any,
        mesh: MeshId,
        levels: &[(&[u32], f32)],
    ) -> bool {
        self.lane.set_mesh_lods(of::<B>(backend), mesh, levels)
    }

    fn set_mesh_impostor(&mut self, mesh: MeshId, impostor: Option<MeshId>) -> bool {
        self.lane.set_mesh_impostor(mesh, impostor)
    }

    fn release_mesh(&mut self, backend: &mut dyn Any, mesh: MeshId) {
        self.lane.release_mesh(of::<B>(backend), mesh);
    }

    fn create_material(&mut self, backend: &mut dyn Any, look: Look<'_>) -> Option<MaterialId> {
        let (lane, backend) = (&mut self.lane, of::<B>(backend));
        match look {
            Look::Plain(material) => {
                let uniforms = SceneLane::uniforms_of(material);
                let sampler = SamplerDesc::LINEAR_CLAMP;
                Some(lane.create_material(backend, &uniforms, [None; 5], sampler))
            }
            Look::Mapped(material, maps) => super::create_mapped(lane, backend, material, maps),
            Look::Terrain(terrain) => super::create_terrain(lane, backend, terrain),
            Look::River(river) => super::create_river(lane, backend, river),
            Look::Particles(particles) => super::create_particles(lane, backend, particles),
            Look::Splats(splats) => {
                lane.create_splats(backend, &splats.splats, splats.harmonics.as_ref())
            }
            Look::Decal(decal) => super::create_decal(lane, backend, decal),
            Look::Interior(interior) => super::create_interior(lane, backend, interior),
        }
    }

    fn create_impostor(
        &mut self,
        backend: &mut dyn Any,
        impostor: &Impostor,
        material: &Material,
    ) -> Option<(MeshId, MaterialId)> {
        super::create_impostor(&mut self.lane, of::<B>(backend), impostor, material)
    }

    fn hook_material(
        &mut self,
        backend: &mut dyn Any,
        material: MaterialId,
        hooks: &MaterialHooks,
    ) -> bool {
        self.lane
            .hook_material(of::<B>(backend), material, hooks.hooks(), hooks.params())
    }

    fn set_hook_params(
        &mut self,
        backend: &mut dyn Any,
        material: MaterialId,
        hooks: &MaterialHooks,
    ) -> bool {
        self.lane
            .set_hook_params(of::<B>(backend), material, hooks.params())
    }

    fn release_material(&mut self, backend: &mut dyn Any, material: MaterialId) {
        self.lane.release_material(of::<B>(backend), material);
    }

    fn create_model(&mut self, backend: &mut dyn Any, asset: &ModelAsset) -> SceneModel {
        SceneModel::upload(asset, &mut self.lane, of::<B>(backend))
    }

    fn release_model(&mut self, backend: &mut dyn Any, model: &SceneModel) {
        model.release(&mut self.lane, of::<B>(backend));
    }

    fn take_stats(&mut self) -> SceneStats {
        self.lane.take_stats()
    }

    fn set_upload_budget(&mut self, bytes: usize) {
        self.lane.set_upload_budget(bytes);
    }

    fn set_settled(&mut self, settled: bool) {
        self.lane.set_settled(settled);
    }

    fn place(
        &mut self,
        backend: &mut dyn Any,
        draw: &SceneDraw,
        scale: f32,
        max_size: u32,
        surface: [u32; 2],
    ) -> Option<TextureId> {
        self.lane
            .place(of::<B>(backend), draw, scale, max_size, surface)
    }

    fn direct_slot(
        &self,
        texture: TextureId,
        size: [u32; 2],
        format: TextureFormat,
        views: bool,
    ) -> Option<usize> {
        self.lane.direct_slot(texture, size, format, views)
    }

    fn image(&self, draw: &SceneDraw) -> Option<(ImageDraw, u64)> {
        self.lane.image(draw)
    }

    fn stereo(&self, slot: usize) -> bool {
        self.lane.stereo(slot)
    }

    fn encode(
        &mut self,
        commands: &mut Vec<DrawCommand>,
        passes: &mut Vec<RenderPass>,
        dispatches: &mut Vec<Dispatch>,
        direct: Option<(usize, RenderTarget, Option<TextureId>)>,
    ) -> bool {
        self.lane.encode(commands, passes, dispatches, direct)
    }
}
