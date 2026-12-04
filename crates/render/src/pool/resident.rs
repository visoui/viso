//! The vertices and indices of the frame's paths and meshes, and apart
//! those of its line meshes, resident in their device buffers across frames.
//!
//! Each path or mesh slot holds a range of the vertex buffer and of the index
//! buffer, written when the slot is lowered as it was not lowered before — a
//! new tessellation or buffers, paint, place, or pass origin — and drawn from
//! as it stands otherwise. A slot lowered as before writes and uploads nothing,
//! so a frame that lowers a scene whose paths hold still costs a compare a
//! path. A rewrite of the same size goes over the slot's own range; any other
//! goes after the last, and once the ranges left behind outnumber the live
//! ones the next frame lays every slot out again from the start.
//!
//! Where the backend maps its buffers the arrays lie in a [`FamilyPool`]'s
//! ring: a frame that writes nothing keeps drawing the shown buffer, one that
//! writes goes straight into a buffer no frame in flight reads, and nothing is
//! uploaded. Elsewhere an [`InstancePool`] holds the arrays and uploads the
//! ranges written.

use std::collections::HashMap;
use std::ops::Range;

use viso_gpu::{BufferId, BufferUsage, GpuBackend};

use super::{FamilyPool, InstancePool, LoweredArray};
use crate::primitive::{LineVertex, MeshVertex, PaintVertex};

/// One resident array and the device buffer it lies in.
struct Resident<T: Copy + 'static> {
    held: Held<T>,
    usage: BufferUsage,
    label: &'static str,
    /// The next frame that writes lays the array out from empty.
    restart: bool,
    /// The opened array was cut shorter this frame.
    cut: bool,
}

enum Held<T: Copy + 'static> {
    /// No frame wrote yet: whether the backend maps is not known.
    Unknown,
    /// In a ring of mapped buffers; `open` once a frame began writing, `whole`
    /// when it began from empty.
    Mapped {
        pool: FamilyPool<T>,
        array: LoweredArray<T>,
        open: bool,
        whole: bool,
    },
    /// In memory of the pool's own, uploaded by range.
    Uploaded(InstancePool<T>),
}

impl<T: Copy + 'static> Resident<T> {
    fn new(usage: BufferUsage, label: &'static str) -> Self {
        Resident {
            held: Held::Unknown,
            usage,
            label,
            restart: false,
            cut: false,
        }
    }

    fn len(&self) -> usize {
        match &self.held {
            Held::Unknown => 0,
            Held::Mapped { array, .. } => array.len(),
            Held::Uploaded(pool) => pool.len(),
        }
    }

    /// Ready the array to be written this frame.
    fn open<B: GpuBackend>(&mut self, backend: &mut B) {
        if let Held::Unknown = self.held {
            let mut pool = FamilyPool::new(self.usage, self.label);
            let mut array = LoweredArray::default();
            pool.begin(backend, &mut array, true);
            self.restart = false;
            self.held = if pool.maps() {
                Held::Mapped {
                    pool,
                    array,
                    open: true,
                    whole: true,
                }
            } else {
                Held::Uploaded(InstancePool::new(self.usage, self.label))
            };
            return;
        }
        let restart = std::mem::take(&mut self.restart);
        match &mut self.held {
            Held::Mapped {
                pool,
                array,
                open,
                whole,
            } => {
                if !*open {
                    pool.begin(backend, array, restart);
                    *open = true;
                    *whole = restart;
                }
                if restart {
                    array.clear();
                }
            }
            Held::Uploaded(pool) => {
                if restart {
                    pool.resident_mut().clear();
                }
            }
            Held::Unknown => {}
        }
    }

    /// Grow the opened array to `len` slots of `value`.
    fn grow_to(&mut self, len: usize, value: T) {
        match &mut self.held {
            Held::Mapped { array, .. } => array.grow_to(len, value),
            Held::Uploaded(pool) => pool.resident_mut().resize(len, value),
            Held::Unknown => unreachable!("an array is opened before it grows"),
        }
    }

    /// Cut the opened array to `len` slots.
    fn truncate(&mut self, len: usize) {
        match &mut self.held {
            Held::Mapped { array, .. } => array.truncate(len),
            Held::Uploaded(pool) => pool.resident_mut().truncate(len),
            Held::Unknown => {}
        }
        self.cut = true;
    }

    /// The opened array's `range`, to write.
    fn slots(&mut self, range: Range<usize>) -> &mut [T] {
        match &mut self.held {
            Held::Mapped { array, .. } => &mut array[range],
            Held::Uploaded(pool) => &mut pool.resident_mut()[range],
            Held::Unknown => unreachable!("an array is opened before it is written"),
        }
    }

    #[cfg(test)]
    fn get(&self, i: usize) -> T {
        match &self.held {
            Held::Mapped { array, .. } => array[i],
            Held::Uploaded(pool) => pool.shadow()[i],
            Held::Unknown => unreachable!("an array is written before it is read"),
        }
    }

    /// Close the frame's writes, `dirty` the `(start, len)` ranges written
    /// and `unread` ranges nothing draws from: a ring buffer needs not catch
    /// up on those, so they go with the written.
    fn finish<B: GpuBackend>(
        &mut self,
        backend: &mut B,
        dirty: &mut Vec<(usize, usize)>,
        unread: &[(usize, usize)],
    ) -> usize {
        match &mut self.held {
            Held::Mapped {
                pool,
                array,
                open,
                whole,
            } => {
                let cut = std::mem::take(&mut self.cut);
                if !std::mem::take(open) {
                    return 0;
                }
                if *whole {
                    pool.sync(backend, array)
                } else if dirty.is_empty() && !cut {
                    pool.finish_unchanged(array);
                    0
                } else {
                    dirty.extend_from_slice(unread);
                    dirty.sort_unstable_by_key(|&(start, _)| start);
                    pool.write_slots(backend, array, dirty.iter().copied())
                }
            }
            Held::Uploaded(pool) => {
                self.cut = false;
                pool.flush(backend, dirty)
            }
            Held::Unknown => 0,
        }
    }

    fn buffer(&self) -> Option<BufferId> {
        match &self.held {
            Held::Mapped { pool, .. } => pool.buffer(),
            Held::Uploaded(pool) => pool.buffer(),
            Held::Unknown => None,
        }
    }

    fn last_upload_bytes(&self) -> usize {
        match &self.held {
            Held::Mapped { pool, .. } => pool.last_upload_bytes(),
            Held::Uploaded(pool) => pool.last_upload_bytes(),
            Held::Unknown => 0,
        }
    }

    fn bytes(&self) -> u64 {
        match &self.held {
            Held::Mapped { pool, .. } => pool.bytes(),
            Held::Uploaded(pool) => pool.bytes(),
            Held::Unknown => 0,
        }
    }
}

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
    pub(crate) words: [u32; Self::WORDS],
}

impl Lowered {
    /// The most values a slot folds in: a path's fill and stroke colors, its
    /// opacity, place, pass origin and device pixel, or its ramp in place of
    /// the colors and opacity.
    const WORDS: usize = 17;

    /// `revision` with `values` folded in, by their bits.
    pub(crate) fn new(revision: u64, values: impl IntoIterator<Item = f32>) -> Self {
        let mut words = [0; Self::WORDS];
        let mut values = values.into_iter();
        for (w, v) in words.iter_mut().zip(&mut values) {
            *w = v.to_bits();
        }
        debug_assert!(
            values.next().is_none(),
            "a slot folds in more than {} values",
            Self::WORDS
        );
        Lowered { revision, words }
    }
}

/// Where a slot's vertices and indices lie, and what they were written from.
#[derive(Debug, Clone, Copy)]
struct Placed {
    lowered: Lowered,
    vertices: u32,
    vertex_count: u32,
    /// Where its indices lie, [`NO_INDICES`] once a whole lowering that
    /// passed it by laid others over them.
    indices: u32,
    index_count: u32,
    /// The frame that last drew from it.
    frame: u64,
}

/// [`Placed::indices`] of a slot whose indices no longer lie anywhere.
const NO_INDICES: u32 = u32::MAX;

/// The resident vertex and index buffers of the frame's paths and meshes, and
/// where each slot lies in them.
///
/// Vertices stay where they lie across frames. Indices are laid out in the
/// order a whole lowering places the slots, so consecutive draws index
/// consecutive ranges and join into one draw: a slot whose indices already
/// lie where its turn comes, made from the same tessellation over the same
/// vertices, writes none; from the first that does not, each is written where
/// its turn comes. A splice lowering a run in place lays indices as vertices.
pub(crate) struct ResidentMeshes<V: Copy + 'static = MeshVertex> {
    vertices: Resident<V>,
    /// What a vertex slot holds before it is written.
    blank: V,
    indices: Resident<u32>,
    /// By slot, the main walk's ranges.
    paths: Vec<Option<Placed>>,
    meshes: Vec<Option<Placed>>,
    /// The ranges a backdrop capture lowers a slot to, by slot and capture.
    captured: HashMap<(Owner, u32), Placed>,
    frame: u64,
    /// In a whole lowering, where the next slot's indices go.
    cursor: Option<usize>,
    /// Vertex and index slots no range holds any longer.
    dead_vertices: usize,
    /// The vertex ranges no slot holds, `(start, len)`.
    dead_spans: Vec<(usize, usize)>,
    dead_indices: usize,
    /// The slots written since the last flush, as `(start, len)`.
    dirty_vertices: Vec<(usize, usize)>,
    dirty_indices: Vec<(usize, usize)>,
}

impl ResidentMeshes {
    pub(crate) fn new() -> Self {
        Self::with(
            "mesh-vertices",
            "mesh-indices",
            MeshVertex::new([0.0; 2], [0.0; 4], 0.0),
        )
    }
}

impl ResidentMeshes<PaintVertex> {
    /// The gradient-painted paths' buffers: each path store slot an
    /// [`Owner::Path`].
    pub(crate) fn painted() -> Self {
        Self::with(
            "paint-vertices",
            "paint-indices",
            PaintVertex {
                pos: [0.0; 2],
                edge: 0.0,
                extrude: [0.0; 2],
                ramp: [0.0; 2],
                conic: [0.0; 2],
                lut_v: 0.0,
                alpha: 0.0,
                mode: 0,
            },
        )
    }
}

impl ResidentMeshes<LineVertex> {
    /// The line meshes' buffers: each line store slot an [`Owner::Mesh`].
    pub(crate) fn lines() -> Self {
        Self::with(
            "line-vertices",
            "line-indices",
            LineVertex {
                pos: 0,
                extrude: 0,
                color: 0,
                dist: 0.0,
                shape: 0,
                dash: 0,
            },
        )
    }
}

impl<V: Copy + 'static> ResidentMeshes<V> {
    fn with(vertices: &'static str, indices: &'static str, blank: V) -> Self {
        ResidentMeshes {
            vertices: Resident::new(BufferUsage::VERTEX, vertices),
            blank,
            indices: Resident::new(BufferUsage::INDEX, indices),
            paths: Vec::new(),
            meshes: Vec::new(),
            captured: HashMap::new(),
            frame: 0,
            cursor: None,
            dead_vertices: 0,
            dead_spans: Vec::new(),
            dead_indices: 0,
            dirty_vertices: Vec::new(),
            dirty_indices: Vec::new(),
        }
    }

    /// Open a frame's lowering: once the ranges left behind outnumber the
    /// live ones, every slot is laid out again from the start as it lowers.
    pub(crate) fn begin(&mut self) {
        self.frame += 1;
        self.cursor = Some(0);
        if self.wants_compacting() {
            self.vertices.restart = true;
            self.indices.restart = true;
            self.paths.clear();
            self.meshes.clear();
            self.captured.clear();
            self.dead_vertices = 0;
            self.dead_spans.clear();
            self.dead_indices = 0;
            self.dirty_vertices.clear();
            self.dirty_indices.clear();
        }
    }

    /// Whether the ranges left behind outnumber the live ones, so the next
    /// whole lowering lays every slot out again.
    pub(crate) fn wants_compacting(&self) -> bool {
        let held = self.vertices.len();
        held >= COMPACT_FLOOR && self.dead_vertices * 2 > held
    }

    /// Open a frame that rewrites a few slots where they lie and lays out
    /// nothing else: a patch, or a splice lowering its runs in place.
    pub(crate) fn begin_in_place(&mut self) {
        self.frame += 1;
        self.cursor = None;
    }

    /// Whether `owner`'s main-walk range holds `vertex_count` vertices and
    /// `index_count` indices, both lying where it draws from: a slot lowered
    /// again to as many rewrites them over themselves.
    pub(crate) fn fits(&self, owner: Owner, vertex_count: usize, index_count: usize) -> bool {
        self.held(owner, None).is_some_and(|p| {
            p.indices != NO_INDICES
                && p.vertex_count as usize == vertex_count
                && p.index_count as usize == index_count
        })
    }

    /// Replace the `removed` mesh slots, or path slots when `paths`, from
    /// `at` with `added` not yet laid, as a splice replaces them in the
    /// store: the ranges the removed held are left behind, and the slots
    /// after them move by the difference.
    pub(crate) fn splice_slots(&mut self, paths: bool, at: usize, removed: usize, added: usize) {
        debug_assert!(self.captured.is_empty(), "a splice draws no backdrop");
        let list = match paths {
            false => &mut self.meshes,
            true => &mut self.paths,
        };
        if list.len() <= at {
            return;
        }
        let end = (at + removed).min(list.len());
        for p in list
            .splice(at..end, std::iter::repeat_n(None, added))
            .flatten()
        {
            self.dead_vertices += p.vertex_count as usize;
            self.dead_spans
                .push((p.vertices as usize, p.vertex_count as usize));
            if p.indices != NO_INDICES {
                self.dead_indices += p.index_count as usize;
            }
        }
    }

    /// Let go of `owner`'s main-walk range, lowered elsewhere now: its
    /// vertices and indices are left behind.
    pub(crate) fn forget(&mut self, owner: Owner) {
        let slot = match owner {
            Owner::Path(i) => self.paths.get_mut(i as usize),
            Owner::Mesh(i) => self.meshes.get_mut(i as usize),
        };
        if let Some(p) = slot.and_then(Option::take) {
            self.dead_vertices += p.vertex_count as usize;
            self.dead_spans
                .push((p.vertices as usize, p.vertex_count as usize));
            if p.indices != NO_INDICES {
                self.dead_indices += p.index_count as usize;
            }
        }
    }

    /// The vertices indices `range` draw, in order.
    #[cfg(test)]
    pub(crate) fn drawn(&self, range: Range<usize>) -> Vec<V> {
        range
            .map(|i| self.vertices.get(self.indices.get(i) as usize))
            .collect()
    }

    /// The index range `owner` draws from in pass `capture` (`None` for the
    /// main walk), lowered from `lowered` to `(vertex_count, index_count)`
    /// vertices and indices: the range it drew from before when that was
    /// lowered alike, else one `vertices` fills and `indices` fills with the
    /// base its first vertex lies at. Indices rewritten over themselves from
    /// the same revision are left as they lie.
    #[allow(clippy::too_many_arguments)]
    pub(crate) fn place<B: GpuBackend>(
        &mut self,
        backend: &mut B,
        owner: Owner,
        capture: Option<u32>,
        lowered: Lowered,
        (vertex_count, index_count): (usize, usize),
        vertices: impl FnOnce(&mut [V]),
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
        let held = held.filter(|p| p.vertex_count == vc && p.index_count == ic);
        // The vertices: where they lie when lowered alike, over themselves
        // when lowered again to as many, else past the last.
        let (v0, write_vertices) = match held {
            Some(p) if p.lowered == lowered => (p.vertices as usize, false),
            Some(p) if p.frame != frame => (p.vertices as usize, true),
            _ => {
                if let Some(p) = self.held(owner, capture) {
                    self.dead_vertices += p.vertex_count as usize;
                    self.dead_spans
                        .push((p.vertices as usize, p.vertex_count as usize));
                }
                self.vertices.open(backend);
                let v0 = self.vertices.len();
                self.vertices.grow_to(v0 + vertex_count, self.blank);
                (v0, true)
            }
        };
        if write_vertices {
            self.vertices.open(backend);
            vertices(self.vertices.slots(v0..v0 + vertex_count));
            if vertex_count > 0 {
                self.dirty_vertices.push((v0, vertex_count));
            }
        }
        // The indices: kept where they lie when made from the same
        // tessellation over the same vertices, and where a whole lowering
        // wants them.
        let kept = held.filter(|p| {
            p.indices != NO_INDICES
                && p.vertices as usize == v0
                && p.lowered.revision == lowered.revision
        });
        let (i0, write_indices) = match (self.cursor, kept, held) {
            (Some(at), Some(p), _) if p.indices as usize == at => (at, false),
            (Some(at), _, _) => (at, true),
            (None, Some(p), _) => (p.indices as usize, false),
            // A splice: over themselves when as many, else past the last.
            (None, None, Some(p)) if p.indices != NO_INDICES && p.frame != frame => {
                (p.indices as usize, true)
            }
            (None, None, _) => {
                if let Some(p) = self.held(owner, capture)
                    && p.indices != NO_INDICES
                {
                    self.dead_indices += p.index_count as usize;
                }
                (self.indices.len(), true)
            }
        };
        if write_indices {
            self.indices.open(backend);
            if self.indices.len() < i0 + index_count {
                self.indices.grow_to(i0 + index_count, 0);
            }
            indices(self.indices.slots(i0..i0 + index_count), v0 as u32);
            if index_count > 0 {
                self.dirty_indices.push((i0, index_count));
            }
        }
        if let Some(at) = &mut self.cursor {
            *at = i0 + index_count;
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

    /// Where `owner` lay in pass `capture` before this placement.
    fn held(&self, owner: Owner, capture: Option<u32>) -> Option<Placed> {
        match (capture, owner) {
            (None, Owner::Path(i)) => self.paths.get(i as usize).copied().flatten(),
            (None, Owner::Mesh(i)) => self.meshes.get(i as usize).copied().flatten(),
            (Some(c), _) => self.captured.get(&(owner, c)).copied(),
        }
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
            .filter(|p| p.indices != NO_INDICES)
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
        let spans = &mut self.dead_spans;
        let mut forget = |p: &Placed| {
            dv += p.vertex_count as usize;
            di += p.index_count as usize;
            spans.push((p.vertices as usize, p.vertex_count as usize));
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
        if let Some(end) = self.cursor.take() {
            // A whole lowering laid every index it drew up to `end`: what
            // lies past is no one's, and a slot it passed by lies nowhere.
            if self.indices.len() > end {
                self.indices.open(backend);
                self.indices.truncate(end);
            }
            for p in self
                .paths
                .iter_mut()
                .chain(self.meshes.iter_mut())
                .flatten()
            {
                if p.frame != frame {
                    p.indices = NO_INDICES;
                }
            }
            self.dead_indices = 0;
        }
        let writes = self
            .vertices
            .finish(backend, &mut self.dirty_vertices, &self.dead_spans)
            + self.indices.finish(backend, &mut self.dirty_indices, &[]);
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

    /// A device that maps its buffers, as Metal does, or that copies
    /// writes in, as Vulkan does: every test runs over both.
    fn gpu() -> CpuRaster {
        let mut gpu = CpuRaster::new();
        gpu.map_buffers(maps());
        gpu
    }

    fn maps() -> bool {
        MAPS.with(|m| m.get())
    }

    thread_local! {
        static MAPS: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
    }

    /// `test` over a device that copies writes in, then one that maps.
    fn both(test: impl Fn()) {
        for maps in [false, true] {
            MAPS.with(|m| m.set(maps));
            test();
        }
    }

    fn lowered(revision: u64, color: f32) -> Lowered {
        Lowered::new(revision, [color])
    }

    /// Places `owner` with `n` vertices and `n` indices, its vertices marked
    /// by `color`.
    fn place(
        m: &mut ResidentMeshes,
        gpu: &mut CpuRaster,
        owner: Owner,
        capture: Option<u32>,
        at: Lowered,
        n: usize,
    ) -> (u32, u32) {
        let color = f32::from_bits(at.words[0]);
        m.place(
            gpu,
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
        both(|| {
            let mut gpu = gpu();
            let mut m = ResidentMeshes::new();
            m.begin();
            let a = place(&mut m, &mut gpu, Owner::Path(0), None, lowered(1, 0.5), 3);
            let b = place(&mut m, &mut gpu, Owner::Path(1), None, lowered(2, 0.5), 4);
            assert_eq!((a, b), ((0, 3), (3, 4)));
            m.finish(&mut gpu, 2, 0);
            m.begin();
            assert_eq!(
                place(&mut m, &mut gpu, Owner::Path(0), None, lowered(1, 0.5), 3),
                a
            );
            assert_eq!(
                place(&mut m, &mut gpu, Owner::Path(1), None, lowered(2, 0.5), 4),
                b
            );
            assert_eq!(dirty(&m), (0, 0));
            m.finish(&mut gpu, 2, 0);
            assert_eq!(m.last_upload_bytes(), 0);
            assert_eq!(matches!(m.vertices.held, Held::Mapped { .. }), maps());
        });
    }

    #[test]
    fn a_recolor_rewrites_its_vertices_over_themselves_and_keeps_its_indices() {
        both(|| {
            let mut gpu = gpu();
            let mut m = ResidentMeshes::new();
            m.begin();
            place(&mut m, &mut gpu, Owner::Path(0), None, lowered(1, 0.5), 3);
            place(&mut m, &mut gpu, Owner::Path(1), None, lowered(2, 0.5), 4);
            m.finish(&mut gpu, 2, 0);
            m.begin();
            place(&mut m, &mut gpu, Owner::Path(0), None, lowered(1, 0.5), 3);
            assert_eq!(
                place(&mut m, &mut gpu, Owner::Path(1), None, lowered(2, 0.9), 4),
                (3, 4)
            );
            assert_eq!(dirty(&m), (4, 0));
            m.finish(&mut gpu, 2, 0);
            assert_eq!(m.vertices.get(3).color, [0.9; 4]);
            let uploaded = if maps() {
                0
            } else {
                4 * size_of::<MeshVertex>()
            };
            assert_eq!(
                m.last_upload_bytes(),
                uploaded,
                "a mapped ring uploads nothing"
            );
            // A new tessellation of the same size rewrites its indices too.
            m.begin();
            place(&mut m, &mut gpu, Owner::Path(0), None, lowered(1, 0.5), 3);
            place(&mut m, &mut gpu, Owner::Path(1), None, lowered(3, 0.9), 4);
            assert_eq!(dirty(&m), (4, 4));
        });
    }

    #[test]
    fn a_slot_of_another_size_moves_past_the_last_and_the_ranges_left_behind_are_laid_out_again() {
        both(|| {
            let mut gpu = gpu();
            let mut m = ResidentMeshes::new();
            let n = COMPACT_FLOOR / 2;
            m.begin();
            place(&mut m, &mut gpu, Owner::Path(0), None, lowered(1, 0.5), n);
            place(&mut m, &mut gpu, Owner::Mesh(0), None, lowered(1, 0.5), n);
            m.finish(&mut gpu, 1, 1);
            // The path grows: its vertices lie past the mesh's, its old ones
            // are dead, and its indices still come first, the mesh's after.
            m.begin();
            assert_eq!(
                place(
                    &mut m,
                    &mut gpu,
                    Owner::Path(0),
                    None,
                    lowered(2, 0.5),
                    n + 1
                ),
                (0, n as u32 + 1)
            );
            assert_eq!(m.paths[0].map(|p| p.vertices), Some(2 * n as u32));
            assert_eq!(
                place(&mut m, &mut gpu, Owner::Mesh(0), None, lowered(1, 0.5), n),
                (n as u32 + 1, n as u32)
            );
            m.finish(&mut gpu, 1, 1);
            assert_eq!(m.dead_vertices, n);
            assert_eq!(m.indices.len(), 2 * n + 1);
            // Both grown, the dead outnumber the live: the next frame starts over.
            m.begin();
            place(
                &mut m,
                &mut gpu,
                Owner::Path(0),
                None,
                lowered(3, 0.5),
                n + 2,
            );
            place(
                &mut m,
                &mut gpu,
                Owner::Mesh(0),
                None,
                lowered(2, 0.5),
                n + 1,
            );
            m.finish(&mut gpu, 1, 1);
            assert!(m.dead_vertices * 2 > m.vertices.len());
            m.begin();
            assert_eq!(
                m.indices_of(Owner::Path(0)),
                None,
                "every slot is laid out again"
            );
            assert_eq!(
                place(
                    &mut m,
                    &mut gpu,
                    Owner::Path(0),
                    None,
                    lowered(3, 0.5),
                    n + 2
                ),
                (0, n as u32 + 2)
            );
            assert_eq!(
                place(
                    &mut m,
                    &mut gpu,
                    Owner::Mesh(0),
                    None,
                    lowered(2, 0.5),
                    n + 1
                ),
                (n as u32 + 2, n as u32 + 1)
            );
            m.finish(&mut gpu, 1, 1);
            assert_eq!(m.dead_vertices, 0);
            assert_eq!(
                m.indices.get(n + 2),
                n as u32 + 2,
                "a moved slot's indices follow it"
            );
        });
    }

    #[test]
    fn each_frame_sees_every_write_before_it_whichever_buffer_it_lies_in() {
        both(|| {
            let mut gpu = gpu();
            let mut m = ResidentMeshes::new();
            let mut frame = |m: &mut ResidentMeshes, a: f32, b: f32| {
                m.begin();
                place(m, &mut gpu, Owner::Path(0), None, lowered(1, a), 3);
                place(m, &mut gpu, Owner::Path(1), None, lowered(1, b), 3);
                m.finish(&mut gpu, 2, 0);
            };
            frame(&mut m, 0.1, 0.2);
            frame(&mut m, 0.3, 0.2);
            frame(&mut m, 0.3, 0.4);
            frame(&mut m, 0.3, 0.4);
            assert_eq!(m.vertices.get(0).color, [0.3; 4]);
            assert_eq!(m.vertices.get(3).color, [0.4; 4]);
            assert_eq!(m.indices.get(4), 4);
        });
    }

    #[test]
    fn a_capture_lowers_a_slot_apart_and_lets_it_go_once_it_stops() {
        both(|| {
            let mut gpu = gpu();
            let mut m = ResidentMeshes::new();
            let frame = |m: &mut ResidentMeshes, gpu: &mut CpuRaster, captured: bool| {
                m.begin();
                let main = place(m, gpu, Owner::Path(0), None, lowered(1, 0.5), 3);
                let under =
                    captured.then(|| place(m, gpu, Owner::Path(0), Some(0), lowered(1, 0.25), 3));
                m.finish(gpu, 1, 0);
                (main, under)
            };
            let (main, under) = frame(&mut m, &mut gpu, true);
            assert_ne!(
                Some(main),
                under,
                "the capture's origin is not the main walk's"
            );
            assert_eq!(frame(&mut m, &mut gpu, true), (main, under));
            assert_eq!(dirty(&m), (0, 0));
            assert_eq!(m.dead_vertices, 0);
            frame(&mut m, &mut gpu, false);
            assert_eq!(
                m.dead_vertices, 3,
                "the capture no frame lowers is left behind"
            );
            assert_eq!(m.indices_of(Owner::Path(0)), Some(main));
            // A slot past the store's end goes too.
            m.begin();
            m.finish(&mut gpu, 0, 0);
            assert_eq!(m.indices_of(Owner::Path(0)), None);
        });
    }

    #[test]
    fn slots_resized_every_frame_still_index_one_run_in_their_order() {
        both(|| {
            let mut gpu = gpu();
            let mut m = ResidentMeshes::new();
            for f in 0..6u64 {
                m.begin();
                let mut next = 0;
                for i in 0..8u32 {
                    // Every other slot changes size each frame.
                    let n = 3 + (i as usize % 2) * (f as usize % 3);
                    let tint = (f * 8 + i as u64) as f32;
                    let (start, count) =
                        place(&mut m, &mut gpu, Owner::Path(i), None, lowered(f, tint), n);
                    assert_eq!(start, next, "frame {f}: slot {i} follows the last");
                    next = start + count;
                }
                m.finish(&mut gpu, 8, 0);
                assert_eq!(m.indices.len(), next as usize);
                for i in 0..8u32 {
                    let p = m.paths[i as usize].expect("placed");
                    assert_eq!(
                        m.indices.get(p.indices as usize),
                        p.vertices,
                        "frame {f}: slot {i}'s indices name its vertices"
                    );
                    let tint = (f * 8 + i as u64) as f32;
                    for v in p.vertices..p.vertices + p.vertex_count {
                        assert_eq!(
                            m.vertices.get(v as usize).color,
                            [tint; 4],
                            "frame {f}: slot {i}"
                        );
                    }
                }
            }
        });
    }

    #[test]
    fn a_slot_a_whole_lowering_passes_by_writes_its_indices_again() {
        both(|| {
            let mut gpu = gpu();
            let mut m = ResidentMeshes::new();
            m.begin();
            place(&mut m, &mut gpu, Owner::Path(0), None, lowered(1, 0.5), 3);
            place(&mut m, &mut gpu, Owner::Path(1), None, lowered(1, 0.5), 3);
            m.finish(&mut gpu, 2, 0);
            // Path 0 is passed by (culled): path 1's indices go over its own.
            m.begin();
            assert_eq!(
                place(&mut m, &mut gpu, Owner::Path(1), None, lowered(1, 0.5), 3),
                (0, 3)
            );
            m.finish(&mut gpu, 2, 0);
            assert_eq!(m.indices_of(Owner::Path(0)), None);
            m.begin();
            assert_eq!(
                place(&mut m, &mut gpu, Owner::Path(0), None, lowered(1, 0.5), 3),
                (0, 3)
            );
            assert_eq!(
                dirty(&m),
                (0, 3),
                "its vertices stayed, its indices did not"
            );
            place(&mut m, &mut gpu, Owner::Path(1), None, lowered(1, 0.5), 3);
            m.finish(&mut gpu, 2, 0);
            assert_eq!(m.indices.get(0), 0);
            assert_eq!(m.indices.get(3), 3);
        });
    }
}
