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

use super::{Batches, MaterialId, MeshId, SceneInstance};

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
    /// Its identity in the lane's cache: unique to each group made or
    /// cloned.
    pub(crate) key: u64,
    /// How far from the camera its runs are drawn and cast.
    pub(crate) reach: f32,
}

/// The next group's key.
static NEXT_KEY: AtomicU64 = AtomicU64::new(1);

impl Default for SceneGroup {
    fn default() -> SceneGroup {
        SceneGroup {
            batches: Batches::default(),
            key: NEXT_KEY.fetch_add(1, Ordering::Relaxed),
            reach: f32::INFINITY,
        }
    }
}

impl Clone for SceneGroup {
    /// The same instances, a group of its own.
    fn clone(&self) -> SceneGroup {
        SceneGroup {
            batches: self.batches.clone(),
            reach: self.reach,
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

    /// Drop every instance, keeping the storage.
    pub fn clear(&mut self) {
        self.batches.clear();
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

    /// How many instances it holds.
    pub fn instance_count(&self) -> usize {
        self.batches.iter().map(|(_, _, b)| b.len()).sum()
    }

    pub fn is_empty(&self) -> bool {
        self.instance_count() == 0
    }
}
