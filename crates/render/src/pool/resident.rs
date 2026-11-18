//! The vertices and indices of the frame's paths and meshes, resident in
//! their device buffers across frames.
//!
//! Each path or mesh slot holds a range of the vertex buffer and of the index
//! buffer, written when the slot is lowered as it was not lowered before — a
//! new tessellation or buffers, paint, place, or pass origin — and drawn from
//! as it stands otherwise. A slot lowered as before writes and uploads nothing,
//! so a frame that lowers a scene whose paths hold still costs a compare a
//! path. A rewrite of the same size goes over the slot's own range; any other
//! goes after the last, and once the ranges left behind outnumber the live
//! ones the next frame lays every slot out again from the start.

use std::collections::HashMap;

use viso_gpu::{BufferUsage, GpuBackend};

use super::InstancePool;
use crate::primitive::MeshVertex;

/// Slots of the vertex buffer below which ranges left behind are never laid
/// out again: so few cost less to keep than to rewrite.
const COMPACT_FLOOR: usize = 16 << 10;

/// What a slot draws.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub(crate) enum Owner {
    /// The path store's slot.
    Path(u32),
    /// The mesh store's slot.
    Mesh(u32),
}

/// What a slot's range was written from: its store revision and the words of
/// everything else its vertices fold in (paint, place, pass origin), compared
/// by their bits.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct Lowered {
    pub(crate) revision: u64,
    pub(crate) words: [u32; 14],
}

impl Lowered {
    /// `revision` with `values` folded in, by their bits.
    pub(crate) fn new(revision: u64, values: impl IntoIterator<Item = f32>) -> Self {
        let mut words = [0; 14];
        for (w, v) in words.iter_mut().zip(values) {
            *w = v.to_bits();
        }
        Lowered { revision, words }
    }
}

/// Where a slot's vertices and indices lie, and what they were written from.
#[derive(Debug, Clone, Copy)]
struct Placed {
    lowered: Lowered,
    vertices: u32,
    vertex_count: u32,
    indices: u32,
    index_count: u32,
    /// The frame that last drew from it.
    frame: u64,
}

/// The resident vertex and index buffers of the frame's paths and meshes, and
/// where each slot lies in them.
pub(crate) struct ResidentMeshes {
    vertices: InstancePool<MeshVertex>,
    indices: InstancePool<u32>,
    /// By slot, the main walk's ranges.
    paths: Vec<Option<Placed>>,
    meshes: Vec<Option<Placed>>,
    /// The ranges a backdrop capture lowers a slot to, by slot and capture.
    captured: HashMap<(Owner, u32), Placed>,
    frame: u64,
    /// Vertex and index slots no range holds any longer.
    dead_vertices: usize,
    dead_indices: usize,
    /// The slots written since the last flush, as `(start, len)`.
    dirty_vertices: Vec<(usize, usize)>,
    dirty_indices: Vec<(usize, usize)>,
}

impl ResidentMeshes {
    pub(crate) fn new() -> Self {
        ResidentMeshes {
            vertices: InstancePool::new(BufferUsage::VERTEX, "mesh-vertices"),
            indices: InstancePool::new(BufferUsage::INDEX, "mesh-indices"),
            paths: Vec::new(),
            meshes: Vec::new(),
            captured: HashMap::new(),
            frame: 0,
            dead_vertices: 0,
            dead_indices: 0,
            dirty_vertices: Vec::new(),
            dirty_indices: Vec::new(),
        }
    }

    /// Open a frame's lowering: once the ranges left behind outnumber the
    /// live ones, every slot is laid out again from the start as it lowers.
    pub(crate) fn begin(&mut self) {
        self.frame += 1;
        let held = self.vertices.resident_mut().len();
        if held >= COMPACT_FLOOR && self.dead_vertices * 2 > held {
            self.vertices.resident_mut().clear();
            self.indices.resident_mut().clear();
            self.paths.clear();
            self.meshes.clear();
            self.captured.clear();
            self.dead_vertices = 0;
            self.dead_indices = 0;
            self.dirty_vertices.clear();
            self.dirty_indices.clear();
        }
    }

    /// The index range `owner` draws from in pass `capture` (`None` for the
    /// main walk), lowered from `lowered` to `(vertex_count, index_count)`
    /// vertices and indices: the range it drew from before when that was
    /// lowered alike, else one `vertices` fills and `indices` fills with the
    /// base its first vertex lies at. Indices rewritten over themselves from
    /// the same revision are left as they lie.
    pub(crate) fn place(
        &mut self,
        owner: Owner,
        capture: Option<u32>,
        lowered: Lowered,
        (vertex_count, index_count): (usize, usize),
        vertices: impl FnOnce(&mut [MeshVertex]),
        indices: impl FnOnce(&mut [u32], u32),
    ) -> (u32, u32) {
        let frame = self.frame;
        let held = match capture {
            None => {
                let (list, at) = match owner {
                    Owner::Path(i) => (&mut self.paths, i as usize),
                    Owner::Mesh(i) => (&mut self.meshes, i as usize),
                };
                if list.len() <= at {
                    list.resize(at + 1, None);
                }
                list[at]
            }
            Some(c) => self.captured.get(&(owner, c)).copied(),
        };
        let (vc, ic) = (vertex_count as u32, index_count as u32);
        if let Some(p) = held
            && p.lowered == lowered
            && p.vertex_count == vc
            && p.index_count == ic
        {
            self.store(owner, capture, Placed { frame, ..p });
            return (p.indices, ic);
        }
        let held_vertices = self.vertices.resident_mut();
        let held_indices = self.indices.resident_mut();
        let (v0, i0, same_indices) = match held {
            Some(p) if p.vertex_count == vc && p.index_count == ic && p.frame != frame => (
                p.vertices as usize,
                p.indices as usize,
                p.lowered.revision == lowered.revision,
            ),
            _ => {
                if let Some(p) = held {
                    self.dead_vertices += p.vertex_count as usize;
                    self.dead_indices += p.index_count as usize;
                }
                let (v0, i0) = (held_vertices.len(), held_indices.len());
                held_vertices.resize(v0 + vertex_count, MeshVertex::new([0.0; 2], [0.0; 4], 0.0));
                held_indices.resize(i0 + index_count, 0);
                (v0, i0, false)
            }
        };
        vertices(&mut held_vertices[v0..v0 + vertex_count]);
        if vertex_count > 0 {
            self.dirty_vertices.push((v0, vertex_count));
        }
        if !same_indices {
            indices(&mut held_indices[i0..i0 + index_count], v0 as u32);
            if index_count > 0 {
                self.dirty_indices.push((i0, index_count));
            }
        }
        let placed = Placed {
            lowered,
            vertices: v0 as u32,
            vertex_count: vc,
            indices: i0 as u32,
            index_count: ic,
            frame,
        };
        self.store(owner, capture, placed);
        (i0 as u32, ic)
    }

    fn store(&mut self, owner: Owner, capture: Option<u32>, placed: Placed) {
        match (capture, owner) {
            (None, Owner::Path(i)) => self.paths[i as usize] = Some(placed),
            (None, Owner::Mesh(i)) => self.meshes[i as usize] = Some(placed),
            (Some(c), _) => {
                self.captured.insert((owner, c), placed);
            }
        }
    }

    /// Where `owner`'s main-walk indices lie, if it was lowered.
    pub(crate) fn indices_of(&self, owner: Owner) -> Option<(u32, u32)> {
        let placed = match owner {
            Owner::Path(i) => self.paths.get(i as usize),
            Owner::Mesh(i) => self.meshes.get(i as usize),
        };
        placed
            .copied()
            .flatten()
            .map(|p| (p.indices, p.index_count))
    }

    /// Close a frame's lowering over `paths` path slots and `meshes` mesh
    /// slots: what lay past them, or in a capture this frame did not lower,
    /// is left behind, and the slots written go up.
    pub(crate) fn finish<B: GpuBackend>(
        &mut self,
        backend: &mut B,
        paths: usize,
        meshes: usize,
    ) -> usize {
        let frame = self.frame;
        let (mut dv, mut di) = (0, 0);
        let mut forget = |p: &Placed| {
            dv += p.vertex_count as usize;
            di += p.index_count as usize;
        };
        for list_len in [(&mut self.paths, paths), (&mut self.meshes, meshes)] {
            let (list, len) = list_len;
            if list.len() > len {
                list.drain(len..).flatten().for_each(|p| forget(&p));
            }
        }
        self.captured.retain(|_, p| {
            let kept = p.frame == frame;
            if !kept {
                forget(p);
            }
            kept
        });
        self.dead_vertices += dv;
        self.dead_indices += di;
        let writes = self.vertices.flush(backend, &mut self.dirty_vertices)
            + self.indices.flush(backend, &mut self.dirty_indices);
        self.dirty_vertices.clear();
        self.dirty_indices.clear();
        writes
    }

    /// The vertex buffer, once one was made.
    pub(crate) fn vertex_buffer(&self) -> Option<viso_gpu::BufferId> {
        self.vertices.buffer()
    }

    /// The index buffer, once one was made.
    pub(crate) fn index_buffer(&self) -> Option<viso_gpu::BufferId> {
        self.indices.buffer()
    }

    /// Bytes the last [`finish`](Self::finish) handed to the backend.
    pub(crate) fn last_upload_bytes(&self) -> usize {
        self.vertices.last_upload_bytes() + self.indices.last_upload_bytes()
    }

    /// Bytes the two device buffers hold.
    pub(crate) fn bytes(&self) -> u64 {
        self.vertices.bytes() + self.indices.bytes()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use viso_gpu::CpuRaster;

    fn lowered(revision: u64, color: f32) -> Lowered {
        Lowered::new(revision, [color])
    }

    /// Places `owner` with `n` vertices and `n` indices, its vertices marked
    /// by `color`.
    fn place(
        m: &mut ResidentMeshes,
        owner: Owner,
        capture: Option<u32>,
        at: Lowered,
        n: usize,
    ) -> (u32, u32) {
        let color = f32::from_bits(at.words[0]);
        m.place(
            owner,
            capture,
            at,
            (n, n),
            |out| out.fill(MeshVertex::new([0.0; 2], [color; 4], 1.0)),
            |out, base| {
                for (i, o) in out.iter_mut().enumerate() {
                    *o = base + i as u32;
                }
            },
        )
    }

    fn dirty(m: &ResidentMeshes) -> (usize, usize) {
        let sum = |d: &[(usize, usize)]| d.iter().map(|r| r.1).sum();
        (sum(&m.dirty_vertices), sum(&m.dirty_indices))
    }

    #[test]
    fn a_slot_lowered_alike_draws_from_where_it_lies_and_writes_nothing() {
        let mut gpu = CpuRaster::new();
        let mut m = ResidentMeshes::new();
        m.begin();
        let a = place(&mut m, Owner::Path(0), None, lowered(1, 0.5), 3);
        let b = place(&mut m, Owner::Path(1), None, lowered(2, 0.5), 4);
        assert_eq!((a, b), ((0, 3), (3, 4)));
        m.finish(&mut gpu, 2, 0);
        m.begin();
        assert_eq!(place(&mut m, Owner::Path(0), None, lowered(1, 0.5), 3), a);
        assert_eq!(place(&mut m, Owner::Path(1), None, lowered(2, 0.5), 4), b);
        assert_eq!(dirty(&m), (0, 0));
        m.finish(&mut gpu, 2, 0);
        assert_eq!(m.last_upload_bytes(), 0);
    }

    #[test]
    fn a_recolor_rewrites_its_vertices_over_themselves_and_keeps_its_indices() {
        let mut gpu = CpuRaster::new();
        let mut m = ResidentMeshes::new();
        m.begin();
        place(&mut m, Owner::Path(0), None, lowered(1, 0.5), 3);
        place(&mut m, Owner::Path(1), None, lowered(2, 0.5), 4);
        m.finish(&mut gpu, 2, 0);
        m.begin();
        place(&mut m, Owner::Path(0), None, lowered(1, 0.5), 3);
        assert_eq!(
            place(&mut m, Owner::Path(1), None, lowered(2, 0.9), 4),
            (3, 4)
        );
        assert_eq!(dirty(&m), (4, 0));
        m.finish(&mut gpu, 2, 0);
        assert_eq!(m.vertices.resident_mut()[3].color, [0.9; 4]);
        assert_eq!(m.last_upload_bytes(), 4 * size_of::<MeshVertex>());
        // A new tessellation of the same size rewrites its indices too.
        m.begin();
        place(&mut m, Owner::Path(0), None, lowered(1, 0.5), 3);
        place(&mut m, Owner::Path(1), None, lowered(3, 0.9), 4);
        assert_eq!(dirty(&m), (4, 4));
    }

    #[test]
    fn a_slot_of_another_size_moves_past_the_last_and_the_ranges_left_behind_are_laid_out_again() {
        let mut gpu = CpuRaster::new();
        let mut m = ResidentMeshes::new();
        let n = COMPACT_FLOOR / 2;
        m.begin();
        place(&mut m, Owner::Path(0), None, lowered(1, 0.5), n);
        place(&mut m, Owner::Mesh(0), None, lowered(1, 0.5), n);
        m.finish(&mut gpu, 1, 1);
        // The path grows: it lies past the mesh, and its old range is dead.
        m.begin();
        assert_eq!(
            place(&mut m, Owner::Path(0), None, lowered(2, 0.5), n + 1),
            (2 * n as u32, n as u32 + 1)
        );
        place(&mut m, Owner::Mesh(0), None, lowered(1, 0.5), n);
        m.finish(&mut gpu, 1, 1);
        assert_eq!(m.dead_vertices, n);
        // Both grown, the dead outnumber the live: the next frame starts over.
        m.begin();
        place(&mut m, Owner::Path(0), None, lowered(3, 0.5), n + 2);
        place(&mut m, Owner::Mesh(0), None, lowered(2, 0.5), n + 1);
        m.finish(&mut gpu, 1, 1);
        assert!(m.dead_vertices * 2 > m.vertices.resident_mut().len());
        m.begin();
        assert_eq!(m.vertices.resident_mut().len(), 0);
        assert_eq!(
            place(&mut m, Owner::Path(0), None, lowered(3, 0.5), n + 2),
            (0, n as u32 + 2)
        );
        assert_eq!(
            place(&mut m, Owner::Mesh(0), None, lowered(2, 0.5), n + 1),
            (n as u32 + 2, n as u32 + 1)
        );
        m.finish(&mut gpu, 1, 1);
        assert_eq!(m.dead_vertices, 0);
        let indices = m.indices.resident_mut();
        assert_eq!(
            indices[n + 2],
            n as u32 + 2,
            "a moved slot's indices follow it"
        );
    }

    #[test]
    fn a_capture_lowers_a_slot_apart_and_lets_it_go_once_it_stops() {
        let mut gpu = CpuRaster::new();
        let mut m = ResidentMeshes::new();
        m.begin();
        let main = place(&mut m, Owner::Path(0), None, lowered(1, 0.5), 3);
        let under = place(&mut m, Owner::Path(0), Some(0), lowered(1, 0.25), 3);
        assert_ne!(main, under, "the capture's origin is not the main walk's");
        m.finish(&mut gpu, 1, 0);
        m.begin();
        assert_eq!(
            place(&mut m, Owner::Path(0), Some(0), lowered(1, 0.25), 3),
            under
        );
        m.finish(&mut gpu, 1, 0);
        assert_eq!(m.dead_vertices, 0);
        m.begin();
        m.finish(&mut gpu, 1, 0);
        assert_eq!(
            m.dead_vertices, 3,
            "the capture no frame lowers is left behind"
        );
        assert_eq!(m.indices_of(Owner::Path(0)), Some(main));
        // A slot past the store's end goes too.
        m.begin();
        m.finish(&mut gpu, 0, 0);
        assert_eq!(m.indices_of(Owner::Path(0)), None);
    }
}
