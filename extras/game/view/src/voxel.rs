//! A voxel field's chunk mesh as a scene draws it, and the World's voxel
//! terrain (`kit.voxels`, `kit.voxel`) as a viewport draws it.

use std::collections::BTreeMap;
use std::sync::Arc;

use viso_game::voxel::{ChunkKey, VoxelField, VoxelMesh};
use viso_game::{EntityId, GameWorld, VoxelEdit, VoxelTerrain};
use viso_ui::scene3d::{
    LinearStraight, MaterialId, Quat, SceneFrame, SceneGroup, SceneMesh, SceneVertex, Vec3,
    instance,
};

/// `mesh` as a scene mesh: each vertex colored by its material's entry in
/// `palette` (white past its end), its texture coordinates its position in
/// metres across the axis its normal leans along most, as a triplanar
/// projection's, its tangent along their first. `None` where it holds no
/// triangle.
pub fn voxel_mesh(mesh: &VoxelMesh, palette: &[[f32; 4]]) -> Option<SceneMesh> {
    if mesh.indices.is_empty() {
        return None;
    }
    let vertices = mesh
        .positions
        .iter()
        .zip(&mesh.normals)
        .map(|(&p, &n)| {
            let lean = n.map(f32::abs);
            let (uv, along) = if lean[1] >= lean[0] && lean[1] >= lean[2] {
                ([p[0], p[2]], [1.0, 0.0, 0.0])
            } else if lean[0] >= lean[2] {
                ([p[2], p[1]], [0.0, 0.0, 1.0])
            } else {
                ([p[0], p[1]], [1.0, 0.0, 0.0])
            };
            // Across the normal.
            let d = n[0] * along[0] + n[1] * along[1] + n[2] * along[2];
            let t: [f32; 3] = core::array::from_fn(|i| along[i] - n[i] * d);
            let len = (t[0] * t[0] + t[1] * t[1] + t[2] * t[2]).sqrt().max(1e-6);
            SceneVertex {
                position: p,
                normal: n,
                uv,
                tangent: [t[0] / len, t[1] / len, t[2] / len, 1.0],
            }
        })
        .collect();
    let colors: Vec<[f32; 4]> = mesh
        .materials
        .iter()
        .map(|&m| palette.get(usize::from(m)).copied().unwrap_or([1.0; 4]))
        .collect();
    Some(SceneMesh::new(vertices, &colors, &mesh.indices))
}

/// The colors of a voxel terrain's materials (`kit.voxel`'s `material`):
/// soil, grass, stone, sand, snow, clay, wood and ash; white past them.
pub const VOXEL_PALETTE: [[f32; 4]; 8] = [
    [0.45, 0.34, 0.24, 1.0],
    [0.36, 0.55, 0.32, 1.0],
    [0.52, 0.52, 0.54, 1.0],
    [0.82, 0.74, 0.52, 1.0],
    [0.92, 0.94, 0.96, 1.0],
    [0.70, 0.45, 0.36, 1.0],
    [0.40, 0.27, 0.16, 1.0],
    [0.22, 0.21, 0.21, 1.0],
];

/// How far from the eye the ground of a voxel terrain is meshed, in
/// metres; the chunks edits made are meshed however far.
pub(crate) const VOXEL_REACH: f32 = 64.0;

/// The World's voxel terrain as of a frame: its cells and ground (the last
/// `kit.voxels` by entity) and its edits in the order of their entities.
#[derive(Debug, Clone, PartialEq)]
pub(crate) struct VoxelState {
    cell: f32,
    ground: f32,
    edits: Vec<VoxelEdit>,
}

/// The voxel terrain of `world`; `None` where it has none.
pub(crate) fn voxel_state(world: &GameWorld) -> Option<VoxelState> {
    let store = world.store();
    let terrain = store.component::<VoxelTerrain>()?;
    let rows = |id| {
        let mut out = Vec::new();
        for t in store.matching(&[id], &[]) {
            let table = store.table(t);
            for p in 0..table.pages() {
                if let Some(rows) = table.column::<VoxelTerrain>(p) {
                    out.extend(table.entities(p).iter().copied().zip(rows.iter().copied()));
                }
            }
        }
        out
    };
    let (_, last) = rows(terrain).into_iter().max_by_key(|(e, _)| *e)?;
    let mut edits: Vec<(EntityId, VoxelEdit)> = Vec::new();
    if let Some(id) = store.component::<VoxelEdit>() {
        for t in store.matching(&[id], &[]) {
            let table = store.table(t);
            for p in 0..table.pages() {
                if let Some(rows) = table.column::<VoxelEdit>(p) {
                    edits.extend(table.entities(p).iter().copied().zip(rows.iter().copied()));
                }
            }
        }
    }
    edits.sort_by_key(|(e, _)| *e);
    Some(VoxelState {
        cell: last.cell,
        ground: last.ground,
        edits: edits.into_iter().map(|(_, e)| e).collect(),
    })
}

/// The meshes of chunks `keys` of `field`, in order: on as many threads as
/// there are cores (up to eight) when there are more than eight of them.
fn meshes(field: &VoxelField, keys: &[ChunkKey]) -> Vec<Option<SceneMesh>> {
    let one = |key: &ChunkKey| voxel_mesh(&field.mesh(*key), &VOXEL_PALETTE);
    let threads = if cfg!(target_family = "wasm") || keys.len() <= 8 {
        1
    } else {
        std::thread::available_parallelism().map_or(1, |n| n.get().min(8))
    };
    if threads <= 1 {
        return keys.iter().map(one).collect();
    }
    let part = keys.len().div_ceil(threads);
    std::thread::scope(|s| {
        let parts: Vec<_> = keys
            .chunks(part)
            .map(|ins| s.spawn(move || ins.iter().map(one).collect::<Vec<_>>()))
            .collect();
        parts
            .into_iter()
            .flat_map(|p| p.join().expect("a chunk meshes"))
            .collect()
    })
}

/// A viewport's voxel terrain as last drawn: the state, its field with the
/// edits applied, and each chunk's mesh as a group (none for no surface).
#[derive(Debug, Default)]
pub(crate) struct VoxelDrawn {
    state: Option<VoxelState>,
    field: Option<VoxelField>,
    groups: BTreeMap<ChunkKey, Option<Arc<SceneGroup>>>,
    flat: bool,
}

impl VoxelDrawn {
    /// Brings it to `state` seen from `eye`, `flat` or lit: the edits past
    /// those it applied applied in turn (all of them again where the cells,
    /// the ground or an applied edit changed), the chunks they changed and
    /// those of the ground come within reach meshed. Whether what it draws
    /// changed.
    pub(crate) fn update(
        &mut self,
        state: Option<VoxelState>,
        eye: [f32; 3],
        flat: bool,
        material: MaterialId,
    ) -> bool {
        let Some(state) = state else {
            let had = self.state.is_some();
            *self = VoxelDrawn::default();
            return had;
        };
        let mut changed = false;
        let kept = self.state.as_ref().is_some_and(|was| {
            was.cell == state.cell
                && was.ground == state.ground
                && state.edits.starts_with(&was.edits)
        });
        if !kept || self.flat != flat {
            self.field = Some(VoxelField::new(state.cell, Some(state.ground)));
            self.groups.clear();
            self.flat = flat;
            changed = true;
        }
        let field = self.field.as_mut().expect("made above");
        let from = if kept {
            self.state.as_ref().map_or(0, |s| s.edits.len())
        } else {
            0
        };
        for edit in &state.edits[from.min(state.edits.len())..] {
            if let Some(brush) = edit.brush() {
                field.apply(&brush);
            }
        }
        for key in field.take_dirty() {
            self.groups.remove(&key);
        }
        let missing: Vec<ChunkKey> = field
            .chunks_near(eye, VOXEL_REACH)
            .into_iter()
            .filter(|key| !self.groups.contains_key(key))
            .collect();
        let made = meshes(field, &missing);
        for (key, mesh) in missing.into_iter().zip(made) {
            let group = mesh.map(|mesh| {
                let mut g = SceneGroup::new();
                let place = instance(
                    Vec3::ZERO,
                    Quat::IDENTITY,
                    Vec3::splat(1.0),
                    LinearStraight::new(1.0, 1.0, 1.0, 1.0),
                );
                g.push_mesh(&Arc::new(mesh), material, place);
                Arc::new(g)
            });
            self.groups.insert(key, group);
            changed = true;
        }
        self.state = Some(state);
        changed
    }

    /// Pushes every chunk's group into `frame`.
    pub(crate) fn push(&self, frame: &mut SceneFrame) {
        for group in self.groups.values().flatten() {
            frame.push_group(group);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const SOURCE: &str = r#"
import viso::game::{Startup, GameStart, FixedUpdate, FixedFrame};
import viso::game::kit::{VoxelOp, VoxelShape};
import viso::math::Vec3F32;
system Dig implements Startup + FixedUpdate {
    action startup(cx: GameStart) {}
    action fixed_update(frame: FixedFrame) {
        if frame.tick() == 0 {
            frame.kit.voxels(0.5, 0.0)
        }
        if frame.tick() == 1 {
            frame.kit.voxel(VoxelOp::carve, VoxelShape::sphere, Vec3F32::new(0.0f32, 0.0f32, 0.0f32), Vec3F32::new(4.0f32, 4.0f32, 4.0f32), 0)
            frame.kit.voxel(VoxelOp::add, VoxelShape::box, Vec3F32::new(6.0f32, 0.5f32, 0.0f32), Vec3F32::new(2.0f32, 1.0f32, 2.0f32), 2)
        }
        if frame.tick() == 2 {
            frame.kit.voxel(VoxelOp::add, VoxelShape::sphere, Vec3F32::new(0.0f32, 0.0f32, 0.0f32), Vec3F32::new(1.0f32, 1.0f32, 1.0f32), 300)
        }
    }
}
"#;

    fn game() -> viso_game::Scheduler {
        let origin = viso_dsl::frontend::Origin {
            package: "app".to_owned(),
            module: vec!["main".to_owned()],
            language: None,
            ..Default::default()
        };
        let compiled = viso_dsl::frontend::compile_file_for(
            SOURCE,
            &origin,
            viso_game::natives(),
            Default::default(),
        );
        let errors: Vec<_> = compiled.errors().collect();
        assert!(errors.is_empty(), "{errors:#?}");
        let module = compiled.behavior.bytecode().expect("bytecode");
        let mut vm =
            viso_behavior::Vm::new(std::rc::Rc::new(module), viso_behavior::Budget::default());
        vm.link(&viso_game::natives(), &[]).expect("link");
        viso_game::Scheduler::new(vm).expect("a game")
    }

    /// A game's voxel terrain draws its ground about the eye, then the
    /// bowl it digs and the block it raises; a still World meshes nothing
    /// new, and one whose edits went back starts over.
    #[test]
    fn a_game_s_voxel_terrain_draws_what_it_digs_and_raises() {
        let mut game = game();
        let eye = [0.0, 10.0, 10.0];
        let mut drawn = VoxelDrawn::default();
        assert!(!drawn.update(voxel_state(game.world()), eye, false, MaterialId::BAKED));
        game.step(1);
        let ground = voxel_state(game.world()).expect("a terrain");
        assert_eq!((ground.cell, ground.ground), (0.5, 0.0));
        assert!(ground.edits.is_empty());
        assert!(drawn.update(Some(ground.clone()), eye, false, MaterialId::BAKED));
        let flat = drawn.groups.values().flatten().count();
        assert!(flat > 0, "the ground about the eye");
        assert!(!drawn.update(Some(ground.clone()), eye, false, MaterialId::BAKED));
        game.step(1);
        assert!(game.faults().is_empty(), "{:#?}", game.faults());
        let dug = voxel_state(game.world()).expect("a terrain");
        assert_eq!(dug.edits.len(), 2);
        assert!(drawn.update(Some(dug.clone()), eye, false, MaterialId::BAKED));
        let field = drawn.field.as_ref().expect("a field");
        assert!(field.distance([0.0, -1.5, 0.0]) > 0.0, "the bowl is air");
        assert!(field.distance([6.0, 0.8, 0.0]) < 0.0, "the block is solid");
        assert!(field.distance([0.0, -3.0, 0.0]) < 0.0, "below it, ground");
        // Out of range, a material faults and the edit is not made.
        game.step(1);
        assert_eq!(game.faults().len(), 1, "{:#?}", game.faults());
        assert_eq!(voxel_state(game.world()).expect("a terrain").edits.len(), 2);
        // Back to the bare ground: the bowl fills again.
        assert!(drawn.update(Some(ground), eye, false, MaterialId::BAKED));
        let field = drawn.field.as_ref().expect("a field");
        assert!(field.distance([0.0, -1.5, 0.0]) < 0.0);
        assert_eq!(drawn.groups.values().flatten().count(), flat);
        assert!(!drawn.update(None, eye, false, MaterialId::BAKED) || drawn.groups.is_empty());
        assert!(drawn.groups.is_empty());
    }
}

#[cfg(test)]
mod cost {
    use super::*;

    /// How long a voxel terrain of half-metre cells takes to mesh its ground
    /// about the eye at first, a still frame after, and a 2 m carve. Run by
    /// hand, in release.
    #[test]
    #[ignore]
    fn how_long_a_voxel_ground_takes() {
        let state = |edits: Vec<VoxelEdit>| VoxelState {
            cell: 0.5,
            ground: 0.0,
            edits,
        };
        let eye = [0.0, 10.0, 10.0];
        let carve = VoxelEdit {
            op: viso_game::kit::VoxelOp::Carve as u16,
            shape: 0,
            material: 0,
            at: Vec3::new(3.0, 0.0, 3.0),
            size: Vec3::splat(2.0),
        };
        let (mut first, mut still, mut dug) = (f64::MAX, f64::MAX, f64::MAX);
        for _ in 0..5 {
            let mut drawn = VoxelDrawn::default();
            let t = std::time::Instant::now();
            drawn.update(Some(state(Vec::new())), eye, false, MaterialId::BAKED);
            first = first.min(t.elapsed().as_secs_f64());
            let t = std::time::Instant::now();
            drawn.update(Some(state(Vec::new())), eye, false, MaterialId::BAKED);
            still = still.min(t.elapsed().as_secs_f64());
            let t = std::time::Instant::now();
            drawn.update(Some(state(vec![carve])), eye, false, MaterialId::BAKED);
            dug = dug.min(t.elapsed().as_secs_f64());
        }
        println!(
            "ground {:.2} ms ({} chunks), still {:.3} ms, a carve {:.3} ms",
            first * 1e3,
            VoxelField::new(0.5, Some(0.0))
                .chunks_near(eye, VOXEL_REACH)
                .len(),
            still * 1e3,
            dug * 1e3
        );
    }
}
