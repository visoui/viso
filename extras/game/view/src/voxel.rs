//! A voxel field's chunk mesh as a scene draws it, and the World's voxel
//! terrain (`kit.voxels`, `kit.voxel`) as a viewport draws it.

use std::collections::BTreeMap;
use std::sync::Arc;
use std::sync::mpsc::{Receiver, Sender, channel};

use viso_game::GameWorld;
#[cfg(test)]
use viso_game::VoxelEdit;
use viso_game::kit::{VoxelMarks, VoxelSource};
use viso_game::voxel::{ChunkKey, ChunkSamples, LodChunk, VoxelField, VoxelMesh};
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

/// How far from the eye a voxel terrain is meshed in full detail, in
/// metres: each level of detail up reaches twice as far, the coarsest
/// twice its own; the chunks edits made are meshed however far.
pub(crate) const VOXEL_REACH: f32 = 64.0;

/// A chunk of a level of detail: its level and its key at that level.
type LodKey = (u8, ChunkKey);

/// The World's voxel terrain as of a frame: its cells and ground (the last
/// `kit.voxels` by entity) and its edits in the order they were made.
pub(crate) type VoxelState = VoxelSource;

/// The voxel terrain of `world`; `None` where it has none.
#[cfg(test)]
pub(crate) fn voxel_state(world: &GameWorld) -> Option<VoxelState> {
    VoxelSource::of(&world.store())
}

/// The meshes of `samples`, in order: on as many threads as there are
/// cores (up to eight) when there are more than eight of them.
fn meshes(samples: &[ChunkSamples]) -> Vec<Option<SceneMesh>> {
    let one = |s: &ChunkSamples| voxel_mesh(&s.mesh(), &VOXEL_PALETTE);
    let threads = if cfg!(target_family = "wasm") || samples.len() <= 8 {
        1
    } else {
        std::thread::available_parallelism().map_or(1, |n| n.get().min(8))
    };
    if threads <= 1 {
        return samples.iter().map(one).collect();
    }
    let part = samples.len().div_ceil(threads);
    std::thread::scope(|s| {
        let parts: Vec<_> = samples
            .chunks(part)
            .map(|ins| s.spawn(move || ins.iter().map(one).collect::<Vec<_>>()))
            .collect();
        parts
            .into_iter()
            .flat_map(|p| p.join().expect("a chunk meshes"))
            .collect()
    })
}

/// A batch of chunks to mesh, each with the request it answers.
type Batch = Vec<(u64, ChunkSamples)>;

/// A batch's meshes: each chunk, its request and its mesh.
type Meshed = Vec<(LodChunk, u64, Option<SceneMesh>)>;

/// A thread meshing chunks off the frame, a batch at a time; gone with
/// its sender.
#[derive(Debug)]
struct Mesher {
    jobs: Sender<Batch>,
    done: Receiver<Meshed>,
}

impl Mesher {
    /// The thread, where the target has threads.
    fn start() -> Option<Mesher> {
        if cfg!(target_family = "wasm") {
            return None;
        }
        let (jobs, take) = channel::<Batch>();
        let (give, done) = channel::<Meshed>();
        std::thread::Builder::new()
            .name("voxel-mesher".to_owned())
            .spawn(move || {
                while let Ok(batch) = take.recv() {
                    let (asks, samples): (Vec<u64>, Vec<ChunkSamples>) = batch.into_iter().unzip();
                    let made = meshes(&samples);
                    let out = samples
                        .iter()
                        .zip(asks)
                        .zip(made)
                        .map(|((s, ask), mesh)| (s.chunk(), ask, mesh))
                        .collect();
                    if give.send(out).is_err() {
                        break;
                    }
                }
            })
            .ok()?;
        Some(Mesher { jobs, done })
    }
}

/// A chunk's mesh as made: the levels of the neighbours it was made
/// against, and its group (none for no surface).
#[derive(Debug, Clone)]
struct Made {
    around: [i8; 27],
    group: Option<Arc<SceneGroup>>,
}

/// A viewport's voxel terrain as last drawn: the state, its field with the
/// edits applied, the chunks of every level of detail about the eye, each
/// chunk's mesh as made, and what it draws.
#[derive(Debug, Default)]
pub(crate) struct VoxelDrawn {
    state: Option<VoxelState>,
    /// The World's voxel tables as `state` was read from them.
    marks: VoxelMarks,
    field: Option<VoxelField>,
    /// The chunks to draw, as of the eye's chunk `eye`.
    layout: Vec<LodChunk>,
    eye: Option<[i32; 3]>,
    held: usize,
    made: BTreeMap<LodKey, Made>,
    /// What it draws: the layout once each of its chunks is made against
    /// its neighbours, until then the layout it drew before.
    shown: Vec<Arc<SceneGroup>>,
    flat: bool,
    material: Option<MaterialId>,
    /// The chunks being meshed off the frame, each by its latest request
    /// and the neighbours' levels it was asked against; an answer to an
    /// older one is dropped.
    asked: BTreeMap<LodKey, (u64, [i8; 27])>,
    requests: u64,
    mesher: Option<Mesher>,
}

impl VoxelDrawn {
    /// [`apply`](Self::apply) to `state`, read by the caller.
    #[cfg(test)]
    pub(crate) fn update(
        &mut self,
        state: Option<VoxelState>,
        eye: [f32; 3],
        flat: bool,
        material: MaterialId,
    ) -> bool {
        self.marks = VoxelMarks::default();
        self.apply(state, false, eye, flat, material)
    }

    /// [`apply`](Self::apply) to the voxel terrain of `world`, read again
    /// only where its tables were written since it was last read.
    pub(crate) fn sync(
        &mut self,
        world: &GameWorld,
        eye: [f32; 3],
        flat: bool,
        material: MaterialId,
    ) -> bool {
        let store = world.store();
        if self.marks.stand(&store) {
            drop(store);
            let state = self.state.take();
            return self.apply(state, true, eye, flat, material);
        }
        let state = VoxelSource::of(&store);
        drop(store);
        self.apply(state, false, eye, flat, material)
    }

    /// Brings it to `state` seen from `eye`, `flat` or lit: the edits past
    /// those it applied applied in turn (all of them again where the cells,
    /// the ground or an applied edit changed), the chunks of every level
    /// about the eye laid out again where the eye's chunk or the field
    /// changed, and those the edits changed or the layout brought meshed:
    /// the finest at once for a field it draws nothing of yet, the rest
    /// off the frame, what it drew kept until the new ones are made.
    /// `same` where `state` is the one it drew. Whether what it draws
    /// changed.
    fn apply(
        &mut self,
        state: Option<VoxelState>,
        same: bool,
        eye: [f32; 3],
        flat: bool,
        material: MaterialId,
    ) -> bool {
        let Some(state) = state else {
            let had = self.state.is_some();
            let mesher = self.mesher.take();
            let marks = core::mem::take(&mut self.marks);
            *self = VoxelDrawn {
                mesher,
                marks,
                ..VoxelDrawn::default()
            };
            return had;
        };
        let arrived = self.collect();
        let kept = same
            || self.state.as_ref().is_some_and(|was| {
                was.cell == state.cell
                    && was.ground == state.ground
                    && state.edits.starts_with(&was.edits)
            });
        let reset = !kept || self.flat != flat;
        if reset {
            self.field = Some(VoxelField::new(state.cell, Some(state.ground)));
            self.made.clear();
            self.asked.clear();
            self.shown.clear();
            self.eye = None;
            self.flat = flat;
        }
        self.material = Some(material);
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
        let dirty = field.take_dirty();
        let side = field.cell() * viso_game::voxel::CHUNK as f32;
        let at = eye.map(|v| (v / side).floor() as i32);
        // The layout follows the eye's chunk and the chunks held.
        let held = field.held();
        let moved = self.eye != Some(at) || self.held != held;
        if moved {
            self.layout = field.lod_chunks(eye, VOXEL_REACH);
            self.eye = Some(at);
            self.held = held;
        }
        self.state = Some(state);
        if !(reset || moved || !dirty.is_empty()) {
            return arrived && self.show();
        }
        // A chunk of level 0 among its like reads what the field marks it
        // for; others, what their samples reach.
        let touched = |c: &LodChunk| {
            if c.level == 0 && c.around == [0; 27] {
                dirty.binary_search(&c.key).is_ok()
            } else {
                dirty.iter().any(|&d| c.reads(d))
            }
        };
        // Those not made against their neighbours as they are now, and
        // those made or asked for that an edit changed.
        let wanted: Vec<LodChunk> = self
            .layout
            .iter()
            .copied()
            .filter(|c| {
                let key = (c.level, c.key);
                let made = self.made.get(&key).is_some_and(|m| m.around == c.around);
                let asked = self.asked.get(&key).is_some_and(|a| a.1 == c.around);
                (!made && !asked) || ((made || asked) && touched(c))
            })
            .collect();
        if wanted.is_empty() {
            return self.show() || reset;
        }
        if self.shown.is_empty() && self.made.is_empty() && self.asked.is_empty() {
            // Nothing drawn yet: the first picture's finest chunks at once.
            let field = self.field.as_ref().expect("made above");
            let first: Vec<ChunkSamples> = wanted
                .iter()
                .filter(|c| c.level == 0)
                .map(|&c| field.lod_samples(c))
                .collect();
            for (s, mesh) in first.iter().zip(meshes(&first)) {
                self.place(s.chunk(), mesh);
            }
        }
        let field = self.field.as_ref().expect("made above");
        let rest: Vec<ChunkSamples> = wanted
            .iter()
            .filter(|c| {
                let key = (c.level, c.key);
                !self.made.get(&key).is_some_and(|m| m.around == c.around) || touched(c)
            })
            .map(|&c| field.lod_samples(c))
            .collect();
        if !rest.is_empty() {
            if self.mesher.is_none() {
                self.mesher = Mesher::start();
            }
            match &self.mesher {
                Some(mesher) => {
                    let mut batch = Vec::with_capacity(rest.len());
                    for s in rest {
                        self.requests += 1;
                        let c = s.chunk();
                        self.asked
                            .insert((c.level, c.key), (self.requests, c.around));
                        batch.push((self.requests, s));
                    }
                    if mesher.jobs.send(batch).is_err() {
                        self.mesher = None;
                        self.asked.clear();
                    }
                }
                None => {
                    for (s, mesh) in rest.iter().zip(meshes(&rest)) {
                        self.place(s.chunk(), mesh);
                    }
                }
            }
        }
        self.show() || reset
    }

    /// Whether chunks are being meshed off the frame: what it draws will
    /// change as they come.
    pub(crate) fn pending(&self) -> bool {
        !self.asked.is_empty()
    }

    /// Takes the meshes made off the frame that answer the latest request
    /// for their chunk; whether any came.
    fn collect(&mut self) -> bool {
        let mut came = false;
        loop {
            let Some(batch) = self.mesher.as_ref().and_then(|m| m.done.try_recv().ok()) else {
                return came;
            };
            self.take(batch);
            came = true;
        }
    }

    /// The meshes of `batch` that answer the latest request for their
    /// chunk, made.
    fn take(&mut self, batch: Meshed) {
        for (chunk, ask, mesh) in batch {
            let key = (chunk.level, chunk.key);
            if self.asked.get(&key).map(|a| a.0) == Some(ask) {
                self.asked.remove(&key);
                self.place(chunk, mesh);
            }
        }
    }

    /// Waits for every chunk being meshed off the frame and takes them;
    /// whether what it draws changed.
    pub(crate) fn wait(&mut self) -> bool {
        while self.pending() {
            let Some(batch) = self.mesher.as_ref().and_then(|m| m.done.recv().ok()) else {
                break;
            };
            self.take(batch);
        }
        self.show()
    }

    /// Chunk `chunk` made as `mesh`.
    fn place(&mut self, chunk: LodChunk, mesh: Option<SceneMesh>) {
        let material = self.material.unwrap_or(MaterialId::BAKED);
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
        self.made.insert(
            (chunk.level, chunk.key),
            Made {
                around: chunk.around,
                group,
            },
        );
    }

    /// What it draws brought up to date: the layout where each of its
    /// chunks is made against its neighbours as they are (the meshes of
    /// chunks it no longer holds dropped), else what it drew, else what
    /// of the layout is made; whether that changed.
    fn show(&mut self) -> bool {
        let complete = self.layout.iter().all(|c| {
            self.made
                .get(&(c.level, c.key))
                .is_some_and(|m| m.around == c.around)
        });
        if !complete && !self.shown.is_empty() {
            return false;
        }
        let groups: Vec<Arc<SceneGroup>> = self
            .layout
            .iter()
            .filter_map(|c| {
                let m = self.made.get(&(c.level, c.key))?;
                (m.around == c.around).then(|| m.group.clone()).flatten()
            })
            .collect();
        if complete {
            let held: std::collections::BTreeSet<LodKey> =
                self.layout.iter().map(|c| (c.level, c.key)).collect();
            self.made
                .retain(|k, _| held.contains(k) || self.asked.contains_key(k));
        }
        let same = groups.len() == self.shown.len()
            && groups
                .iter()
                .zip(&self.shown)
                .all(|(a, b)| Arc::ptr_eq(a, b));
        self.shown = groups;
        !same
    }

    /// Pushes every chunk's group it draws into `frame`.
    pub(crate) fn push(&self, frame: &mut SceneFrame) {
        for group in &self.shown {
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
        let flat = drawn.shown.len();
        assert!(flat > 0, "the ground about the eye");
        assert!(!drawn.update(Some(ground.clone()), eye, false, MaterialId::BAKED));
        game.step(1);
        assert!(game.faults().is_empty(), "{:#?}", game.faults());
        let dug = voxel_state(game.world()).expect("a terrain");
        assert_eq!(dug.edits.len(), 2);
        // The dig is meshed off the frame: the old ground drawn meanwhile.
        let before = drawn.shown.clone();
        drawn.update(Some(dug.clone()), eye, false, MaterialId::BAKED);
        assert!(drawn.pending());
        assert_eq!(
            drawn.shown.len(),
            before.len(),
            "the old ground drawn meanwhile"
        );
        assert!(drawn.wait());
        assert!(!drawn.pending());
        assert!(
            drawn
                .shown
                .iter()
                .any(|g| !before.iter().any(|b| Arc::ptr_eq(b, g))),
            "the dug chunks meshed anew"
        );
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
        assert_eq!(drawn.shown.len(), flat);
        assert!(drawn.update(None, eye, false, MaterialId::BAKED));
        assert!(drawn.shown.is_empty());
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
            order: 0,
        };
        let (mut first, mut levels, mut still, mut dug, mut on_frame) =
            (f64::MAX, f64::MAX, f64::MAX, f64::MAX, f64::MAX);
        for _ in 0..5 {
            let mut drawn = VoxelDrawn::default();
            let t = std::time::Instant::now();
            drawn.update(Some(state(Vec::new())), eye, false, MaterialId::BAKED);
            first = first.min(t.elapsed().as_secs_f64());
            drawn.wait();
            levels = levels.min(t.elapsed().as_secs_f64());
            let t = std::time::Instant::now();
            drawn.update(Some(state(Vec::new())), eye, false, MaterialId::BAKED);
            still = still.min(t.elapsed().as_secs_f64());
            let t = std::time::Instant::now();
            drawn.update(Some(state(vec![carve])), eye, false, MaterialId::BAKED);
            on_frame = on_frame.min(t.elapsed().as_secs_f64());
            drawn.wait();
            dug = dug.min(t.elapsed().as_secs_f64());
        }
        let chunks = VoxelField::new(0.5, Some(0.0)).lod_chunks(eye, VOXEL_REACH);
        let at = |l: u8| chunks.iter().filter(|c| c.level == l).count();
        println!(
            "ground {:.2} ms ({} chunks of level 0), every level {:.2} ms ({} chunks: {} {} {}), \
             still {:.3} ms, a carve {:.3} ms on the frame, meshed {:.3} ms after",
            first * 1e3,
            at(0),
            levels * 1e3,
            chunks.len(),
            at(1),
            at(2),
            at(3),
            still * 1e3,
            on_frame * 1e3,
            dug * 1e3
        );
    }
}
