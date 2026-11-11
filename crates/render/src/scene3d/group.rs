//! Retained instance groups: instances uploaded once into a buffer of their
//! own and drawn from it by every frame that holds the group, culled whole
//! by its world box, and casting into the cascades their box reaches.
//!
//! A scene's static content (a level cell's walls, scatter, props) changes
//! when the content does, not when the frame does: as a group it costs a
//! frame one box test and a draw per mesh and material, where pushed with
//! the frame's instances it is culled and uploaded instance by instance on
//! every fill.

use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};

use super::{Batches, MaterialId, MeshId, SceneInstance, SceneVertex, VertexExtra};

/// A frame's hold on a group: groups compare by identity, not content.
#[derive(Debug, Clone)]
pub(crate) struct GroupRef(pub(crate) Arc<SceneGroup>);

impl PartialEq for GroupRef {
    fn eq(&self, other: &GroupRef) -> bool {
        Arc::ptr_eq(&self.0, &other.0)
    }
}

/// Instances of meshes in materials a frame draws as one retained group
/// ([`SceneFrame::push_group`](super::SceneFrame::push_group)): the lane
/// uploads them the first time a frame names the group, keeps them while a
/// slot's frame does, and lets them go after the first fill of every slot
/// that no longer names it. A blended material's are skipped: a group draws
/// among the opaque meshes, unsorted.
#[derive(Debug, PartialEq)]
pub struct SceneGroup {
    pub(crate) batches: Batches,
    /// The meshes it owns, each with its material and instances.
    pub(crate) owned: Vec<Owned>,
    /// Its identity in the lane's cache: unique to each group made or
    /// cloned.
    pub(crate) key: u64,
    /// How far from the camera its runs are drawn and cast.
    pub(crate) reach: f32,
    /// What the lane draws in its place while the upload budget holds it
    /// back: a coarser, smaller group.
    pub(crate) stand_in: Option<Arc<SceneGroup>>,
}

/// A mesh a group owns and its instances in one material.
#[derive(Debug, Clone, PartialEq)]
pub(crate) struct Owned {
    pub(crate) mesh: Arc<SceneMesh>,
    pub(crate) material: MaterialId,
    pub(crate) instances: Vec<SceneInstance>,
}

/// A mesh made by the app rather than loaded (a terrain tile, a road, a
/// generated rock): vertices in the mesh's own space, each with a second
/// texture coordinate and a color that multiplies its material's, and
/// triangles over them wound counter-clockwise seen from outside. The groups
/// that push it upload it with themselves and let it go with themselves:
/// one upload per group, however many frames draw it.
#[derive(Debug, Clone, PartialEq)]
pub struct SceneMesh {
    pub(crate) vertices: Vec<SceneVertex>,
    pub(crate) extras: Vec<VertexExtra>,
    pub(crate) indices: Vec<u32>,
}

impl SceneMesh {
    /// The mesh of `vertices`, each colored by `colors` (straight linear,
    /// white past them), and triangle `indices` into them; an index past the
    /// vertices drops its triangle.
    pub fn new(vertices: Vec<SceneVertex>, colors: &[[f32; 4]], indices: &[u32]) -> SceneMesh {
        let extras = vertices
            .iter()
            .enumerate()
            .map(|(i, v)| VertexExtra::new(v.uv, colors.get(i).copied().unwrap_or([1.0; 4])))
            .collect();
        let n = vertices.len() as u32;
        let indices = indices
            .as_chunks::<3>()
            .0
            .iter()
            .filter(|t| t.iter().all(|&i| i < n))
            .flatten()
            .copied()
            .collect();
        SceneMesh {
            vertices,
            extras,
            indices,
        }
    }

    /// Its vertices.
    pub fn vertices(&self) -> &[SceneVertex] {
        &self.vertices
    }

    /// Its triangles' vertex indices, three a triangle.
    pub fn indices(&self) -> &[u32] {
        &self.indices
    }

    /// The bytes it takes on the device.
    pub fn bytes(&self) -> usize {
        // Indices are 16 bits wide while they can be.
        let index = if self.vertices.len() <= usize::from(u16::MAX) + 1 {
            2
        } else {
            4
        };
        self.vertices.len() * (SceneVertex::SIZE + VertexExtra::SIZE) + self.indices.len() * index
    }
}

/// The next group's key.
static NEXT_KEY: AtomicU64 = AtomicU64::new(1);

impl Default for SceneGroup {
    fn default() -> SceneGroup {
        SceneGroup {
            batches: Batches::default(),
            owned: Vec::new(),
            key: NEXT_KEY.fetch_add(1, Ordering::Relaxed),
            reach: f32::INFINITY,
            stand_in: None,
        }
    }
}

impl Clone for SceneGroup {
    /// The same instances, a group of its own.
    fn clone(&self) -> SceneGroup {
        SceneGroup {
            batches: self.batches.clone(),
            owned: self.owned.clone(),
            reach: self.reach,
            stand_in: self.stand_in.clone(),
            ..SceneGroup::default()
        }
    }
}

impl SceneGroup {
    pub fn new() -> SceneGroup {
        SceneGroup::default()
    }

    /// Draws (and casts) only its runs whose box comes within `metres` of
    /// the camera: scatter, foliage and small props that a distant view
    /// does not need. Each instance dithers out over the last
    /// [`FADE_BAND`](super::FADE_BAND) of the reach by its distance, unless
    /// it fades nearer of its own (`motion.w`). Unbounded by default.
    pub fn set_reach(&mut self, metres: f32) {
        self.reach = if metres.is_nan() {
            f32::INFINITY
        } else {
            metres.max(0.0)
        };
    }

    /// How far from the camera its runs are drawn.
    pub fn reach(&self) -> f32 {
        self.reach
    }

    /// Draws `stand_in` in its place while the lane's upload budget holds
    /// it back: when the device is new, or many groups arrive at once. The
    /// stand-in itself is uploaded whatever the budget, so keep it small.
    pub fn set_stand_in(&mut self, stand_in: Arc<SceneGroup>) {
        self.stand_in = Some(stand_in);
    }

    /// What the lane draws in its place while it waits to be uploaded.
    pub fn stand_in(&self) -> Option<&Arc<SceneGroup>> {
        self.stand_in.as_ref()
    }

    /// The bytes its upload writes: its instances and the meshes it owns.
    pub fn bytes(&self) -> usize {
        self.instance_count() * SceneInstance::SIZE
            + self.owned.iter().map(|o| o.mesh.bytes()).sum::<usize>()
    }

    /// Drop every instance and owned mesh, keeping the storage.
    pub fn clear(&mut self) {
        self.batches.clear();
        self.owned.clear();
    }

    /// Add `instance` of `mesh`, which it uploads with itself, in
    /// `material`. Opaque materials only, as for every instance it holds.
    pub fn push_mesh(
        &mut self,
        mesh: &Arc<SceneMesh>,
        material: MaterialId,
        instance: SceneInstance,
    ) {
        match self
            .owned
            .iter_mut()
            .find(|o| Arc::ptr_eq(&o.mesh, mesh) && o.material == material)
        {
            Some(o) => o.instances.push(instance),
            None => self.owned.push(Owned {
                mesh: mesh.clone(),
                material,
                instances: vec![instance],
            }),
        }
    }

    /// Each mesh it owns, with its material and instances.
    pub fn meshes(&self) -> impl Iterator<Item = (&Arc<SceneMesh>, MaterialId, &[SceneInstance])> {
        self.owned
            .iter()
            .map(|o| (&o.mesh, o.material, o.instances.as_slice()))
    }

    /// Add `instance` of `mesh` in [`MaterialId::LIT`].
    pub fn push(&mut self, mesh: impl Into<MeshId>, instance: SceneInstance) {
        self.batches.push(mesh.into(), MaterialId::LIT, instance);
    }

    /// Add `instance` of `mesh` in `material`.
    pub fn push_with(
        &mut self,
        mesh: impl Into<MeshId>,
        material: MaterialId,
        instance: SceneInstance,
    ) {
        self.batches.push(mesh.into(), material, instance);
    }

    /// Add each of `instances` of `mesh` in `material`.
    pub fn push_all(
        &mut self,
        mesh: impl Into<MeshId>,
        material: MaterialId,
        instances: &[SceneInstance],
    ) {
        self.batches.extend(mesh.into(), material, instances);
    }

    /// Each material and mesh with instances, with its instances, in the
    /// order they were first pushed.
    pub fn batches(&self) -> impl Iterator<Item = (MaterialId, MeshId, &[SceneInstance])> {
        self.batches.iter()
    }

    /// How many instances it holds, of shared meshes and its own.
    pub fn instance_count(&self) -> usize {
        self.batches.iter().map(|(_, _, b)| b.len()).sum::<usize>()
            + self.owned.iter().map(|o| o.instances.len()).sum::<usize>()
    }

    pub fn is_empty(&self) -> bool {
        self.instance_count() == 0
    }
}
