//! Voxel terrain: `kit.voxels(cell, ground)` makes the World's terrain a
//! field of cells `cell` metres wide, solid below `ground` where nothing
//! was edited, and `kit.voxel(op, shape, at, size, material)` adds a shape
//! of solid to it, carves one out of it or paints the solid within one.
//! Each is an entity of its own holding a [`VoxelTerrain`] or a
//! [`VoxelEdit`], so a snapshot or a rollback holds them as any; the frame
//! draws the field with every edit applied in the order they were made,
//! meshing again only the chunks an edit changed. The physics servers build
//! the same field from the same entities ([`VoxelSync`]) and collide the
//! bodies with it.

use viso_behavior::native::NativeError;
use viso_behavior::schema_enum;
use viso_math::Vec3;

use alloc::vec::Vec;

use viso_ende::{Decoder, Encoder};

use crate::storage::{Resource, Store, TableId};
use crate::voxel::{Brush, BrushOp, BrushShape, VoxelField};
use crate::world::{Bundle, EntityId, GameWorld, VoxelEdit, VoxelTerrain};

/// A world's voxel terrain as its entities hold it: the last terrain's
/// cells and ground, and every edit in the order they were made
/// ([`VoxelEdit::order`], then by entity).
#[derive(Debug, Clone, PartialEq)]
pub struct VoxelSource {
    pub cell: f32,
    pub ground: f32,
    pub edits: Vec<VoxelEdit>,
}

impl VoxelSource {
    /// The voxel terrain `store` holds; `None` where it holds none.
    pub fn of(store: &Store) -> Option<VoxelSource> {
        let mut source = VoxelSource {
            cell: 0.0,
            ground: 0.0,
            edits: Vec::new(),
        };
        source.read(store, &mut Vec::new()).then_some(source)
    }

    /// Reads the voxel terrain `store` holds into it, in its own storage
    /// and `scratch`'s; `false`, leaving it as it was, where it holds none.
    /// The edits are gathered by table and sorted only where that order is
    /// not already theirs.
    fn read(&mut self, store: &Store, scratch: &mut Vec<(u64, EntityId, VoxelEdit)>) -> bool {
        let Some(terrain) = store.component::<VoxelTerrain>() else {
            return false;
        };
        let mut last: Option<(EntityId, VoxelTerrain)> = None;
        for t in store.matching(&[terrain], &[]) {
            let table = store.table(t);
            for p in 0..table.pages() {
                if let Some(rows) = table.column::<VoxelTerrain>(p) {
                    for (&e, &row) in table.entities(p).iter().zip(rows) {
                        if last.is_none_or(|(l, _)| e > l) {
                            last = Some((e, row));
                        }
                    }
                }
            }
        }
        let Some((_, last)) = last else {
            return false;
        };
        scratch.clear();
        if let Some(id) = store.component::<VoxelEdit>() {
            for t in store.matching(&[id], &[]) {
                let table = store.table(t);
                for p in 0..table.pages() {
                    if let Some(rows) = table.column::<VoxelEdit>(p) {
                        let ids = table.entities(p).iter().copied();
                        scratch.extend(ids.zip(rows.iter().copied()).map(|(e, r)| (r.order, e, r)));
                    }
                }
            }
        }
        let key = |&(order, e, _): &(u64, EntityId, VoxelEdit)| (order, e);
        if !scratch.is_sorted_by_key(key) {
            scratch.sort_unstable_by_key(key);
        }
        self.cell = last.cell;
        self.ground = last.ground;
        self.edits.clear();
        self.edits.extend(scratch.iter().map(|&(_, _, e)| e));
        true
    }
}

/// What a reader of a store's voxel terrain read it at: each table holding
/// a terrain or an edit, and the write mark of its region then. While they
/// stand, so does what it read: a mark is new with every write, and one a
/// rollback or a restore brings back is that of the very rows it read, so
/// a tick run again after a rollback is read again however alike its stamps.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct VoxelMarks {
    marks: Vec<(TableId, u64)>,
    /// The marks as they are now, kept for its storage.
    now: Vec<(TableId, u64)>,
}

impl VoxelMarks {
    /// Whether the voxel tables of `store` stand as they were marked; they
    /// are marked as they are now where they do not.
    pub fn stand(&mut self, store: &Store) -> bool {
        self.now.clear();
        for c in [
            store.component::<VoxelTerrain>(),
            store.component::<VoxelEdit>(),
        ]
        .into_iter()
        .flatten()
        {
            let all = [c];
            self.now.extend(
                store
                    .matching(&all, &[])
                    .map(|t| (t, store.table_written(t))),
            );
        }
        if self.now == self.marks {
            return true;
        }
        core::mem::swap(&mut self.now, &mut self.marks);
        false
    }
}

/// A voxel field kept in step with a world's terrain entities: the edits
/// past those it applied applied in turn, all again from the ground where
/// the cells, the ground or an applied edit changed. While the terrain's
/// tables stand ([`VoxelMarks`]) nothing is read.
#[derive(Debug, Clone, Default)]
pub struct VoxelSync {
    source: Option<VoxelSource>,
    field: Option<VoxelField>,
    rebuilt: bool,
    marks: VoxelMarks,
    /// What the last read read, kept for its storage.
    next: Option<VoxelSource>,
    scratch: Vec<(u64, EntityId, VoxelEdit)>,
}

impl VoxelSync {
    /// Brought to the terrain `store` holds; whether its field changed.
    pub fn update(&mut self, store: &Store) -> bool {
        if self.marks.stand(store) {
            self.rebuilt = false;
            return false;
        }
        let mut next = self.next.take().unwrap_or(VoxelSource {
            cell: 0.0,
            ground: 0.0,
            edits: Vec::new(),
        });
        if !next.read(store, &mut self.scratch) {
            let had = self.field.is_some();
            self.source = None;
            self.field = None;
            self.rebuilt = false;
            self.next = Some(next);
            return had;
        }
        let kept = self.source.as_ref().is_some_and(|was| {
            was.cell == next.cell && was.ground == next.ground && next.edits.starts_with(&was.edits)
        });
        self.rebuilt = !kept;
        let from = match (&self.source, kept) {
            (Some(was), true) => was.edits.len(),
            _ => {
                self.field = Some(VoxelField::new(next.cell, Some(next.ground)));
                0
            }
        };
        let changed = !kept || from < next.edits.len();
        let field = self.field.as_mut().expect("made above");
        for edit in &next.edits[from..] {
            if let Some(brush) = edit.brush() {
                field.apply(&brush);
            }
        }
        self.next = self.source.replace(next);
        changed
    }

    /// Whether the last update built the field again from its ground:
    /// what it changed is every chunk, not those its edits list.
    pub fn rebuilt(&self) -> bool {
        self.rebuilt
    }

    /// The field, where the world has a voxel terrain.
    pub fn field(&self) -> Option<&VoxelField> {
        self.field.as_ref()
    }

    /// The field, to take the chunks its edits changed.
    pub fn field_mut(&mut self) -> Option<&mut VoxelField> {
        self.field.as_mut()
    }
}

/// The next voxel edit's place in the order edits apply in
/// ([`VoxelEdit::order`]): saved with the World, so a snapshot holds it with
/// the edits made before it.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub(crate) struct VoxelOrder(pub(crate) u64);

impl Resource for VoxelOrder {
    const NAME: &'static str = "viso::game::kit::VoxelOrder";

    fn save(&self, out: &mut Vec<u8>) -> bool {
        // No edit made yet: as none at all.
        if self.0 == 0 {
            return false;
        }
        let mut enc = Encoder::appending(core::mem::take(out));
        enc.write_varint(self.0);
        *out = enc.into_bytes();
        true
    }

    fn load(bytes: &[u8]) -> Option<VoxelOrder> {
        let mut dec = Decoder::new(bytes);
        let next = dec.read_varint().ok()?;
        dec.finish().ok()?;
        Some(VoxelOrder(next))
    }
}

schema_enum! {
    /// What a voxel edit does where it reaches.
    VoxelOp = "viso::game::kit::VoxelOp" {
        Add = "add", Carve = "carve", Paint = "paint",
    }
}

schema_enum! {
    /// The shape a voxel edit reaches over: a ball its size's `x` across, a
    /// box of its size, or an upright capsule its `x` across and `y` tall.
    VoxelShape = "viso::game::kit::VoxelShape" {
        Sphere = "sphere", Box = "box", Capsule = "capsule",
    }
}

/// The narrowest and widest a voxel terrain's cells are, in metres.
const CELLS: (f32, f32) = (0.05, 16.0);

impl VoxelEdit {
    /// The brush it edits the field with; `None` for an op or shape out of
    /// range.
    pub fn brush(&self) -> Option<Brush> {
        let op = match VoxelOp::from_index(i64::from(self.op))? {
            VoxelOp::Add => BrushOp::Add,
            VoxelOp::Carve => BrushOp::Carve,
            VoxelOp::Paint => BrushOp::Paint,
        };
        let centre = self.at.to_array();
        let s = self.size.to_array();
        let shape = match VoxelShape::from_index(i64::from(self.shape))? {
            VoxelShape::Sphere => BrushShape::Sphere {
                centre,
                radius: s[0] * 0.5,
            },
            VoxelShape::Box => BrushShape::Box {
                centre,
                half: s.map(|v| v * 0.5),
            },
            VoxelShape::Capsule => {
                let radius = s[0] * 0.5;
                let reach = (s[1] * 0.5 - radius).max(0.0);
                BrushShape::Capsule {
                    a: [centre[0], centre[1] - reach, centre[2]],
                    b: [centre[0], centre[1] + reach, centre[2]],
                    radius,
                }
            }
        };
        Some(Brush {
            shape,
            op,
            material: u8::try_from(self.material).unwrap_or(u8::MAX),
        })
    }
}

impl GameWorld {
    /// Makes the World's terrain a voxel field of cells `cell` metres wide,
    /// solid below `ground`: the entity holding it.
    pub(crate) fn voxels(&self, cell: f32, ground: f32) -> Result<EntityId, NativeError> {
        if !(CELLS.0..=CELLS.1).contains(&cell) {
            return Err(NativeError::new(
                "a voxel terrain's cells are 0.05 to 16 metres wide",
            ));
        }
        if !ground.is_finite() {
            return Err(NativeError::new("a voxel terrain's ground is somewhere"));
        }
        let writer = self.writer()?;
        let store = self.store();
        let Some(terrain) = store.component::<VoxelTerrain>() else {
            return Err(NativeError::new("the world holds no voxel terrain"));
        };
        drop(store);
        let id = self.spawn(Bundle::empty())?;
        self.set_part(writer, id, terrain, VoxelTerrain { cell, ground })?;
        Ok(id)
    }

    /// `op` over `shape` of extents `size` centred `at`, of `material`
    /// (0 to 255), on the voxel terrain: the edit's entity.
    pub(crate) fn voxel(
        &self,
        op: VoxelOp,
        shape: VoxelShape,
        at: Vec3,
        size: Vec3,
        material: i64,
    ) -> Result<EntityId, NativeError> {
        if !size.to_array().iter().all(|c| c.is_finite() && *c > 0.0) {
            return Err(NativeError::new(
                "a voxel edit's size is finite and above 0",
            ));
        }
        if !at.to_array().iter().all(|c| c.is_finite()) {
            return Err(NativeError::new("a voxel edit is somewhere"));
        }
        let Ok(material) = u8::try_from(material) else {
            return Err(NativeError::new("a voxel's material is 0 to 255"));
        };
        let writer = self.writer()?;
        let store = self.store();
        let Some(edits) = store.component::<VoxelEdit>() else {
            return Err(NativeError::new("the world holds no voxel terrain"));
        };
        drop(store);
        let id = self.spawn(Bundle::empty())?;
        let order = self.next_voxel_order();
        self.set_part(
            writer,
            id,
            edits,
            VoxelEdit {
                op: op as u16,
                shape: shape as u16,
                material: u16::from(material),
                at,
                size,
                order,
            },
        )?;
        Ok(id)
    }
}
