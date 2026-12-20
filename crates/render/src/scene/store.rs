//! Per-type compact stores for the retained scene.
//!
//! Each primitive kind lives in its own dense store — solid quads, images,
//! glyph runs, vector paths, meshes — plus the identity-separated
//! transform/brush/clip stores a later stage bumps independently. The
//! stores are SoA/AoS `Vec`s of plain data, never `Vec<Box<dyn …>>`: the whole
//! point is that lowering a frame walks contiguous memory, not a pointer chase.
//!
//! Storage **persists across frames**. `begin_frame` resets a
//! per-store *cursor* to zero without touching the entries; the ingest walk
//! then re-visits each slot in paint order (`ingest_*`), diffing the incoming
//! primitive against the retained entry at that positional slot. A slot is
//! positionally assigned — the Nth quad in the primitive stream is entry N of
//! the quad store, frame after frame, stable because the sole producer
//! re-emits the whole tree in stable pre-order — so an unchanged scene mutates
//! nothing and re-uses last frame's allocations, keeping the counting-allocator
//! bench flat. Growth past the retained length appends (cold); a shrink
//! is trimmed by `finish_frame` at the cursor.
//!
//! Each `ingest_*` returns which revision planes the field-wise comparison
//! moved ([`DirtyPlanes`]) so the caller ([`super::ingest`]) bumps only the
//! planes a change actually touched; an unchanged slot bumps nothing.
//! The store owns the comparison because it owns the entry layout; the field →
//! plane mapping is the primitive semantics [`super::ingest`] documents.
//!
//! Re-lowering a frame reads `get(id)`/`glyphs(run)` back in paint order, which
//! is byte-identical to what an immediate walk of the same primitives would
//! produce (the diff either left the retained value in place, when equal, or
//! overwrote it with the freshly lowered one, when changed).

use std::sync::Arc;

use crate::primitive::{
    AnalyticCapsuleInstance, AnalyticEllipseInstance, AnalyticLineInstance, AnalyticRRectInstance,
    GlyphInstance, GlyphInstanceData, GlyphQuads, GlyphRunDraw, GradientInstance, ImageInstance,
    MeshVertex, Path, PathGeometry, Point, ProgramSlot, ProgramTextures, QuadInstance, Rgba,
    ShaderDraw, ShadowInstance, glyph_instance,
};

use super::ids::{
    ClipChainId, ClipId, GeometryId, ImageId, MeshId, PathId, PrimitiveId, TransformId,
};

/// A retained solid/bordered quad: the resolved GPU instance. The instance is
/// held whole; the diff splits its fields across the transform/geometry/paint
/// planes.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct QuadEntry {
    /// The lowered instance, in world space (origin not yet subtracted — the
    /// per-emit origin lives in the paint-order record so one geometry can be
    /// re-lowered under different layer origins).
    pub instance: QuadInstance,
}

/// A retained image draw: its lowered instance, the texture it samples, and the
/// sampler descriptor selecting filter/address (both resource-plane data — a
/// change of either rebinds the draw's bind group without touching geometry).
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct ImageEntry {
    /// The lowered instance in world space.
    pub instance: ImageInstance,
    /// The sampled texture (resource plane).
    pub texture: viso_gpu::TextureId,
    /// How the texture is sampled (resource plane). The renderer interns this to
    /// a shared `SamplerId`; it is not GPU instance data.
    pub sampler: viso_gpu::SamplerDesc,
    /// The revision of what the texture holds: a texture the renderer redraws
    /// in place (a 3D scene's target) changes it, so the entry's pixels count
    /// as changed though it samples the same texture. `0` for a texture that
    /// never changes.
    pub revision: u64,
}

/// What an image entry samples: its texture, how, and the revision of the
/// texture's content.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct ImageSource {
    pub texture: viso_gpu::TextureId,
    pub sampler: viso_gpu::SamplerDesc,
    pub revision: u64,
}

impl ImageEntry {
    fn new(instance: ImageInstance, source: ImageSource) -> ImageEntry {
        ImageEntry {
            instance,
            texture: source.texture,
            sampler: source.sampler,
            revision: source.revision,
        }
    }

    /// What it samples.
    pub fn source(&self) -> ImageSource {
        ImageSource {
            texture: self.texture,
            sampler: self.sampler,
            revision: self.revision,
        }
    }
}

/// A retained glyph run: the quads it shares with the text that draws them,
/// where they draw, their color and the atlas they sample. The glyphs are
/// kept once, by the text; the run's instances are made from them as it
/// lowers.
#[derive(Debug, Clone, PartialEq)]
pub struct GlyphRunEntry {
    /// The run's glyph quads, `origin` away from where they draw.
    pub quads: GlyphQuads,
    /// What moves each glyph to where it draws.
    pub origin: Point,
    /// Straight linear RGBA color for the whole run (paint plane).
    pub color: Rgba,
    /// Number of glyph instances in this run.
    pub count: u32,
    /// The atlas the run samples (resource plane).
    pub atlas: viso_gpu::TextureId,
    /// Which representation `atlas` holds, and so which pipeline draws the run.
    /// Both lanes share this store: the instances are the same bytes either way.
    pub lane: crate::primitive::GlyphLane,
}

impl GlyphRunEntry {
    /// The entry retaining `draw`.
    pub fn of(draw: &GlyphRunDraw) -> GlyphRunEntry {
        GlyphRunEntry {
            quads: draw.glyphs.clone(),
            origin: draw.origin,
            color: draw.color,
            count: draw.glyphs.len() as u32,
            atlas: draw.atlas,
            lane: draw.lane,
        }
    }

    /// Each glyph's GPU instance where it draws, in order.
    pub fn instances(&self) -> impl ExactSizeIterator<Item = GlyphInstance> + '_ {
        self.quads
            .iter()
            .map(|g| glyph_instance(g, self.origin, self.color))
    }

    /// Whether it draws as `draw` does, its quads aside.
    fn placed_as(&self, draw: &GlyphRunDraw) -> bool {
        self.origin == draw.origin
    }
}

/// Which revision planes an ingested primitive moved at its slot.
/// Returned by every `ingest_*`; the caller ([`super::ingest`]) bumps exactly
/// the planes flagged here and no others. An all-`false` result means the slot
/// was byte-identical — zero store mutation, zero bump.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct DirtyPlanes {
    /// A shape/size field moved: quad size/radius/border width, image/glyph uv,
    /// path commands, mesh positions/indices.
    pub geometry: bool,
    /// A paint field moved: fill/border/tint/vertex color.
    pub paint: bool,
    /// A translation field moved: the world-space position.
    pub transform: bool,
    /// A bound resource changed: image/glyph atlas texture.
    pub resource: bool,
    /// The slot did not exist last frame — a cold structural append. The caller
    /// treats it as a whole-primitive add (bumps geometry + the structural
    /// generation), so the individual field flags stay `false` here.
    pub appended: bool,
}

/// A field diff by bits, not by arithmetic: a rewritten `-0.0` or NaN payload
/// is a change, an unchanged NaN is not, and a whole array compares as one
/// integer vector.
trait Moved {
    fn moved(&self, other: &Self) -> bool;
}

impl Moved for f32 {
    #[inline(always)]
    fn moved(&self, other: &f32) -> bool {
        self.to_bits() != other.to_bits()
    }
}

impl Moved for u32 {
    #[inline(always)]
    fn moved(&self, other: &u32) -> bool {
        self != other
    }
}

/// The position half of a `[x, y, w, h]` field.
#[inline(always)]
fn pos(rect: &[f32; 4]) -> [f32; 2] {
    [rect[0], rect[1]]
}

/// The size half of a `[x, y, w, h]` field.
#[inline(always)]
fn size(rect: &[f32; 4]) -> [f32; 2] {
    [rect[2], rect[3]]
}

impl<const N: usize> Moved for [f32; N] {
    #[inline(always)]
    fn moved(&self, other: &[f32; N]) -> bool {
        self.iter()
            .zip(other)
            .fold(0, |bits, (a, b)| bits | (a.to_bits() ^ b.to_bits()))
            != 0
    }
}

impl<const N: usize> Moved for [u32; N] {
    #[inline(always)]
    fn moved(&self, other: &[u32; N]) -> bool {
        self != other
    }
}

impl DirtyPlanes {
    /// A fresh cold-append classification.
    const APPENDED: Self = Self {
        geometry: false,
        paint: false,
        transform: false,
        resource: false,
        appended: true,
    };

    /// Whether any plane moved (including a cold append).
    pub fn any(&self) -> bool {
        self.geometry || self.paint || self.transform || self.resource || self.appended
    }
}

/// Dense store of solid/bordered quads. AoS: one `QuadEntry` per quad, in
/// paint order, addressed by [`PrimitiveId`] via the paint-order record.
/// Entries persist across frames; a cursor walks them.
#[derive(Debug, Default)]
pub struct SolidQuadStore {
    entries: Vec<QuadEntry>,
    cursor: usize,
}

impl SolidQuadStore {
    /// Reset the cursor for a new frame, keeping entries to diff against.
    pub fn begin_frame(&mut self) {
        self.cursor = 0;
    }

    /// Trim entries the frame's walk did not revisit (the scene shrank).
    /// Returns whether a trim happened.
    pub fn finish_frame(&mut self) -> bool {
        if self.cursor < self.entries.len() {
            self.entries.truncate(self.cursor);
            true
        } else {
            false
        }
    }

    /// Diff `instance` against the retained quad at the cursor and advance. If
    /// the slot is new (cold growth) the quad is appended. Returns the slot and
    /// the planes the field-wise comparison moved: `rect_pos` → transform,
    /// `rect_size`/`radius`/`border_width` → geometry, `color`/`border_color` →
    /// paint. An unchanged slot mutates nothing.
    pub fn ingest(&mut self, instance: QuadInstance) -> (GeometryId, DirtyPlanes) {
        let index = self.cursor;
        let dirty = if index < self.entries.len() {
            self.set(GeometryId::new(index as u32), instance)
        } else {
            self.entries.push(QuadEntry { instance });
            DirtyPlanes::APPENDED
        };
        self.cursor += 1;
        (GeometryId::new(index as u32), dirty)
    }

    /// Diff `instance` into the retained entry at `id` in place, outside a
    /// frame's walk, and return the planes it moved.
    pub fn set(&mut self, id: GeometryId, instance: QuadInstance) -> DirtyPlanes {
        let entry = &mut self.entries[id.index() as usize];
        let prev = &entry.instance;
        let dirty = DirtyPlanes {
            transform: prev.rect_pos.moved(&instance.rect_pos),
            geometry: prev.rect_size.moved(&instance.rect_size)
                || prev.radius.moved(&instance.radius)
                || prev.border_width.moved(&instance.border_width),
            paint: prev.color.moved(&instance.color)
                || prev.border_color.moved(&instance.border_color),
            resource: false,
            appended: false,
        };
        if dirty.any() {
            entry.instance = instance;
        }
        dirty
    }

    /// The entry at `id`, or `None` if the slot is out of range.
    pub fn get(&self, id: GeometryId) -> Option<&QuadEntry> {
        self.entries.get(id.index() as usize)
    }

    /// Replace the `removed` slots from `at` with `new`, in order, outside a
    /// frame's walk: the slots after them move by the difference.
    pub(crate) fn splice(
        &mut self,
        at: usize,
        removed: usize,
        new: impl IntoIterator<Item = QuadInstance>,
    ) {
        let new = new.into_iter().map(|instance| QuadEntry { instance });
        self.entries.splice(at..at + removed, new);
    }

    /// Number of live entries.
    pub fn len(&self) -> usize {
        self.entries.len()
    }

    /// Whether the store holds no entries.
    pub fn is_empty(&self) -> bool {
        self.entries.is_empty()
    }
}

/// A retained analytic rounded rectangle: the resolved GPU instance, mirroring
/// [`QuadEntry`] but for the per-corner-radius family.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct AnalyticRRectEntry {
    /// The lowered instance, in world space (origin not yet subtracted).
    pub instance: AnalyticRRectInstance,
}

/// Dense store of analytic rounded rectangles. Same AoS/cursor shape as
/// [`SolidQuadStore`]; the diff splits `rect_pos` → transform,
/// `rect_size`/`radius`/`border_width` → geometry, `color`/`border_color` →
/// paint.
#[derive(Debug, Default)]
pub struct AnalyticRRectStore {
    entries: Vec<AnalyticRRectEntry>,
    cursor: usize,
}

impl AnalyticRRectStore {
    /// Reset the cursor for a new frame, keeping entries to diff against.
    pub fn begin_frame(&mut self) {
        self.cursor = 0;
    }

    /// Trim entries the frame's walk did not revisit. Returns whether a trim
    /// happened.
    pub fn finish_frame(&mut self) -> bool {
        if self.cursor < self.entries.len() {
            self.entries.truncate(self.cursor);
            true
        } else {
            false
        }
    }

    /// Diff `instance` against the retained rrect at the cursor and advance,
    /// appending on cold growth. Returns the slot and the planes the field-wise
    /// comparison moved.
    pub fn ingest(&mut self, instance: AnalyticRRectInstance) -> (GeometryId, DirtyPlanes) {
        let index = self.cursor;
        let dirty = if index < self.entries.len() {
            self.set(GeometryId::new(index as u32), instance)
        } else {
            self.entries.push(AnalyticRRectEntry { instance });
            DirtyPlanes::APPENDED
        };
        self.cursor += 1;
        (GeometryId::new(index as u32), dirty)
    }

    /// Diff `instance` into the retained entry at `id` in place, outside a
    /// frame's walk, and return the planes it moved.
    pub fn set(&mut self, id: GeometryId, instance: AnalyticRRectInstance) -> DirtyPlanes {
        let entry = &mut self.entries[id.index() as usize];
        let prev = &entry.instance;
        let dirty = DirtyPlanes {
            transform: prev.rect_pos.moved(&instance.rect_pos),
            geometry: prev.rect_size.moved(&instance.rect_size)
                || prev.radius.moved(&instance.radius)
                || prev.border_width.moved(&instance.border_width),
            paint: prev.color.moved(&instance.color)
                || prev.border_color.moved(&instance.border_color),
            resource: false,
            appended: false,
        };
        if dirty.any() {
            entry.instance = instance;
        }
        dirty
    }

    /// The entry at `id`, or `None` if the slot is out of range.
    pub fn get(&self, id: GeometryId) -> Option<&AnalyticRRectEntry> {
        self.entries.get(id.index() as usize)
    }

    /// Replace the `removed` slots from `at` with `new`, in order, outside a
    /// frame's walk: the slots after them move by the difference.
    pub(crate) fn splice(
        &mut self,
        at: usize,
        removed: usize,
        new: impl IntoIterator<Item = AnalyticRRectInstance>,
    ) {
        let new = new
            .into_iter()
            .map(|instance| AnalyticRRectEntry { instance });
        self.entries.splice(at..at + removed, new);
    }

    /// Number of live entries.
    pub fn len(&self) -> usize {
        self.entries.len()
    }

    /// Whether the store holds no entries.
    pub fn is_empty(&self) -> bool {
        self.entries.is_empty()
    }
}

/// A retained analytic ellipse: the resolved GPU instance. Like
/// [`AnalyticRRectEntry`] without a per-corner radius —
/// the ellipse radii are derived from `rect_size` in the shader.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct AnalyticEllipseEntry {
    /// The lowered instance, in world space (origin not yet subtracted).
    pub instance: AnalyticEllipseInstance,
}

/// Dense store of analytic ellipses. Same AoS/cursor shape as
/// [`SolidQuadStore`]; the diff splits `rect_pos` → transform,
/// `rect_size`/`border_width` → geometry, `color`/`border_color` → paint.
#[derive(Debug, Default)]
pub struct AnalyticEllipseStore {
    entries: Vec<AnalyticEllipseEntry>,
    cursor: usize,
}

impl AnalyticEllipseStore {
    /// Reset the cursor for a new frame, keeping entries to diff against.
    pub fn begin_frame(&mut self) {
        self.cursor = 0;
    }

    /// Trim entries the frame's walk did not revisit. Returns whether a trim
    /// happened.
    pub fn finish_frame(&mut self) -> bool {
        if self.cursor < self.entries.len() {
            self.entries.truncate(self.cursor);
            true
        } else {
            false
        }
    }

    /// Diff `instance` against the retained ellipse at the cursor and advance,
    /// appending on cold growth. Returns the slot and the moved planes.
    pub fn ingest(&mut self, instance: AnalyticEllipseInstance) -> (GeometryId, DirtyPlanes) {
        let index = self.cursor;
        let dirty = if index < self.entries.len() {
            self.set(GeometryId::new(index as u32), instance)
        } else {
            self.entries.push(AnalyticEllipseEntry { instance });
            DirtyPlanes::APPENDED
        };
        self.cursor += 1;
        (GeometryId::new(index as u32), dirty)
    }

    /// Diff `instance` into the retained entry at `id` in place, outside a
    /// frame's walk, and return the planes it moved.
    pub fn set(&mut self, id: GeometryId, instance: AnalyticEllipseInstance) -> DirtyPlanes {
        let entry = &mut self.entries[id.index() as usize];
        let prev = &entry.instance;
        let dirty = DirtyPlanes {
            transform: prev.rect_pos.moved(&instance.rect_pos),
            geometry: prev.rect_size.moved(&instance.rect_size)
                || prev.border_width.moved(&instance.border_width),
            paint: prev.color.moved(&instance.color)
                || prev.border_color.moved(&instance.border_color),
            resource: false,
            appended: false,
        };
        if dirty.any() {
            entry.instance = instance;
        }
        dirty
    }

    /// The entry at `id`, or `None` if the slot is out of range.
    pub fn get(&self, id: GeometryId) -> Option<&AnalyticEllipseEntry> {
        self.entries.get(id.index() as usize)
    }

    /// Replace the `removed` slots from `at` with `new`, in order, outside a
    /// frame's walk: the slots after them move by the difference.
    pub(crate) fn splice(
        &mut self,
        at: usize,
        removed: usize,
        new: impl IntoIterator<Item = AnalyticEllipseInstance>,
    ) {
        let new = new
            .into_iter()
            .map(|instance| AnalyticEllipseEntry { instance });
        self.entries.splice(at..at + removed, new);
    }

    /// Number of live entries.
    pub fn len(&self) -> usize {
        self.entries.len()
    }

    /// Whether the store holds no entries.
    pub fn is_empty(&self) -> bool {
        self.entries.is_empty()
    }
}

/// A retained analytic capsule: the resolved GPU instance. Byte-identical to
/// [`AnalyticEllipseEntry`] — the corner
/// radius is derived from `rect_size` in the shader.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct AnalyticCapsuleEntry {
    /// The lowered instance, in world space (origin not yet subtracted).
    pub instance: AnalyticCapsuleInstance,
}

/// Dense store of analytic capsules. Same AoS/cursor shape as
/// [`AnalyticEllipseStore`]; the diff splits `rect_pos` → transform,
/// `rect_size`/`border_width` → geometry, `color`/`border_color` → paint.
#[derive(Debug, Default)]
pub struct AnalyticCapsuleStore {
    entries: Vec<AnalyticCapsuleEntry>,
    cursor: usize,
}

impl AnalyticCapsuleStore {
    /// Reset the cursor for a new frame, keeping entries to diff against.
    pub fn begin_frame(&mut self) {
        self.cursor = 0;
    }

    /// Trim entries the frame's walk did not revisit. Returns whether a trim
    /// happened.
    pub fn finish_frame(&mut self) -> bool {
        if self.cursor < self.entries.len() {
            self.entries.truncate(self.cursor);
            true
        } else {
            false
        }
    }

    /// Diff `instance` against the retained capsule at the cursor and advance,
    /// appending on cold growth. Returns the slot and the moved planes.
    pub fn ingest(&mut self, instance: AnalyticCapsuleInstance) -> (GeometryId, DirtyPlanes) {
        let index = self.cursor;
        let dirty = if index < self.entries.len() {
            self.set(GeometryId::new(index as u32), instance)
        } else {
            self.entries.push(AnalyticCapsuleEntry { instance });
            DirtyPlanes::APPENDED
        };
        self.cursor += 1;
        (GeometryId::new(index as u32), dirty)
    }

    /// Diff `instance` into the retained entry at `id` in place, outside a
    /// frame's walk, and return the planes it moved.
    pub fn set(&mut self, id: GeometryId, instance: AnalyticCapsuleInstance) -> DirtyPlanes {
        let entry = &mut self.entries[id.index() as usize];
        let prev = &entry.instance;
        let dirty = DirtyPlanes {
            transform: prev.rect_pos.moved(&instance.rect_pos),
            geometry: prev.rect_size.moved(&instance.rect_size)
                || prev.border_width.moved(&instance.border_width),
            paint: prev.color.moved(&instance.color)
                || prev.border_color.moved(&instance.border_color),
            resource: false,
            appended: false,
        };
        if dirty.any() {
            entry.instance = instance;
        }
        dirty
    }

    /// The entry at `id`, or `None` if the slot is out of range.
    pub fn get(&self, id: GeometryId) -> Option<&AnalyticCapsuleEntry> {
        self.entries.get(id.index() as usize)
    }

    /// Replace the `removed` slots from `at` with `new`, in order, outside a
    /// frame's walk: the slots after them move by the difference.
    pub(crate) fn splice(
        &mut self,
        at: usize,
        removed: usize,
        new: impl IntoIterator<Item = AnalyticCapsuleInstance>,
    ) {
        let new = new
            .into_iter()
            .map(|instance| AnalyticCapsuleEntry { instance });
        self.entries.splice(at..at + removed, new);
    }

    /// Number of live entries.
    pub fn len(&self) -> usize {
        self.entries.len()
    }

    /// Whether the store holds no entries.
    pub fn is_empty(&self) -> bool {
        self.entries.is_empty()
    }
}

/// A retained analytic line: the resolved GPU instance.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct AnalyticLineEntry {
    /// The lowered instance, in world space (origin not yet subtracted).
    pub instance: AnalyticLineInstance,
}

/// Dense store of analytic lines. Same AoS/cursor shape as the other
/// analytic stores; the diff splits `p0`/`p1` → transform,
/// `width`/`cap`/`join`/`miter_limit`/`border_width` → geometry,
/// `color`/`border_color` → paint.
#[derive(Debug, Default)]
pub struct AnalyticLineStore {
    entries: Vec<AnalyticLineEntry>,
    cursor: usize,
}

impl AnalyticLineStore {
    /// Reset the cursor for a new frame, keeping entries to diff against.
    pub fn begin_frame(&mut self) {
        self.cursor = 0;
    }

    /// Trim entries the frame's walk did not revisit. Returns whether a trim
    /// happened.
    pub fn finish_frame(&mut self) -> bool {
        if self.cursor < self.entries.len() {
            self.entries.truncate(self.cursor);
            true
        } else {
            false
        }
    }

    /// Diff `instance` against the retained line at the cursor and advance,
    /// appending on cold growth. Returns the slot and the moved planes.
    pub fn ingest(&mut self, instance: AnalyticLineInstance) -> (GeometryId, DirtyPlanes) {
        let index = self.cursor;
        let dirty = if index < self.entries.len() {
            self.set(GeometryId::new(index as u32), instance)
        } else {
            self.entries.push(AnalyticLineEntry { instance });
            DirtyPlanes::APPENDED
        };
        self.cursor += 1;
        (GeometryId::new(index as u32), dirty)
    }

    /// Diff `instance` into the retained entry at `id` in place, outside a
    /// frame's walk, and return the planes it moved.
    pub fn set(&mut self, id: GeometryId, instance: AnalyticLineInstance) -> DirtyPlanes {
        let entry = &mut self.entries[id.index() as usize];
        let prev = &entry.instance;
        let dirty = DirtyPlanes {
            transform: prev.p0.moved(&instance.p0) || prev.p1.moved(&instance.p1),
            geometry: prev.width.moved(&instance.width)
                || prev.cap.moved(&instance.cap)
                || prev.join.moved(&instance.join)
                || prev.miter_limit.moved(&instance.miter_limit)
                || prev.border_width.moved(&instance.border_width),
            paint: prev.color.moved(&instance.color)
                || prev.border_color.moved(&instance.border_color),
            resource: false,
            appended: false,
        };
        if dirty.any() {
            entry.instance = instance;
        }
        dirty
    }

    /// The entry at `id`, or `None` if the slot is out of range.
    pub fn get(&self, id: GeometryId) -> Option<&AnalyticLineEntry> {
        self.entries.get(id.index() as usize)
    }

    /// Replace the `removed` slots from `at` with `new`, in order, outside a
    /// frame's walk: the slots after them move by the difference.
    pub(crate) fn splice(
        &mut self,
        at: usize,
        removed: usize,
        new: impl IntoIterator<Item = AnalyticLineInstance>,
    ) {
        let new = new
            .into_iter()
            .map(|instance| AnalyticLineEntry { instance });
        self.entries.splice(at..at + removed, new);
    }

    /// Number of live entries.
    pub fn len(&self) -> usize {
        self.entries.len()
    }

    /// Whether the store holds no entries.
    pub fn is_empty(&self) -> bool {
        self.entries.is_empty()
    }
}

/// A retained analytic shadow: the resolved GPU instance.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct AnalyticShadowEntry {
    /// The lowered instance, in world space (origin not yet subtracted).
    pub instance: ShadowInstance,
}

/// Dense store of analytic shadows. Same AoS/cursor shape as the other
/// analytic stores; the diff splits `rect_pos`/`offset` → transform,
/// `rect_size`/`radius`/`sigma`/`spread`/`shape` → geometry, `color` → paint.
#[derive(Debug, Default)]
pub struct AnalyticShadowStore {
    entries: Vec<AnalyticShadowEntry>,
    cursor: usize,
}

impl AnalyticShadowStore {
    /// Reset the cursor for a new frame, keeping entries to diff against.
    pub fn begin_frame(&mut self) {
        self.cursor = 0;
    }

    /// Trim entries the frame's walk did not revisit. Returns whether a trim
    /// happened.
    pub fn finish_frame(&mut self) -> bool {
        if self.cursor < self.entries.len() {
            self.entries.truncate(self.cursor);
            true
        } else {
            false
        }
    }

    /// Diff `instance` against the retained shadow at the cursor and advance,
    /// appending on cold growth. Returns the slot and the moved planes.
    pub fn ingest(&mut self, instance: ShadowInstance) -> (GeometryId, DirtyPlanes) {
        let index = self.cursor;
        let dirty = if index < self.entries.len() {
            self.set(GeometryId::new(index as u32), instance)
        } else {
            self.entries.push(AnalyticShadowEntry { instance });
            DirtyPlanes::APPENDED
        };
        self.cursor += 1;
        (GeometryId::new(index as u32), dirty)
    }

    /// Diff `instance` into the retained entry at `id` in place, outside a
    /// frame's walk, and return the planes it moved.
    pub fn set(&mut self, id: GeometryId, instance: ShadowInstance) -> DirtyPlanes {
        let entry = &mut self.entries[id.index() as usize];
        let prev = &entry.instance;
        let dirty = DirtyPlanes {
            transform: prev.rect_pos.moved(&instance.rect_pos)
                || prev.offset.moved(&instance.offset),
            geometry: prev.rect_size.moved(&instance.rect_size)
                || prev.radius.moved(&instance.radius)
                || prev.sigma.moved(&instance.sigma)
                || prev.spread.moved(&instance.spread)
                || prev.shape.moved(&instance.shape)
                || prev.inner.moved(&instance.inner),
            paint: prev.color.moved(&instance.color),
            resource: false,
            appended: false,
        };
        if dirty.any() {
            entry.instance = instance;
        }
        dirty
    }

    /// The entry at `id`, or `None` if the slot is out of range.
    pub fn get(&self, id: GeometryId) -> Option<&AnalyticShadowEntry> {
        self.entries.get(id.index() as usize)
    }

    /// Replace the `removed` slots from `at` with `new`, in order, outside a
    /// frame's walk: the slots after them move by the difference.
    pub(crate) fn splice(
        &mut self,
        at: usize,
        removed: usize,
        new: impl IntoIterator<Item = ShadowInstance>,
    ) {
        let new = new
            .into_iter()
            .map(|instance| AnalyticShadowEntry { instance });
        self.entries.splice(at..at + removed, new);
    }

    /// Number of live entries.
    pub fn len(&self) -> usize {
        self.entries.len()
    }

    /// Whether the store holds no entries.
    pub fn is_empty(&self) -> bool {
        self.entries.is_empty()
    }
}

/// A retained gradient draw: its lowered instance and the LUT texture the
/// renderer binds for it. The instance is finalized during lowering — the
/// renderer resolves `lut_v`/`use_lut` against its LUT atlas before ingest — so
/// the entry holds the whole [`GradientInstance`] plus the atlas `texture` that
/// backs the ramp (the resource plane, like [`ImageEntry`]). A two-stop inline
/// gradient still carries the atlas handle so a later switch to the LUT path is
/// a plain resource diff, not a structural change.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct GradientEntry {
    /// The lowered instance, in world space (origin not yet subtracted).
    pub instance: GradientInstance,
    /// The 1D LUT atlas texture the ramp is baked into (bound per draw).
    pub texture: viso_gpu::TextureId,
    /// The coverage page a path's gradient samples its shape from; the LUT
    /// itself for a fill no page shapes.
    pub cover: viso_gpu::TextureId,
}

/// Dense store of gradient fills. Same AoS/cursor shape as the analytic
/// stores, plus the per-draw LUT texture like [`ImageStore`]; the diff splits
/// `rect_pos` → transform, `rect_size`/`kind`/`extend`/`p0`/`p1`/`lut_v`/
/// `use_lut`, the mask and the cover → geometry, `color0`/`color1` → paint,
/// `texture`/`cover` → resource. A
/// static gradient resolves to the same instance and LUT row every frame (the
/// row is content-addressed and stable), so a steady scene diffs to nothing.
#[derive(Debug, Default)]
pub struct GradientStore {
    entries: Vec<GradientEntry>,
    cursor: usize,
}

impl GradientStore {
    /// Reset the cursor for a new frame, keeping entries to diff against.
    pub fn begin_frame(&mut self) {
        self.cursor = 0;
    }

    /// Trim entries the frame's walk did not revisit. Returns whether a trim
    /// happened.
    pub fn finish_frame(&mut self) -> bool {
        if self.cursor < self.entries.len() {
            self.entries.truncate(self.cursor);
            true
        } else {
            false
        }
    }

    /// Diff `instance`/`texture` against the retained gradient at the cursor and
    /// advance, appending on cold growth. Returns the slot and the moved planes.
    pub fn ingest(
        &mut self,
        instance: GradientInstance,
        texture: viso_gpu::TextureId,
        cover: viso_gpu::TextureId,
    ) -> (GeometryId, DirtyPlanes) {
        let index = self.cursor;
        let dirty = if index < self.entries.len() {
            let prev = &self.entries[index];
            let pi = &prev.instance;
            let dirty = DirtyPlanes {
                transform: pos(&pi.rect).moved(&pos(&instance.rect)),
                geometry: size(&pi.rect).moved(&size(&instance.rect))
                    || pi.kind.moved(&instance.kind)
                    || pi.extend.moved(&instance.extend)
                    || pi.points.moved(&instance.points)
                    || pi.lut_v.moved(&instance.lut_v)
                    || pi.use_lut.moved(&instance.use_lut)
                    || pi.mask.moved(&instance.mask)
                    || pi.mask_radius.moved(&instance.mask_radius)
                    || pi.mask_shape.moved(&instance.mask_shape)
                    || pi.cover.moved(&instance.cover)
                    || pi.frame.moved(&instance.frame),
                paint: pi.color0.moved(&instance.color0) || pi.color1.moved(&instance.color1),
                resource: prev.texture != texture || prev.cover != cover,
                appended: false,
            };
            if dirty.any() {
                self.entries[index] = GradientEntry {
                    instance,
                    texture,
                    cover,
                };
            }
            dirty
        } else {
            self.entries.push(GradientEntry {
                instance,
                texture,
                cover,
            });
            DirtyPlanes::APPENDED
        };
        self.cursor += 1;
        (GeometryId::new(index as u32), dirty)
    }

    /// The entry at `id`, or `None` if the slot is out of range.
    pub fn get(&self, id: GeometryId) -> Option<&GradientEntry> {
        self.entries.get(id.index() as usize)
    }

    /// The gradient-atlas row of each retained gradient that samples one.
    pub(crate) fn lut_rows(&self) -> impl Iterator<Item = f32> + '_ {
        self.entries
            .iter()
            .filter(|e| e.instance.use_lut != 0)
            .map(|e| e.instance.lut_v)
    }

    /// Number of live entries.
    pub fn len(&self) -> usize {
        self.entries.len()
    }

    /// Whether the store holds no entries.
    pub fn is_empty(&self) -> bool {
        self.entries.is_empty()
    }
}

/// A retained user-program draw: the box in world space (origin not yet
/// subtracted), the program's slot, and the parameters encoded as one of its
/// instances.
#[derive(Debug, Clone, PartialEq)]
pub struct ShaderEntry {
    pub rect_pos: [f32; 2],
    pub rect_size: [f32; 2],
    pub program: ProgramSlot,
    pub params: Arc<[u8]>,
    pub textures: ProgramTextures,
}

/// Dense store of user-program draws. The diff splits `rect_pos` →
/// transform, `rect_size`/`program` → geometry, `params` → paint, `textures`
/// → resource. An unchanged node re-emits the same shared `params`, so its
/// diff is a pointer compare.
#[derive(Debug, Default)]
pub struct ShaderStore {
    entries: Vec<ShaderEntry>,
    cursor: usize,
}

impl ShaderStore {
    /// Reset the cursor for a new frame, keeping entries to diff against.
    pub fn begin_frame(&mut self) {
        self.cursor = 0;
    }

    /// Trim entries the frame's walk did not revisit. Returns whether a trim
    /// happened.
    pub fn finish_frame(&mut self) -> bool {
        if self.cursor < self.entries.len() {
            self.entries.truncate(self.cursor);
            true
        } else {
            false
        }
    }

    /// Diff `draw` against the retained entry at the cursor and advance,
    /// appending on cold growth. Returns the slot and the moved planes.
    pub fn ingest(&mut self, draw: &ShaderDraw) -> (GeometryId, DirtyPlanes) {
        let index = self.cursor;
        let rect_pos = [draw.rect.x, draw.rect.y];
        let rect_size = [draw.rect.w, draw.rect.h];
        let dirty = if let Some(prev) = self.entries.get_mut(index) {
            let paint = !Arc::ptr_eq(&prev.params, &draw.params) && prev.params != draw.params;
            let dirty = DirtyPlanes {
                transform: prev.rect_pos != rect_pos,
                geometry: prev.rect_size != rect_size || prev.program != draw.program,
                paint,
                resource: prev.textures != draw.textures,
                appended: false,
            };
            prev.rect_pos = rect_pos;
            prev.rect_size = rect_size;
            prev.program = draw.program;
            prev.textures = draw.textures;
            if !Arc::ptr_eq(&prev.params, &draw.params) {
                prev.params = Arc::clone(&draw.params);
            }
            dirty
        } else {
            self.entries.push(ShaderEntry {
                rect_pos,
                rect_size,
                program: draw.program,
                params: Arc::clone(&draw.params),
                textures: draw.textures,
            });
            DirtyPlanes::APPENDED
        };
        self.cursor += 1;
        (GeometryId::new(index as u32), dirty)
    }

    /// The entry at `id`, or `None` if the slot is out of range.
    pub fn get(&self, id: GeometryId) -> Option<&ShaderEntry> {
        self.entries.get(id.index() as usize)
    }

    /// Number of live entries.
    pub fn len(&self) -> usize {
        self.entries.len()
    }

    /// Whether the store holds no entries.
    pub fn is_empty(&self) -> bool {
        self.entries.is_empty()
    }
}

/// Dense store of image draws. Entries persist across frames.
#[derive(Debug, Default)]
pub struct ImageStore {
    entries: Vec<ImageEntry>,
    cursor: usize,
}

impl ImageStore {
    /// Reset the cursor for a new frame, keeping entries.
    pub fn begin_frame(&mut self) {
        self.cursor = 0;
    }

    /// Trim entries the frame did not revisit. Returns whether a trim happened.
    pub fn finish_frame(&mut self) -> bool {
        if self.cursor < self.entries.len() {
            self.entries.truncate(self.cursor);
            true
        } else {
            false
        }
    }

    /// Diff an image against the retained entry at the cursor and advance,
    /// appending on cold growth. `rect_pos`/`mask_pos` → transform;
    /// `rect_size`/`uv_pos`/`uv_size`/`mask_size`/`mask_radius`/`mask_shape`/`turn` →
    /// geometry;
    /// `color` (tint), `tone` and `recolor` → paint; `texture`/`sampler` →
    /// resource (a sampler change rebinds the bind group, like a texture swap).
    pub fn ingest(
        &mut self,
        instance: ImageInstance,
        source: ImageSource,
    ) -> (ImageId, DirtyPlanes) {
        let index = self.cursor;
        let dirty = if index < self.entries.len() {
            self.set(ImageId::new(index as u32), instance, source)
        } else {
            self.entries.push(ImageEntry::new(instance, source));
            DirtyPlanes::APPENDED
        };
        self.cursor += 1;
        (ImageId::new(index as u32), dirty)
    }

    /// Diff an image into the retained entry at `id` in place, outside a
    /// frame's walk, and return the planes it moved.
    pub fn set(
        &mut self,
        id: ImageId,
        instance: ImageInstance,
        source: ImageSource,
    ) -> DirtyPlanes {
        let entry = &mut self.entries[id.index() as usize];
        let pi = &entry.instance;
        let dirty = DirtyPlanes {
            transform: pi.rect_pos.moved(&instance.rect_pos)
                || pi.mask_pos.moved(&instance.mask_pos),
            geometry: pi.rect_size.moved(&instance.rect_size)
                || pi.uv_pos.moved(&instance.uv_pos)
                || pi.uv_size.moved(&instance.uv_size)
                || pi.mask_size.moved(&instance.mask_size)
                || pi.mask_radius.moved(&instance.mask_radius)
                || pi.mask_shape.to_bits() != instance.mask_shape.to_bits()
                || pi.turn.moved(&instance.turn),
            paint: pi.color.moved(&instance.color)
                || pi.tone.moved(&instance.tone)
                || pi.recolor.moved(&instance.recolor),
            resource: entry.source() != source,
            appended: false,
        };
        if dirty.any() {
            *entry = ImageEntry::new(instance, source);
        }
        dirty
    }

    /// The entry at `id`, or `None` if out of range.
    pub fn get(&self, id: ImageId) -> Option<&ImageEntry> {
        self.entries.get(id.index() as usize)
    }

    /// Replace the `removed` slots from `at` with `new`, in order, outside a
    /// frame's walk: the slots after them move by the difference.
    pub(crate) fn splice(
        &mut self,
        at: usize,
        removed: usize,
        new: impl IntoIterator<Item = (ImageInstance, ImageSource)>,
    ) {
        let new = new
            .into_iter()
            .map(|(instance, source)| ImageEntry::new(instance, source));
        self.entries.splice(at..at + removed, new);
    }

    /// Number of live entries.
    pub fn len(&self) -> usize {
        self.entries.len()
    }

    /// Whether the store holds no entries.
    pub fn is_empty(&self) -> bool {
        self.entries.is_empty()
    }
}

/// Dense store of glyph runs, in paint order. Each run shares its glyph
/// quads with the text that draws them, so a run costs a handle, a place and
/// a color however many glyphs it holds; a frame's walk diffs a run against
/// the one its slot held, at once where the text hands back the same quads.
#[derive(Debug, Default)]
pub struct GlyphRunStore {
    runs: Vec<GlyphRunEntry>,
    cursor: usize,
}

impl GlyphRunStore {
    /// Start a new frame: reset the cursor. Run entries persist for the walk
    /// to diff against.
    pub fn begin_frame(&mut self) {
        self.cursor = 0;
    }

    /// Trim run entries the frame did not revisit. Returns whether a trim ran.
    pub fn finish_frame(&mut self) -> bool {
        if self.cursor < self.runs.len() {
            self.runs.truncate(self.cursor);
            true
        } else {
            false
        }
    }

    /// Ingest a run: diff it against the retained run entry at the cursor. A
    /// run whose atlas, place, color and every glyph match last frame bumps
    /// nothing; differing glyphs or place bump geometry, a differing color
    /// bumps paint, a differing atlas or lane bumps resource.
    pub fn ingest_run(&mut self, draw: &GlyphRunDraw) -> (u32, DirtyPlanes) {
        let index = self.cursor;
        self.cursor += 1;
        let Some(was) = self.runs.get_mut(index) else {
            self.runs.push(GlyphRunEntry::of(draw));
            return (index as u32, DirtyPlanes::APPENDED);
        };
        let dirty = Self::diff(was, draw);
        if !was.quads.ptr_eq(&draw.glyphs) || dirty != DirtyPlanes::default() {
            *was = GlyphRunEntry::of(draw);
        }
        (index as u32, dirty)
    }

    /// Ingest a run of one glyph, `glyph` where it draws: as
    /// [`ingest_run`](Self::ingest_run), its quads made only when it differs
    /// from the run its slot held.
    pub fn ingest_one(
        &mut self,
        glyph: GlyphInstanceData,
        color: Rgba,
        atlas: viso_gpu::TextureId,
        lane: crate::primitive::GlyphLane,
    ) -> (u32, DirtyPlanes) {
        let same = self.runs.get(self.cursor).is_some_and(|was| {
            was.quads.len() == 1
                && was.quads[0] == glyph
                && was.origin == Point::ZERO
                && was.color == color
                && was.atlas == atlas
                && was.lane == lane
        });
        if same {
            self.cursor += 1;
            return (self.cursor as u32 - 1, DirtyPlanes::default());
        }
        self.ingest_run(&GlyphRunDraw {
            glyphs: GlyphQuads::from([glyph]),
            origin: Point::ZERO,
            atlas,
            color,
            lane,
        })
    }

    /// The planes `draw` moves from the run `was`.
    fn diff(was: &GlyphRunEntry, draw: &GlyphRunDraw) -> DirtyPlanes {
        DirtyPlanes {
            geometry: !was.placed_as(draw) || was.quads != draw.glyphs,
            paint: was.color != draw.color,
            transform: false,
            // A lane switch is a pipeline switch, which the resource plane
            // already carries: it arrives with a different atlas.
            resource: was.atlas != draw.atlas || was.lane != draw.lane,
            appended: false,
        }
    }

    /// Whether `draw` can replace run `run` in place: as many glyphs, on the
    /// same atlas and lane.
    pub fn fits(&self, run: u32, draw: &GlyphRunDraw) -> bool {
        let Some(entry) = self.runs.get(run as usize) else {
            return false;
        };
        entry.count as usize == draw.glyphs.len()
            && entry.atlas == draw.atlas
            && entry.lane == draw.lane
    }

    /// Whether `draw`'s glyphs cover the rects run `run`'s glyphs cover, one
    /// for one.
    pub fn covers(&self, run: u32, draw: &GlyphRunDraw) -> bool {
        let Some(entry) = self.runs.get(run as usize) else {
            return false;
        };
        if entry.placed_as(draw) && entry.quads.ptr_eq(&draw.glyphs) {
            return true;
        }
        entry.instances().zip(draw.instances()).all(|(a, b)| {
            a.rect_pos == b.rect_pos && a.rect_size == b.rect_size && a.turn == b.turn
        })
    }

    /// Put `draw` in place of run `run`, outside a frame's walk; the run
    /// [`fits`](Self::fits) it. Returns the planes it moved.
    pub fn set(&mut self, run: u32, draw: &GlyphRunDraw) -> DirtyPlanes {
        let was = &mut self.runs[run as usize];
        let dirty = Self::diff(was, draw);
        *was = GlyphRunEntry::of(draw);
        dirty
    }

    /// Replace the `removed` runs from `at` with `new`, outside a frame's
    /// walk.
    pub(crate) fn splice(
        &mut self,
        at: usize,
        removed: usize,
        new: impl IntoIterator<Item = GlyphRunEntry>,
    ) {
        self.runs.splice(at..at + removed, new);
    }

    /// The run entry at slot `run`, or `None` if out of range.
    pub fn run(&self, run: u32) -> Option<&GlyphRunEntry> {
        self.runs.get(run as usize)
    }

    /// Number of runs this frame.
    pub fn len(&self) -> usize {
        self.runs.len()
    }

    /// Whether the store holds no runs.
    pub fn is_empty(&self) -> bool {
        self.runs.is_empty()
    }
}

/// The color/opacity a path is painted with — the per-primitive paint, held
/// separately from the retained [`PathGeometry`] so a recolor never
/// re-tessellates. `fill`/`stroke_color` are straight-linear RGBA
/// matching the source `Path`; `opacity` is a whole-path multiplier (1.0 today,
/// reserved for a group-opacity plane).
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct PathPaint {
    /// Fill color, or `None` for an unfilled path.
    pub fill: Option<Rgba>,
    /// Stroke color, or `None` for an unstroked path.
    pub stroke_color: Option<Rgba>,
    /// Whole-path opacity multiplier applied at lowering.
    pub opacity: f32,
    /// Whether the fill weighs its edge as text ([`crate::PathPaint::text`]).
    pub text: bool,
    /// The gradient the path is painted with, in place of its colors.
    pub ramp: Option<PathRamp>,
}

impl PathPaint {
    /// The paint carried by a source path (fill/stroke color; opacity 1.0),
    /// painted by `ramp` when it has one.
    fn from_path(path: &Path, ramp: Option<PathRamp>) -> PathPaint {
        PathPaint {
            fill: path.fill,
            stroke_color: path.stroke.map(|s| s.color),
            opacity: 1.0,
            text: path.paint.text,
            ramp,
        }
    }
}

/// A gradient resolved for a path's vertices: each vertex's place in the
/// ramp is `map` of its position, the ramp read from row `lut_v` of the
/// gradient atlas.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct PathRamp {
    /// `[a, b, c, d, e, f]`: the place of `(x, y)` is
    /// `(a·x + c·y + e, b·x + d·y + f)`. A linear ramp's parameter is its
    /// `x`; a radial one's is the conic of both, a sweep's their angle.
    pub map: [f32; 6],
    /// A radial ramp's start circle `(d, r0)`, or a sweep's start angle in
    /// `x`.
    pub conic: [f32; 2],
    /// The ramp's row in the gradient atlas.
    pub lut_v: f32,
    /// The atlas generation the row was baked in: a wipe bakes other ramps
    /// into the rows.
    pub lut_epoch: u32,
    /// The alpha the ramp is scaled by.
    pub alpha: f32,
    /// The kind (0 linear, 1 radial, 2 sweep), the extend, then how the
    /// target stores color, a byte each.
    pub mode: u32,
}

impl PathRamp {
    /// The place in the ramp of `p`.
    pub fn at(&self, p: [f32; 2]) -> [f32; 2] {
        let [a, b, c, d, e, f] = self.map;
        [a * p[0] + c * p[1] + e, b * p[0] + d * p[1] + f]
    }
}

/// The placement of a retained [`PathGeometry`] relative to the local space it
/// was tessellated in — the per-primitive transform, held separately so a
/// move/zoom that leaves the shape intact never re-tessellates. This
/// round carries translate + uniform scale; non-uniform scale / rotation route
/// through a geometry rebuild.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct PathTransform {
    /// Translation from the tessellated space to the path's current space.
    pub offset: [f32; 2],
    /// Uniform scale about the tessellated origin (1.0 = as-tessellated).
    pub scale: f32,
}

impl PathTransform {
    /// The identity placement (geometry used exactly as tessellated).
    const IDENTITY: Self = Self {
        offset: [0.0, 0.0],
        scale: 1.0,
    };
}

/// The cache key for a retained tessellation: a translation-invariant structural
/// fingerprint of the outline (see [`Path::geometry_fingerprint`]) paired with
/// the quality bucket it was tessellated at. Two paths with the same key share a
/// tessellation; they differ only by a [`PathTransform`] and/or [`PathPaint`].
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct GeometryKey {
    /// Structural fingerprint of the outline, invariant under translation.
    pub fingerprint: u64,
    /// The quality bucket the geometry was tessellated at.
    pub quality_bucket: u16,
}

/// A retained vector path split into a cached colorless tessellation plus the
/// cheap per-primitive paint/transform layered on at lowering. The
/// geometry is keyed by [`GeometryKey`]; a transform- or paint-only change
/// reuses `geometry` untouched rather than re-running the tessellator.
#[derive(Debug, Clone)]
pub struct PathEntry {
    /// The cache key of `geometry` (structural fingerprint + quality bucket).
    pub geom_key: GeometryKey,
    /// The retained colorless tessellation, in its own local space.
    pub geometry: PathGeometry,
    /// The color/opacity to paint `geometry` with (applied at lowering).
    pub paint: PathPaint,
    /// The placement of `geometry` in the path's current space (applied at
    /// lowering).
    pub xform: PathTransform,
    /// The full source outline, retained so the next frame's diff can classify a
    /// change as geometry / transform-only / paint-only.
    pub path: Path,
    /// Which tessellation `geometry` is: a new one, never an earlier one's,
    /// each time the store builds it.
    pub revision: u64,
}

/// A tessellation made ahead of the walk: its key, the anchor of the
/// outline it was made from, and the geometry, until a path at that anchor
/// takes it whole; from then on `taken` names the entry that holds it, and
/// `geometry` the buffer it gave back.
#[derive(Debug)]
struct Prepared {
    key: GeometryKey,
    from: Point,
    geometry: PathGeometry,
    taken: Option<usize>,
}

/// Dense store of vector paths with an in-line retessellation cache. A
/// path whose structural fingerprint and quality bucket are unchanged reuses its
/// cached [`PathGeometry`]; the tessellator runs only on a geometry change. A
/// pure translation/uniform-scale updates [`PathTransform`] and a recolor updates
/// [`PathPaint`], both without touching the geometry.
#[derive(Debug, Default)]
pub struct VectorPathStore {
    entries: Vec<PathEntry>,
    cursor: usize,
    /// Tessellations made ahead of the walk, sorted by key, each with the
    /// anchor of the outline it was made from: the key holds no position, so
    /// every path of the key the walk meets takes a copy moved to its own.
    prepared: Vec<Prepared>,
    /// Commands the last walk tessellated: a store that churned keeps
    /// preparing.
    churned: usize,
    /// Commands this walk tessellated so far.
    churning: usize,
    /// Geometries an entry let go of, whose buffers the next tessellation
    /// made ahead fills.
    spare: Vec<PathGeometry>,
    /// The revision the next tessellation takes.
    revisions: u64,
    /// Tessellations this walk replaced in their slot, the last
    /// [`SHIFT_REACH`]: a path an insert shifted to the next slot finds its
    /// geometry here.
    displaced: Vec<Displaced>,
}

/// A slot's tessellation before the walk replaced it, with the outline and
/// placement it drew.
#[derive(Debug)]
struct Displaced {
    key: GeometryKey,
    xform: PathTransform,
    path: Path,
    geometry: PathGeometry,
}

/// How far an insert or a removal may shift a path and its tessellation
/// still be found: the slots displaced behind the cursor and ahead of it.
const SHIFT_REACH: usize = 8;

/// `dst` made `src`, keeping its command buffer.
fn copy_path(dst: &mut Path, src: &Path) {
    dst.cmds.clear();
    dst.cmds.extend_from_slice(&src.cmds);
    dst.fill = src.fill;
    dst.stroke = src.stroke;
    dst.shadow = src.shadow;
    dst.paint.clone_from(&src.paint);
}

/// Commands of the paths a frame misses above which their tessellation is
/// forked across the pool. Below it a fork costs more than it saves.
pub const PARALLEL_PATH_COMMANDS: usize = 4096;

/// Commands one forked job takes at least.
const JOB_COMMANDS: usize = 1024;

impl VectorPathStore {
    /// The gradient-atlas row of each retained path a gradient paints.
    pub(crate) fn lut_rows(&self) -> impl Iterator<Item = f32> + '_ {
        self.entries
            .iter()
            .filter_map(|e| e.paint.ramp.map(|ramp| ramp.lut_v))
    }

    /// Reset the cursor for a new frame, keeping entries (and their cached
    /// tessellations) to diff against.
    pub fn begin_frame(&mut self) {
        self.cursor = 0;
        self.churning = 0;
    }

    /// Whether a walk over paths of `commands` commands in all should
    /// tessellate its misses ahead: a cold store or one that churned last
    /// frame, with enough work to share.
    pub fn worth_preparing(&self, commands: usize) -> bool {
        commands >= PARALLEL_PATH_COMMANDS
            && (self.entries.is_empty() || self.churned >= PARALLEL_PATH_COMMANDS)
    }

    /// Tessellate ahead, through `join`, every path of `paths` whose geometry
    /// no entry holds at `device_scale`'s quality. Returns the jobs it forked.
    pub fn prepare<'a>(
        &mut self,
        paths: impl Iterator<Item = &'a Path>,
        device_scale: f32,
        join: impl FnOnce(&mut [&mut (dyn FnMut() + Send)]),
    ) -> u32 {
        self.prepared.clear();
        let bucket = quality_bucket(device_scale, DEFAULT_QUALITY);
        let mut held: Vec<u64> = self
            .entries
            .iter()
            .filter(|e| e.geom_key.quality_bucket == bucket)
            .map(|e| e.geom_key.fingerprint)
            .collect();
        held.sort_unstable();
        let mut misses: Vec<(GeometryKey, &Path)> = Vec::new();
        for path in paths {
            let fingerprint = path.geometry_fingerprint();
            if held.binary_search(&fingerprint).is_err() {
                let key = GeometryKey {
                    fingerprint,
                    quality_bucket: bucket,
                };
                misses.push((key, path));
            }
        }
        misses.sort_unstable_by_key(|(key, _)| key.fingerprint);
        misses.dedup_by_key(|(key, _)| key.fingerprint);
        let commands: usize = misses.iter().map(|(_, p)| p.cmds.len()).sum();
        if misses.len() < 2 || commands < PARALLEL_PATH_COMMANDS {
            return 0;
        }
        let mut made: Vec<PathGeometry> = (0..misses.len())
            .map(|_| self.spare.pop().unwrap_or_default())
            .collect();
        // Contiguous runs of about equal work, one job each.
        let jobs = (commands / JOB_COMMANDS).clamp(2, misses.len());
        let per = commands.div_ceil(jobs);
        // Each job's misses and the slots its geometry lands in.
        type Run<'r, 'p> = (&'r [(GeometryKey, &'p Path)], &'r mut [PathGeometry]);
        let mut runs: Vec<Run> = Vec::new();
        let (mut rest, mut out) = (&misses[..], &mut made[..]);
        while !rest.is_empty() {
            let mut take = 0;
            let mut work = 0;
            while take < rest.len() && (take == 0 || work < per) {
                work += rest[take].1.cmds.len();
                take += 1;
            }
            let (run, tail) = rest.split_at(take);
            let (slots, tail_out) = std::mem::take(&mut out).split_at_mut(take);
            runs.push((run, slots));
            rest = tail;
            out = tail_out;
        }
        let mut closures: Vec<_> = runs
            .iter_mut()
            .map(|(run, slots)| {
                move || {
                    for ((key, path), geometry) in run.iter().zip(slots.iter_mut()) {
                        path.tessellate_geometry_into(key.quality_bucket, geometry);
                    }
                }
            })
            .collect();
        let forked = closures.len() as u32;
        let mut jobs: Vec<&mut (dyn FnMut() + Send)> = closures
            .iter_mut()
            .map(|c| c as &mut (dyn FnMut() + Send))
            .collect();
        join(&mut jobs);
        drop(jobs);
        drop(closures);
        drop(runs);
        self.prepared.extend(
            misses
                .iter()
                .zip(made)
                .map(|((key, path), geometry)| Prepared {
                    key: *key,
                    from: anchor_of(path),
                    geometry,
                    taken: None,
                }),
        );
        forked
    }

    /// `out` made the geometry of `path` at `key`, for the entry at `slot`:
    /// what was made ahead for its key, taken whole by the first path where
    /// it was made and moved from there for the rest (outlines of one key are
    /// one shape up to a move), else tessellated into it.
    fn geometry(&mut self, path: &Path, key: GeometryKey, out: &mut PathGeometry, slot: usize) {
        self.churning += path.cmds.len();
        if let Ok(at) = self
            .prepared
            .binary_search_by_key(&key.fingerprint, |p| p.key.fingerprint)
            && self.prepared[at].key == key
        {
            let to = anchor_of(path);
            let made = &mut self.prepared[at];
            let by = [to.x - made.from.x, to.y - made.from.y];
            match made.taken {
                None if by == [0.0, 0.0] => {
                    std::mem::swap(out, &mut made.geometry);
                    made.taken = Some(slot);
                }
                None => out.copy_moved(&made.geometry, by),
                Some(entry) => out.copy_moved(&self.entries[entry].geometry, by),
            }
            return;
        }
        if self.reuse_shifted(path, key, out, slot) {
            // Moved, not tessellated: no churn.
            self.churning -= path.cmds.len();
            return;
        }
        path.tessellate_geometry_into(key.quality_bucket, out);
    }

    /// Make `out` the geometry of a slot an insert or removal shifted
    /// `path` from: one this walk displaced, or one ahead of `slot`, whose
    /// outline `path` is moved whole. Whether one was.
    fn reuse_shifted(
        &mut self,
        path: &Path,
        key: GeometryKey,
        out: &mut PathGeometry,
        slot: usize,
    ) -> bool {
        // Where the geometry of `from` drawn under `xform` moves to draw
        // `path` with no transform.
        let moved_by = |from: &Path, xform: PathTransform| {
            (xform.scale == 1.0)
                .then(|| path.translation_from(from))
                .flatten()
                .map(|t| [t[0] + xform.offset[0], t[1] + xform.offset[1]])
        };
        let behind = self.displaced.iter().enumerate().find_map(|(at, d)| {
            (d.key == key)
                .then(|| moved_by(&d.path, d.xform))
                .flatten()
                .map(|by| (at, by))
        });
        if let Some((at, by)) = behind {
            let d = self.displaced.swap_remove(at);
            if by == [0.0, 0.0] {
                self.spare.push(std::mem::replace(out, d.geometry));
            } else {
                out.copy_moved(&d.geometry, by);
                self.spare.push(d.geometry);
            }
            return true;
        }
        let ahead = (self
            .entries
            .iter()
            .enumerate()
            .skip(slot + 1)
            .take(SHIFT_REACH))
        .find_map(|(at, e)| {
            (e.geom_key == key)
                .then(|| moved_by(&e.path, e.xform))
                .flatten()
                .map(|by| (at, by))
        });
        if let Some((at, by)) = ahead {
            out.copy_moved(&self.entries[at].geometry, by);
            return true;
        }
        false
    }

    /// Trim entries the frame did not revisit. Returns whether a trim ran.
    pub fn finish_frame(&mut self) -> bool {
        // What was made ahead and not taken is kept for its buffers, as many
        // as a frame of the store could fill.
        let keep = self.cursor.max(self.entries.len());
        for made in self.prepared.drain(..) {
            if self.spare.len() < keep {
                self.spare.push(made.geometry);
            }
        }
        self.spare
            .extend(self.displaced.drain(..).map(|d| d.geometry));
        self.spare.truncate(keep);
        self.churned = self.churning;
        if self.cursor < self.entries.len() {
            self.entries.truncate(self.cursor);
            true
        } else {
            false
        }
    }

    /// Diff a path against the retained entry at the cursor, classifying the
    /// change into independent planes:
    ///
    /// - **geometry** — the structural fingerprint or quality bucket changed:
    ///   re-tessellate into a fresh [`PathGeometry`]. This is the only path that
    ///   runs the tessellator (and the only one the `path_tessellations` counter
    ///   counts).
    /// - **transform-only** — the outline is the previous one shifted by a pure
    ///   translation: reuse the cached geometry, update [`PathTransform`].
    /// - **paint-only** — only fill/stroke color moved: reuse the cached
    ///   geometry, update [`PathPaint`].
    ///
    /// A fully equal path is a cache hit (no planes). Cold growth appends and
    /// tessellates once.
    pub fn ingest(&mut self, path: &Path, device_scale: f32) -> (PathId, DirtyPlanes) {
        self.ingest_painted(path, None, device_scale)
    }

    /// [`ingest`](Self::ingest) `path`, painted by `ramp` when it has one.
    pub fn ingest_painted(
        &mut self,
        path: &Path,
        ramp: Option<PathRamp>,
        device_scale: f32,
    ) -> (PathId, DirtyPlanes) {
        let index = self.cursor;
        let dirty = if index < self.entries.len() {
            self.set_painted(PathId::new(index as u32), path, ramp, device_scale)
        } else {
            let entry = self.made(path, ramp, device_scale, index);
            self.entries.push(entry);
            DirtyPlanes::APPENDED
        };
        self.cursor += 1;
        (PathId::new(index as u32), dirty)
    }

    /// A new entry of `path` at `device_scale`'s quality, for slot `slot`.
    fn made(
        &mut self,
        path: &Path,
        ramp: Option<PathRamp>,
        device_scale: f32,
        slot: usize,
    ) -> PathEntry {
        // No cached bucket to hold: the bucket is chosen from the identity
        // (bucket 0) baseline for this device scale.
        let bucket = quality_bucket(device_scale, DEFAULT_QUALITY);
        let geom_key = GeometryKey {
            fingerprint: path.geometry_fingerprint(),
            quality_bucket: bucket,
        };
        let mut geometry = self.spare.pop().unwrap_or_default();
        self.geometry(path, geom_key, &mut geometry, slot);
        self.revisions += 1;
        PathEntry {
            geom_key,
            geometry,
            paint: PathPaint::from_path(path, ramp),
            xform: PathTransform::IDENTITY,
            path: path.clone(),
            revision: self.revisions,
        }
    }

    /// Whether `path` at `device_scale` is the entry at `id`'s outline moved
    /// whole, or recolored: its tessellation held, as [`set`](Self::set)
    /// keeps it.
    pub(crate) fn holds_shape(&self, id: PathId, path: &Path, device_scale: f32) -> bool {
        self.entries.get(id.index() as usize).is_some_and(|prev| {
            let bucket = quality_bucket(device_scale, prev.geom_key.quality_bucket);
            path.geometry_fingerprint() == prev.geom_key.fingerprint
                && bucket == prev.geom_key.quality_bucket
                && path.translation_from(&prev.path).is_some()
        })
    }

    /// Replace the `removed` slots from `at` with the paths `new`, in order,
    /// each tessellated at `device_scale`'s quality, outside a frame's walk:
    /// the slots after them move by the difference.
    pub(crate) fn splice<'a>(
        &mut self,
        at: usize,
        removed: usize,
        new: impl IntoIterator<Item = &'a Path>,
        device_scale: f32,
    ) {
        let gone: Vec<PathEntry> = self.entries.drain(at..at + removed).collect();
        self.spare.extend(gone.into_iter().map(|e| e.geometry));
        let made: Vec<PathEntry> = new
            .into_iter()
            .enumerate()
            .map(|(j, path)| self.made(path, None, device_scale, at + j))
            .collect();
        self.entries.splice(at..at, made);
    }

    /// Diff `path` against the entry at `id`, which holds it after, as
    /// [`ingest`](Self::ingest) diffs it against the entry at the cursor.
    pub fn set(&mut self, id: PathId, path: &Path, device_scale: f32) -> DirtyPlanes {
        self.set_painted(id, path, None, device_scale)
    }

    /// [`set`](Self::set) `path`, painted by `ramp` when it has one.
    pub fn set_painted(
        &mut self,
        id: PathId,
        path: &Path,
        ramp: Option<PathRamp>,
        device_scale: f32,
    ) -> DirtyPlanes {
        let index = id.index() as usize;
        {
            let prev = &self.entries[index];
            // The quality bucket is chosen relative to the bucket this entry is
            // already cached at, so the boundary hysteresis holds across the
            // scale hovering near a step.
            let bucket = quality_bucket(device_scale, prev.geom_key.quality_bucket);
            let fingerprint = path.geometry_fingerprint();
            // The fingerprint is quantized: an outline that keeps it but is
            // not the last one moved whole (reshaped under the quantum, or
            // moved far out where the move is not one vector to within the
            // tolerance) is tessellated anew, not drawn where it was.
            let translation = (fingerprint == prev.geom_key.fingerprint
                && bucket == prev.geom_key.quality_bucket)
                .then(|| path.translation_from(&prev.path))
                .flatten();
            if let Some(d) = translation {
                // Same shape: classify the cheap deltas. A pure translation
                // folds into the transform (relative to the previous placement);
                // color deltas fold into paint. Both reuse the cached geometry.
                let paint = PathPaint::from_path(path, ramp);
                let transform_moved = d != [0.0, 0.0];
                let paint_moved = paint != prev.paint;
                if transform_moved {
                    let prev_xform = prev.xform;
                    self.entries[index].xform = PathTransform {
                        offset: [prev_xform.offset[0] + d[0], prev_xform.offset[1] + d[1]],
                        scale: prev_xform.scale,
                    };
                }
                if paint_moved {
                    self.entries[index].paint = paint;
                }
                // Retain the current source outline for the next frame's diff.
                copy_path(&mut self.entries[index].path, path);
                DirtyPlanes {
                    transform: transform_moved,
                    paint: paint_moved,
                    ..DirtyPlanes::default()
                }
            } else {
                // The shape (or its quality) changed: re-tessellate at the
                // current bucket. The new geometry defines a fresh local space,
                // so the transform resets to identity and paint is re-read from
                // the source.
                let geom_key = GeometryKey {
                    fingerprint,
                    quality_bucket: bucket,
                };
                // What the slot drew may be what a path shifted here or
                // later draws.
                let prev = &mut self.entries[index];
                self.displaced.push(Displaced {
                    key: prev.geom_key,
                    xform: prev.xform,
                    path: prev.path.clone(),
                    geometry: std::mem::take(&mut prev.geometry),
                });
                if self.displaced.len() > SHIFT_REACH {
                    let oldest = self.displaced.remove(0);
                    self.spare.push(oldest.geometry);
                }
                let mut geometry = self.spare.pop().unwrap_or_default();
                self.geometry(path, geom_key, &mut geometry, index);
                self.revisions += 1;
                let entry = &mut self.entries[index];
                entry.geom_key = geom_key;
                entry.geometry = geometry;
                entry.revision = self.revisions;
                entry.paint = PathPaint::from_path(path, ramp);
                entry.xform = PathTransform::IDENTITY;
                copy_path(&mut entry.path, path);
                DirtyPlanes {
                    geometry: true,
                    ..DirtyPlanes::default()
                }
            }
        }
    }

    /// The entry at `id`, or `None` if out of range.
    pub fn get(&self, id: PathId) -> Option<&PathEntry> {
        self.entries.get(id.index() as usize)
    }

    /// Number of paths this frame.
    pub fn len(&self) -> usize {
        self.entries.len()
    }

    /// Whether the store holds no paths.
    pub fn is_empty(&self) -> bool {
        self.entries.is_empty()
    }
}

/// Where `path` starts, the origin its geometry fingerprint is taken from.
fn anchor_of(path: &Path) -> Point {
    path.anchor().unwrap_or(Point::new(0.0, 0.0))
}

/// The tessellation quality bucket for the identity device scale (1.0). A path
/// ingested with no scale information tessellates at this bucket.
pub const DEFAULT_QUALITY: u16 = 0;

/// The device scales at which the tessellation quality bucket steps up, in
/// ascending order. A path drawn at a higher device scale needs a finer
/// flatten tolerance to stay smooth, so it rebuilds into a higher bucket once
/// its scale crosses the next boundary.
///
/// Boundaries are the *enter* thresholds: bucket `i` (0-based) covers roughly
/// `[QUALITY_STEPS[i-1], QUALITY_STEPS[i])`. Bucket 0 is the identity scale.
pub(crate) const QUALITY_STEPS: [f32; 3] = [1.5, 2.5, 4.0];

/// Hysteresis band around each bucket boundary, as a fraction of the boundary
/// scale. A bucket only steps *up* once the scale exceeds `boundary * (1 + H)`
/// and only steps *down* once it falls below `boundary * (1 - H)`; between those
/// the previous bucket is held. This stops a scale hovering on a boundary (e.g.
/// a pinch-zoom settling near 2.0×) from re-tessellating every frame.
const QUALITY_HYSTERESIS: f32 = 0.1;

/// The quality bucket a path should tessellate at for `device_scale`, given the
/// bucket it is currently cached at (`prev`).
///
/// Without hysteresis a scale parked on a boundary would flip buckets — and thus
/// re-tessellate — on tiny jitter. Instead each boundary is a band: crossing
/// upward requires `scale > boundary * (1 + H)`, crossing downward requires
/// `scale < boundary * (1 - H)`, and inside the band the previous bucket wins.
/// The result is monotone in `device_scale` and stable across small wobble.
pub fn quality_bucket(device_scale: f32, prev: u16) -> u16 {
    let scale = device_scale.max(0.0);
    let prev = prev as usize;
    // Walk the boundaries; a boundary is "crossed" only outside its hysteresis
    // band, so whether we are moving up or down decides which edge applies.
    let mut bucket = 0usize;
    for (i, &boundary) in QUALITY_STEPS.iter().enumerate() {
        let target = i + 1;
        let crossed = if target <= prev {
            // At or below where we already are: hold this step unless the scale
            // has dropped below the band's lower edge.
            scale >= boundary * (1.0 - QUALITY_HYSTERESIS)
        } else {
            // Above where we are: only step up past the band's upper edge.
            scale >= boundary * (1.0 + QUALITY_HYSTERESIS)
        };
        if crossed {
            bucket = target;
        } else {
            break;
        }
    }
    bucket as u16
}

/// A caller-supplied triangle mesh, stored as its shared vertices/indices
/// (no tessellation — a mesh is already triangulated) and where they go.
#[derive(Debug, Clone)]
pub struct MeshEntry {
    /// The mesh vertices, in the mesh's own space (base-zero indices).
    pub vertices: Arc<[MeshVertex]>,
    /// Triangle-list indices into `vertices` (base-zero).
    pub indices: Arc<[u32]>,
    /// Where the vertices' positions go.
    pub place: crate::primitive::MeshPlace,
    /// Whether its colors take the target's ordered dither.
    pub dither: bool,
    /// What the buffers hold: a new revision, never an earlier one's, each
    /// time it takes others that draw otherwise.
    pub revision: u64,
    /// Where the vertices lie in the mesh's own space.
    pub(crate) spread: Option<Spread>,
}

/// Where a mesh's vertices lie in its own space, and how far past them
/// their extrusion reaches in screen points: kept with its buffers, so a
/// mesh only moved finds its extent without a look at a vertex.
#[derive(Debug, Clone, Copy, PartialEq)]
pub(crate) struct Spread {
    pub(crate) low: [f32; 2],
    pub(crate) high: [f32; 2],
    pub(crate) reach: f32,
}

impl Spread {
    /// The spread of `points`, each a position and its extrusion; `None`
    /// for none.
    pub(crate) fn of(points: impl Iterator<Item = ([f32; 2], [f32; 2])>) -> Option<Spread> {
        points.fold(None, |s: Option<Spread>, (p, x)| {
            let reach = x[0].abs().max(x[1].abs());
            Some(match s {
                None => Spread {
                    low: p,
                    high: p,
                    reach,
                },
                Some(s) => Spread {
                    low: [s.low[0].min(p[0]), s.low[1].min(p[1])],
                    high: [s.high[0].max(p[0]), s.high[1].max(p[1])],
                    reach: s.reach.max(reach),
                },
            })
        })
    }

    /// Its extent where `place` puts it.
    pub(crate) fn placed(self, place: crate::primitive::MeshPlace) -> crate::primitive::Rect {
        let [a, b] = [place.apply(self.low), place.apply(self.high)];
        let (x, y) = (a[0].min(b[0]), a[1].min(b[1]));
        crate::primitive::Rect::new(x, y, a[0].max(b[0]) - x, a[1].max(b[1]) - y)
    }
}

pub(crate) fn mesh_spread(vertices: &[MeshVertex]) -> Option<Spread> {
    Spread::of(vertices.iter().map(|v| (v.pos, v.extrude)))
}

/// Dense store of caller-supplied meshes. Entries persist across frames.
#[derive(Debug, Default)]
pub struct MeshStore {
    entries: Vec<MeshEntry>,
    cursor: usize,
    /// The revision the next buffers taken take.
    revisions: u64,
}

impl MeshStore {
    /// Reset the cursor for a new frame, keeping entries.
    pub fn begin_frame(&mut self) {
        self.cursor = 0;
    }

    /// Trim entries the frame did not revisit. Returns whether a trim ran.
    pub fn finish_frame(&mut self) -> bool {
        if self.cursor < self.entries.len() {
            self.entries.truncate(self.cursor);
            true
        } else {
            false
        }
    }

    /// Diff a mesh against the retained entry at the cursor. The same shared
    /// buffers at the same place → no-op, without a look at a vertex. Index
    /// or vertex position/edge change, or a new place → geometry; a pure
    /// vertex-color change → paint; equal → no-op. The entry keeps the shared
    /// buffers, never a copy. Cold growth appends.
    pub fn ingest(&mut self, mesh: &crate::primitive::Mesh) -> (MeshId, DirtyPlanes) {
        let index = self.cursor;
        let dirty = if index < self.entries.len() {
            self.set(MeshId::new(index as u32), mesh)
        } else {
            self.revisions += 1;
            self.entries.push(MeshEntry {
                vertices: Arc::clone(&mesh.vertices),
                indices: Arc::clone(&mesh.indices),
                place: mesh.place,
                dither: mesh.dither,
                revision: self.revisions,
                spread: mesh_spread(&mesh.vertices),
            });
            DirtyPlanes::APPENDED
        };
        self.cursor += 1;
        (MeshId::new(index as u32), dirty)
    }

    /// Diff `mesh` against the entry at `id`, which holds it after, as
    /// [`ingest`](Self::ingest) diffs it against the entry at the cursor.
    pub fn set(&mut self, id: MeshId, mesh: &crate::primitive::Mesh) -> DirtyPlanes {
        let (vertices, indices) = (&mesh.vertices[..], &mesh.indices[..]);
        let index = id.index() as usize;
        {
            let prev = &self.entries[index];
            let same = Arc::ptr_eq(&prev.vertices, &mesh.vertices)
                && Arc::ptr_eq(&prev.indices, &mesh.indices);
            let structural =
                !same && (prev.indices[..] != *indices || prev.vertices.len() != vertices.len());
            let (mut shape, mut colors) = (structural, false);
            if !structural && !same {
                for (a, b) in prev.vertices.iter().zip(vertices) {
                    if a.pos != b.pos || a.edge != b.edge || a.extrude != b.extrude {
                        shape = true;
                    }
                    if a.color != b.color {
                        colors = true;
                    }
                }
            }
            let geometry = shape || prev.place != mesh.place;
            let paint = colors || prev.dither != mesh.dither;
            if geometry || paint || !same {
                // Other buffers that draw the same keep what was read of them.
                let (revision, spread) = if shape || colors {
                    self.revisions += 1;
                    (self.revisions, mesh_spread(vertices))
                } else {
                    (prev.revision, prev.spread)
                };
                self.entries[index] = MeshEntry {
                    vertices: Arc::clone(&mesh.vertices),
                    indices: Arc::clone(&mesh.indices),
                    place: mesh.place,
                    dither: mesh.dither,
                    revision,
                    spread,
                };
            }
            DirtyPlanes {
                geometry,
                paint,
                transform: false,
                resource: false,
                appended: false,
            }
        }
    }

    /// The entry at `id`, or `None` if out of range.
    pub fn get(&self, id: MeshId) -> Option<&MeshEntry> {
        self.entries.get(id.index() as usize)
    }

    /// Replace the `removed` slots from `at` with `new`, in order, outside a
    /// frame's walk: the slots after them move by the difference.
    pub(crate) fn splice<'a>(
        &mut self,
        at: usize,
        removed: usize,
        new: impl IntoIterator<Item = &'a crate::primitive::Mesh>,
    ) {
        let revisions = &mut self.revisions;
        let new = new.into_iter().map(|mesh| {
            *revisions += 1;
            MeshEntry {
                vertices: Arc::clone(&mesh.vertices),
                indices: Arc::clone(&mesh.indices),
                place: mesh.place,
                dither: mesh.dither,
                revision: *revisions,
                spread: mesh_spread(&mesh.vertices),
            }
        });
        self.entries.splice(at..at + removed, new);
    }

    /// Number of meshes this frame.
    pub fn len(&self) -> usize {
        self.entries.len()
    }

    /// Whether the store holds no meshes.
    pub fn is_empty(&self) -> bool {
        self.entries.is_empty()
    }
}

/// One retained [`LineMesh`](crate::primitive::LineMesh): its shared
/// buffers, its frame and where it goes.
#[derive(Debug, Clone)]
pub struct LineEntry {
    pub vertices: Arc<[crate::primitive::LineVertex]>,
    pub indices: Arc<[u32]>,
    pub frame: crate::primitive::MeshPlace,
    pub place: crate::primitive::MeshPlace,
    /// What the buffers hold, as [`MeshEntry::revision`].
    pub revision: u64,
    /// Where the vertices lie in frame steps.
    pub(crate) spread: Option<Spread>,
}

pub(crate) fn line_spread(vertices: &[crate::primitive::LineVertex]) -> Option<Spread> {
    Spread::of(vertices.iter().map(|v| {
        let [x, y] = v.at();
        ([f32::from(x), f32::from(y)], v.extrude())
    }))
}

impl LineEntry {
    /// Where its unorm16 positions land: its frame, then its place.
    pub fn mapping(&self) -> crate::primitive::MeshPlace {
        self.frame.then(self.place)
    }
}

/// Dense store of line meshes. Entries persist across frames.
#[derive(Debug, Default)]
pub struct LineStore {
    entries: Vec<LineEntry>,
    cursor: usize,
    /// The revision the next buffers taken take.
    revisions: u64,
}

impl LineStore {
    /// Reset the cursor for a new frame, keeping entries.
    pub fn begin_frame(&mut self) {
        self.cursor = 0;
    }

    /// Trim entries the frame did not revisit. Returns whether a trim ran.
    pub fn finish_frame(&mut self) -> bool {
        if self.cursor < self.entries.len() {
            self.entries.truncate(self.cursor);
            true
        } else {
            false
        }
    }

    /// Diff `lines` against the retained entry at the cursor: the same
    /// shared buffers in the same frame and place are a no-op without a look
    /// at a vertex; another place is a geometry change; other buffers are
    /// compared whole.
    pub fn ingest(&mut self, lines: &crate::primitive::LineMesh) -> (MeshId, DirtyPlanes) {
        let index = self.cursor;
        let dirty = if index < self.entries.len() {
            self.set(MeshId::new(index as u32), lines)
        } else {
            self.revisions += 1;
            self.entries.push(LineEntry {
                vertices: Arc::clone(&lines.vertices),
                indices: Arc::clone(&lines.indices),
                frame: lines.frame,
                place: lines.place,
                revision: self.revisions,
                spread: line_spread(&lines.vertices),
            });
            DirtyPlanes::APPENDED
        };
        self.cursor += 1;
        (MeshId::new(index as u32), dirty)
    }

    /// Diff `lines` against the entry at `id`, which holds them after, as
    /// [`ingest`](Self::ingest) diffs them against the entry at the cursor.
    pub fn set(&mut self, id: MeshId, lines: &crate::primitive::LineMesh) -> DirtyPlanes {
        let index = id.index() as usize;
        {
            let prev = &self.entries[index];
            let same = Arc::ptr_eq(&prev.vertices, &lines.vertices)
                && Arc::ptr_eq(&prev.indices, &lines.indices);
            let moved = prev.frame != lines.frame || prev.place != lines.place;
            let shape = !same && (prev.vertices != lines.vertices || prev.indices != lines.indices);
            if !same || moved {
                // Other buffers that draw the same keep what was read of them.
                let (revision, spread) = if shape {
                    self.revisions += 1;
                    (self.revisions, line_spread(&lines.vertices))
                } else {
                    (prev.revision, prev.spread)
                };
                self.entries[index] = LineEntry {
                    vertices: Arc::clone(&lines.vertices),
                    indices: Arc::clone(&lines.indices),
                    frame: lines.frame,
                    place: lines.place,
                    revision,
                    spread,
                };
            }
            DirtyPlanes {
                geometry: moved || shape,
                paint: false,
                transform: false,
                resource: false,
                appended: false,
            }
        }
    }

    /// The entry at `id`, or `None` if out of range.
    pub fn get(&self, id: MeshId) -> Option<&LineEntry> {
        self.entries.get(id.index() as usize)
    }

    /// Replace the `removed` slots from `at` with `new`, in order, outside a
    /// frame's walk: the slots after them move by the difference.
    pub(crate) fn splice<'a>(
        &mut self,
        at: usize,
        removed: usize,
        new: impl IntoIterator<Item = &'a crate::primitive::LineMesh>,
    ) {
        let revisions = &mut self.revisions;
        let new = new.into_iter().map(|lines| {
            *revisions += 1;
            LineEntry {
                vertices: Arc::clone(&lines.vertices),
                indices: Arc::clone(&lines.indices),
                frame: lines.frame,
                place: lines.place,
                revision: *revisions,
                spread: line_spread(&lines.vertices),
            }
        });
        self.entries.splice(at..at + removed, new);
    }

    /// Number of line meshes this frame.
    pub fn len(&self) -> usize {
        self.entries.len()
    }

    /// Whether the store holds none.
    pub fn is_empty(&self) -> bool {
        self.entries.is_empty()
    }
}

/// One retained [`QuadBatch`](crate::primitive::QuadBatch): its shared
/// quads, their place, and the revision of what it draws.
#[derive(Debug, Clone)]
pub struct QuadBatchEntry {
    pub quads: Arc<[crate::primitive::Quad]>,
    pub place: crate::primitive::MeshPlace,
    /// Bumped whenever the batch draws something else: its damage key, so
    /// no quad is hashed.
    pub revision: u64,
}

/// Dense store of quad batches. Entries persist across frames.
#[derive(Debug, Default)]
pub struct QuadBatchStore {
    entries: Vec<QuadBatchEntry>,
    cursor: usize,
    revisions: u64,
}

impl QuadBatchStore {
    /// Reset the cursor for a new frame, keeping entries.
    pub fn begin_frame(&mut self) {
        self.cursor = 0;
    }

    /// Trim entries the frame did not revisit. Returns whether a trim ran.
    pub fn finish_frame(&mut self) -> bool {
        if self.cursor < self.entries.len() {
            self.entries.truncate(self.cursor);
            true
        } else {
            false
        }
    }

    /// Diff `batch` against the retained entry at the cursor, or append it.
    pub fn ingest(&mut self, batch: &crate::primitive::QuadBatch) -> (GeometryId, DirtyPlanes) {
        let index = self.cursor;
        self.cursor += 1;
        if index == self.entries.len() {
            self.revisions += 1;
            self.entries.push(QuadBatchEntry {
                quads: Arc::clone(&batch.quads),
                place: batch.place,
                revision: self.revisions,
            });
            return (GeometryId::new(index as u32), DirtyPlanes::APPENDED);
        }
        let id = GeometryId::new(index as u32);
        (id, self.set(id, batch))
    }

    /// Write `batch` over slot `id`; the planes it moved. The same shared
    /// quads, or equal ones, at the same place move nothing.
    pub fn set(&mut self, id: GeometryId, batch: &crate::primitive::QuadBatch) -> DirtyPlanes {
        let entry = &mut self.entries[id.index() as usize];
        let same_quads = Arc::ptr_eq(&entry.quads, &batch.quads) || entry.quads == batch.quads;
        if same_quads && entry.place == batch.place {
            return DirtyPlanes::default();
        }
        self.revisions += 1;
        entry.quads = Arc::clone(&batch.quads);
        entry.place = batch.place;
        entry.revision = self.revisions;
        DirtyPlanes {
            geometry: true,
            paint: !same_quads,
            transform: false,
            resource: false,
            appended: false,
        }
    }

    /// The entry at `id`, or `None` if out of range.
    pub fn get(&self, id: GeometryId) -> Option<&QuadBatchEntry> {
        self.entries.get(id.index() as usize)
    }

    /// Number of batches this frame.
    pub fn len(&self) -> usize {
        self.entries.len()
    }

    /// Whether the store holds no batches.
    pub fn is_empty(&self) -> bool {
        self.entries.is_empty()
    }
}

/// A retained clip rect. Identity-separated so a clip change bumps the
/// clip plane alone.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct ClipEntry {
    /// The effective clip rect in world space, or `None` for unclipped.
    pub rect: Option<crate::primitive::Rect>,
}

/// Dense store of effective clips referenced by primitives. Entries
/// persist across frames.
#[derive(Debug, Default)]
pub struct ClipStore {
    entries: Vec<ClipEntry>,
    cursor: usize,
}

impl ClipStore {
    /// Reset the cursor for a new frame, keeping entries.
    pub fn begin_frame(&mut self) {
        self.cursor = 0;
    }

    /// Trim entries the frame did not revisit. Returns whether a trim ran.
    pub fn finish_frame(&mut self) -> bool {
        if self.cursor < self.entries.len() {
            self.entries.truncate(self.cursor);
            true
        } else {
            false
        }
    }

    /// Diff a clip against the retained entry at the cursor. A differing rect
    /// bumps the clip plane; cold growth appends. Returns the slot and whether
    /// the clip changed (carried in `DirtyPlanes::geometry`, the clip store's
    /// single plane at this layer — [`super::ingest`] maps it to the clip
    /// revision).
    pub fn ingest(&mut self, rect: Option<crate::primitive::Rect>) -> (ClipId, bool) {
        let index = self.cursor;
        let changed = if index < self.entries.len() {
            let changed = self.entries[index].rect != rect;
            if changed {
                self.entries[index] = ClipEntry { rect };
            }
            changed
        } else {
            self.entries.push(ClipEntry { rect });
            true
        };
        self.cursor += 1;
        (ClipId::new(index as u32), changed)
    }

    /// The entry at `id`, or `None` if out of range.
    pub fn get(&self, id: ClipId) -> Option<&ClipEntry> {
        self.entries.get(id.index() as usize)
    }

    /// Number of clips this frame.
    pub fn len(&self) -> usize {
        self.entries.len()
    }

    /// Whether the store holds no clips.
    pub fn is_empty(&self) -> bool {
        self.entries.is_empty()
    }
}

/// The cache key of a *complex* (path/mask) clip in a resolved chain.
///
/// A rect-only chain resolves to a pure [`ClipChainDescriptor::rect`] and carries
/// no mask key. A chain whose tail is an arbitrary-path clip must be re-rastered
/// into a coverage mask only when one of the inputs that determines the mask's
/// pixels moves; this key is exactly that set, so an unchanged key means the
/// retained mask is still valid and no re-raster is owed. The mask's *pixels*
/// are a function of these fields and nothing else:
///
/// - `geometry_revision` — the path arena's revision the mask was built against;
///   a reparse/edit bumps it and invalidates the mask.
/// - `transform_bucket` — the quantized effective transform (a mask built at one
///   rotation/skew bucket cannot be reused at another; a pure translation folds
///   into the ROI, not the bucket).
/// - `device_scale_q` — the device pixel scale, quantized, since the mask is
///   rasterized in device pixels.
/// - `fill_rule` — nonzero vs even-odd changes which pixels the path covers.
/// - `composition` — how this clip composes with the enclosing chain (intersect
///   is the default; a difference/xor composition covers different pixels).
///
/// Every field is an integer or an already-quantized bucket so the key is
/// `Eq`/`Hash`: comparison is exact, never a float tolerance on the hot path.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct ClipMaskKey {
    /// The path/geometry revision the mask was rasterized against.
    pub geometry_revision: u64,
    /// The quantized effective transform bucket the mask was built under.
    pub transform_bucket: u64,
    /// The device pixel scale, quantized to an integer bucket.
    pub device_scale_q: u32,
    /// The fill rule the coverage was computed with.
    pub fill_rule: ClipFillRule,
    /// How this clip composes with the enclosing chain.
    pub composition: ClipComposition,
}

/// The fill rule a path clip's coverage is computed under (part of the mask key).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum ClipFillRule {
    /// Nonzero winding.
    NonZero,
    /// Even-odd winding.
    EvenOdd,
}

/// How a clip in a resolved chain composes with the clip enclosing it
/// (part of the mask key). Intersection is the default; the others are part of the key
/// because they select different covered pixels for the same geometry.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum ClipComposition {
    /// The child is clipped to the intersection of itself and its parent — the
    /// ordinary nested-clip case.
    Intersect,
    /// The child clips to the region of its parent *outside* this shape.
    Difference,
    /// Symmetric difference.
    Xor,
}

/// A resolved clip chain: the pre-intersected axis-aligned box plus, for a
/// complex tail, the mask key that says whether the retained coverage is still
/// valid.
///
/// This is the "pre-resolved clip descriptor" a [`ClipChainId`] names. Resolving
/// a stack of nested clips folds all the axis-aligned rects into a single
/// [`rect`](Self::rect) **once**; every clipped primitive under the chain reads
/// that one box instead of walking the clip stack per primitive. When the chain
/// is rect-only, `mask` is `None` and the descriptor is complete — there is no
/// path to reparse and no mask to raster. When a complex clip is present, `mask`
/// carries its [`ClipMaskKey`]; an unchanged key across frames means the retained
/// mask stands and is not re-rastered.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct ClipChainDescriptor {
    /// The intersection of every axis-aligned rect in the chain, in world space.
    /// A zero-area rect here is an [empty clip](Self::is_empty): the whole subtree
    /// under this chain draws nothing.
    pub rect: crate::primitive::Rect,
    /// The complex tail's mask key, or `None` for a rect-only chain.
    pub mask: Option<ClipMaskKey>,
}

impl ClipChainDescriptor {
    /// Whether this chain clips everything away: its folded rect has zero area,
    /// so no primitive under it can be visible. The renderer uses this to reject
    /// the whole subtree immediately rather than emit draws that the scissor
    /// would discard pixel by pixel.
    #[inline]
    pub fn is_empty(&self) -> bool {
        self.rect.w <= 0.0 || self.rect.h <= 0.0
    }
}

/// One retained resolved-chain entry: its descriptor and the identity of the
/// input stack it was resolved from.
///
/// `input` is the resolution key — the sequence of clip stores/keys the chain was
/// built from, hashed to a compact fingerprint. It is what lets an unchanged
/// chain skip re-resolution: if the incoming stack fingerprints to the same
/// `input`, the retained `descriptor` is returned untouched — no rect refold, no
/// mask re-raster, no per-primitive tree walk.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct ClipChainEntry {
    /// The fingerprint of the input clip stack this chain was resolved from.
    pub input: u64,
    /// The resolved descriptor.
    pub descriptor: ClipChainDescriptor,
}

/// Dense store of resolved clip chains, populating [`ClipChainId`].
///
/// Mirrors [`ClipStore`]'s retained cursor/diff/truncate discipline: the Nth
/// chain resolved this frame owns the Nth slot, frame after frame. The store's
/// job is to resolve a nested clip stack into one [`ClipChainDescriptor`] exactly
/// once per change: [`resolve`](Self::resolve) compares the incoming stack's
/// fingerprint against the retained entry and, when it matches, returns the
/// cached descriptor without folding anything. A changed fingerprint refolds and
/// reports the change so the caller can bump the clip plane.
#[derive(Debug, Default)]
pub struct ClipChainStore {
    entries: Vec<ClipChainEntry>,
    cursor: usize,
}

impl ClipChainStore {
    /// Reset the cursor for a new frame, keeping entries to diff against.
    pub fn begin_frame(&mut self) {
        self.cursor = 0;
    }

    /// Trim chains the frame did not revisit. Returns whether a trim ran.
    pub fn finish_frame(&mut self) -> bool {
        if self.cursor < self.entries.len() {
            self.entries.truncate(self.cursor);
            true
        } else {
            false
        }
    }

    /// Resolve a nested clip stack into a retained [`ClipChainDescriptor`].
    ///
    /// `rects` is the ordered stack of axis-aligned clip rects (outermost first);
    /// they are pre-intersected into one box. `mask` is the complex tail's key,
    /// or `None`. `input` fingerprints the stack's identity (geometry revisions,
    /// rect identities) so an unchanged stack is recognised without refolding.
    ///
    /// When the retained entry at the cursor carries the same `input`, its
    /// descriptor is returned unchanged — the fold and any mask raster are
    /// skipped. Otherwise the rects are folded (starting from
    /// [`Rect::INFINITE`](crate::primitive::Rect::INFINITE), the intersection
    /// identity), the entry is (re)written, and the change is reported. Returns
    /// the slot, its descriptor, and whether the chain changed.
    pub fn resolve(
        &mut self,
        rects: &[crate::primitive::Rect],
        mask: Option<ClipMaskKey>,
        input: u64,
    ) -> (ClipChainId, ClipChainDescriptor, bool) {
        let index = self.cursor;
        // A retained chain with the same input fingerprint is still valid: hand
        // back the cached descriptor without re-folding or re-rastering.
        if index < self.entries.len() && self.entries[index].input == input {
            self.cursor += 1;
            let entry = self.entries[index];
            return (ClipChainId::new(index as u32), entry.descriptor, false);
        }

        // Cold path: fold the axis-aligned stack once. `INFINITE` is the
        // intersection identity, so an empty stack resolves to unbounded.
        let mut rect = crate::primitive::Rect::INFINITE;
        for r in rects {
            rect = rect.intersect(*r);
        }
        let descriptor = ClipChainDescriptor { rect, mask };
        let entry = ClipChainEntry { input, descriptor };
        if index < self.entries.len() {
            self.entries[index] = entry;
        } else {
            self.entries.push(entry);
        }
        self.cursor += 1;
        (ClipChainId::new(index as u32), descriptor, true)
    }

    /// The resolved descriptor at `id`, or `None` if out of range.
    pub fn get(&self, id: ClipChainId) -> Option<&ClipChainDescriptor> {
        self.entries.get(id.index() as usize).map(|e| &e.descriptor)
    }

    /// Number of resolved chains this frame.
    pub fn len(&self) -> usize {
        self.entries.len()
    }

    /// Whether the store holds no chains.
    pub fn is_empty(&self) -> bool {
        self.entries.is_empty()
    }
}

/// A retained affine transform. Carries the world-space origin an emit
/// subtracts; the identity separation lets a pure move bump this store's plane
/// alone.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct TransformEntry {
    /// The world-space origin subtracted from an emit's geometry (a translation
    /// only, for now — the offscreen-layer origin).
    pub origin: [f32; 2],
}

/// Dense store of transforms. Entries persist across frames.
#[derive(Debug, Default)]
pub struct TransformStore {
    entries: Vec<TransformEntry>,
    cursor: usize,
}

impl TransformStore {
    /// Reset the cursor for a new frame, keeping entries.
    pub fn begin_frame(&mut self) {
        self.cursor = 0;
    }

    /// Trim entries the frame did not revisit. Returns whether a trim ran.
    pub fn finish_frame(&mut self) -> bool {
        if self.cursor < self.entries.len() {
            self.entries.truncate(self.cursor);
            true
        } else {
            false
        }
    }

    /// Diff a transform against the retained entry at the cursor. A differing
    /// origin bumps the transform plane; cold growth appends.
    pub fn ingest(&mut self, origin: [f32; 2]) -> (TransformId, bool) {
        let index = self.cursor;
        let changed = if index < self.entries.len() {
            let changed = self.entries[index].origin != origin;
            if changed {
                self.entries[index] = TransformEntry { origin };
            }
            changed
        } else {
            self.entries.push(TransformEntry { origin });
            true
        };
        self.cursor += 1;
        (TransformId::new(index as u32), changed)
    }

    /// The entry at `id`, or `None` if out of range.
    pub fn get(&self, id: TransformId) -> Option<&TransformEntry> {
        self.entries.get(id.index() as usize)
    }

    /// Number of transforms this frame.
    pub fn len(&self) -> usize {
        self.entries.len()
    }

    /// Whether the store holds no transforms.
    pub fn is_empty(&self) -> bool {
        self.entries.is_empty()
    }
}

/// Reference to a primitive's dense slot, tagged by kind. The paint-order
/// record (`scene::mod`) holds one of these per emitted primitive so
/// re-derivation can pull the right store entry in paint order.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum StoreRef {
    /// Slot in the [`SolidQuadStore`].
    Quad(GeometryId),
    /// Slot in the [`AnalyticRRectStore`].
    AnalyticRRect(GeometryId),
    /// Slot in the [`AnalyticEllipseStore`].
    AnalyticEllipse(GeometryId),
    /// Slot in the [`AnalyticCapsuleStore`].
    AnalyticCapsule(GeometryId),
    /// Slot in the [`AnalyticLineStore`].
    AnalyticLine(GeometryId),
    /// Slot in the [`ImageStore`].
    Image(ImageId),
    /// Slot in the [`GradientStore`].
    Gradient(GeometryId),
    /// Slot in the [`AnalyticShadowStore`].
    AnalyticShadow(GeometryId),
    /// Slot in the [`ShaderStore`].
    Shader(GeometryId),
    /// Run slot in the [`GlyphRunStore`].
    GlyphRun(u32),
    /// Slot in the [`VectorPathStore`].
    Path(PathId),
    /// Slot in the [`MeshStore`].
    Mesh(MeshId),
    /// Slot in the [`QuadBatchStore`].
    QuadBatch(GeometryId),
    /// Slot in the [`LineStore`].
    Lines(MeshId),
    /// A composite draw emitted when a translucent layer closes: an image draw
    /// sampling offscreen pass `pass`, whose resolved instance is the scene's
    /// composite `slot` so lowering reproduces it. The pass index resolves the
    /// sampling bind group from the renderer's live offscreen passes at
    /// lowering time.
    Composite { pass: u32, slot: u32 },
    /// A backdrop composite emitted when a layer with a backdrop opens: an image
    /// draw sampling backdrop capture `capture` over the world-space `rect` the
    /// layer covers. Unlike [`StoreRef::Composite`] the instance cannot be
    /// resolved at record time — the capture's ROI may still grow as later
    /// layers join its group, and its physical target is unassigned until the
    /// post-walk — so only the destination rect and opacity are recorded, as
    /// the scene's backdrop `slot`, and the UVs are derived at lowering time.
    BackdropComposite { capture: u32, slot: u32 },
    /// A frosted material composite: backdrop capture `capture` resolved into a
    /// finished glass surface by the material pipeline. Like
    /// [`StoreRef::BackdropComposite`] the UVs cannot be resolved at record time, so
    /// the surface's rect and its material parameters live in the renderer's
    /// per-frame material record `material` and the instance is built at lowering.
    MaterialComposite { capture: u32, material: u32 },
}

impl std::fmt::Display for StoreRef {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            StoreRef::Quad(_) => write!(f, "quad"),
            StoreRef::AnalyticRRect(_) => write!(f, "analytic-rrect"),
            StoreRef::AnalyticEllipse(_) => write!(f, "analytic-ellipse"),
            StoreRef::AnalyticCapsule(_) => write!(f, "analytic-capsule"),
            StoreRef::AnalyticLine(_) => write!(f, "analytic-line"),
            StoreRef::Image(_) => write!(f, "image"),
            StoreRef::Gradient(_) => write!(f, "gradient"),
            StoreRef::AnalyticShadow(_) => write!(f, "analytic-shadow"),
            StoreRef::Shader(_) => write!(f, "shader"),
            StoreRef::GlyphRun(_) => write!(f, "glyph-run"),
            StoreRef::Path(_) => write!(f, "path"),
            StoreRef::Mesh(_) => write!(f, "mesh"),
            StoreRef::QuadBatch(_) => write!(f, "quad-batch"),
            StoreRef::Lines(_) => write!(f, "lines"),
            StoreRef::Composite { .. } => write!(f, "composite"),
            StoreRef::BackdropComposite { .. } => write!(f, "backdrop-composite"),
            StoreRef::MaterialComposite { .. } => write!(f, "material-composite"),
        }
    }
}

/// A primitive id is a plain positional index this stage; kept as a helper so
/// the paint-order record and the diff agree on the mapping.
pub fn primitive_id(order_index: usize) -> PrimitiveId {
    PrimitiveId::new(order_index as u32)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::primitive::{PathCmd, Point, Rgba};

    /// A filled path with one curved edge, so a finer quality bucket flattens
    /// it into more vertices (the observable effect of a bucket change).
    fn curved_path() -> Path {
        Path {
            cmds: vec![
                PathCmd::MoveTo(Point::new(0.0, 0.0)),
                PathCmd::CubicTo(
                    Point::new(40.0, 80.0),
                    Point::new(80.0, -40.0),
                    Point::new(120.0, 40.0),
                ),
                PathCmd::LineTo(Point::new(120.0, 0.0)),
                PathCmd::Close,
            ],
            fill: Some(Rgba::new(1.0, 0.0, 0.0, 1.0)),
            stroke: None,
            shadow: None,
            paint: Default::default(),
        }
    }

    #[test]
    fn a_shared_mesh_again_is_unchanged_and_moved_is_geometry() {
        use crate::primitive::{Mesh, MeshPlace, MeshVertex};
        let v = |x: f32| MeshVertex::new([x, 0.0], [1.0, 0.0, 0.0, 1.0], 1.0);
        let mesh = Mesh::new(vec![v(0.0), v(1.0), v(2.0)], vec![0, 1, 2]);
        let mut store = MeshStore::default();
        store.begin_frame();
        assert!(store.ingest(&mesh).1.appended);
        store.begin_frame();
        let (id, dirty) = store.ingest(&mesh.clone());
        assert!(!dirty.any(), "the same buffers are not looked at");
        let moved = mesh.clone().placed(MeshPlace {
            scale: [2.0, 2.0],
            offset: [5.0, 0.0],
        });
        store.begin_frame();
        let (_, dirty) = store.ingest(&moved);
        assert!(dirty.geometry && !dirty.paint);
        let entry = store.get(id).unwrap();
        assert!(
            std::sync::Arc::ptr_eq(&entry.vertices, &mesh.vertices),
            "kept, not copied"
        );
        assert_eq!(entry.place.apply([1.0, 0.0]), [7.0, 0.0]);
        // Equal content in fresh buffers diffs as before.
        store.begin_frame();
        let recolored = Mesh::new(
            vec![
                v(0.0),
                v(1.0),
                MeshVertex::new([2.0, 0.0], [0.0, 1.0, 0.0, 1.0], 1.0),
            ],
            vec![0, 1, 2],
        )
        .placed(moved.place);
        let (_, dirty) = store.ingest(&recolored);
        assert!(dirty.paint && !dirty.geometry);
    }

    #[test]
    fn quality_bucket_is_monotone_in_scale() {
        // Deep inside each band (past the upper hysteresis edge) the bucket is
        // fixed regardless of history, and rises with scale.
        assert_eq!(quality_bucket(1.0, 0), 0);
        assert_eq!(quality_bucket(2.0, 0), 1);
        assert_eq!(quality_bucket(3.0, 0), 2);
        assert_eq!(quality_bucket(5.0, 0), 3);
    }

    #[test]
    fn quality_bucket_holds_inside_the_hysteresis_band() {
        // The first boundary is 1.5; its band is [1.35, 1.65]. A scale in the
        // band keeps whichever bucket we came from — no flip either way.
        assert_eq!(quality_bucket(1.5, 0), 0, "coming from 0, hold 0 in-band");
        assert_eq!(quality_bucket(1.5, 1), 1, "coming from 1, hold 1 in-band");
        // Only outside the band does the bucket move.
        assert_eq!(quality_bucket(1.66, 0), 1, "past upper edge steps up");
        assert_eq!(quality_bucket(1.34, 1), 0, "below lower edge steps down");
    }

    #[test]
    fn quality_bucket_does_not_flap_across_a_boundary() {
        // Simulate a scale wobbling around the 1.5 boundary inside the band:
        // the bucket must not oscillate frame to frame.
        let mut bucket = 0u16;
        for &s in &[1.48, 1.52, 1.49, 1.51, 1.50, 1.47, 1.53] {
            bucket = quality_bucket(s, bucket);
            assert_eq!(bucket, 0, "in-band wobble at {s} must hold bucket 0");
        }
    }

    #[test]
    fn paths_tessellated_ahead_build_what_the_walk_would_have() {
        // Many distinct outlines, enough commands to fork.
        let paths: Vec<Path> = (0..64)
            .map(|i| {
                let mut path = curved_path();
                let mut cmds = vec![PathCmd::MoveTo(Point::new(0.0, 0.0))];
                for k in 0..80 {
                    let x = (k + 1) as f32 * 3.0;
                    cmds.push(PathCmd::LineTo(Point::new(x, ((k * 7) % 13 + i) as f32)));
                }
                cmds.push(PathCmd::Close);
                path.cmds = cmds;
                path
            })
            .collect();
        let mut inline = VectorPathStore::default();
        inline.begin_frame();
        for path in &paths {
            inline.ingest(path, 1.0);
        }
        let mut ahead = VectorPathStore::default();
        ahead.begin_frame();
        let commands = paths.iter().map(|p| p.cmds.len()).sum();
        assert!(ahead.worth_preparing(commands));
        let mut ran = 0;
        let jobs = ahead.prepare(paths.iter(), 1.0, |jobs| {
            for job in jobs.iter_mut() {
                ran += 1;
                job();
            }
        });
        assert!(jobs >= 2);
        assert_eq!(ran, jobs);
        for path in &paths {
            ahead.ingest(path, 1.0);
        }
        for (a, b) in inline.entries.iter().zip(&ahead.entries) {
            assert_eq!(a.geometry, b.geometry);
        }
        // A settled store prepares nothing the next frame.
        ahead.finish_frame();
        ahead.begin_frame();
        for path in &paths {
            ahead.ingest(path, 1.0);
        }
        ahead.finish_frame();
        assert!(!ahead.worth_preparing(commands));
    }

    #[test]
    fn copies_of_one_outline_tessellated_ahead_each_land_in_their_place() {
        // Four copies of each outline, moved apart: one key, four places.
        // Each must get its own place's geometry, not another copy's.
        let paths: Vec<Path> = (0..512)
            .flat_map(|i| {
                (0..4).map(move |copy| {
                    let (dx, dy) = (copy as f32 * 3.0, copy as f32 * 2.0);
                    let mut path = curved_path();
                    let mut cmds = vec![PathCmd::MoveTo(Point::new(dx, dy))];
                    for k in 0..12 {
                        let x = (k + 1) as f32 * 3.0 + dx;
                        cmds.push(PathCmd::LineTo(Point::new(
                            x,
                            ((k * 7) % 13 + i) as f32 + dy,
                        )));
                    }
                    cmds.push(PathCmd::Close);
                    path.cmds = cmds;
                    path
                })
            })
            .collect();
        let mut ahead = VectorPathStore::default();
        ahead.begin_frame();
        let commands = paths.iter().map(|p| p.cmds.len()).sum();
        assert!(ahead.worth_preparing(commands));
        assert!(
            ahead.prepare(paths.iter(), 1.0, |jobs| jobs
                .iter_mut()
                .for_each(|job| job()))
                >= 2
        );
        for path in &paths {
            ahead.ingest(path, 1.0);
        }
        for (path, entry) in paths.iter().zip(&ahead.entries) {
            let want = path.tessellate_geometry();
            assert_eq!(entry.geometry.verts.len(), want.verts.len());
            for (got, want) in entry.geometry.verts.iter().zip(&want.verts) {
                assert!(
                    (got.pos[0] - want.pos[0]).abs() < 1e-3
                        && (got.pos[1] - want.pos[1]).abs() < 1e-3,
                    "{:?} drawn at {:?}, not {:?}",
                    path.cmds[0],
                    got.pos,
                    want.pos
                );
            }
        }
    }

    #[test]
    fn an_inserted_or_removed_path_tessellates_nothing_it_shifts() {
        let outline = |i: usize, dx: f32| {
            let mut path = curved_path();
            let mut cmds = vec![PathCmd::MoveTo(Point::new(dx, 0.0))];
            for k in 0..12 {
                let y = ((k * 7) % 13 + i) as f32;
                cmds.push(PathCmd::LineTo(Point::new((k + 1) as f32 * 3.0 + dx, y)));
            }
            cmds.push(PathCmd::Close);
            path.cmds = cmds;
            path
        };
        let check = |store: &VectorPathStore, paths: &[Path]| {
            for (path, entry) in paths.iter().zip(&store.entries) {
                let want = path.tessellate_geometry();
                assert_eq!(entry.xform, PathTransform::IDENTITY);
                assert_eq!(entry.geometry.verts.len(), want.verts.len());
                for (got, want) in entry.geometry.verts.iter().zip(&want.verts) {
                    assert!((got.pos[0] - want.pos[0]).abs() < 1e-3);
                    assert!((got.pos[1] - want.pos[1]).abs() < 1e-3);
                }
            }
        };
        let mut store = VectorPathStore::default();
        let mut paths: Vec<Path> = (0..6).map(|i| outline(i, 0.0)).collect();
        store.begin_frame();
        for path in &paths {
            store.ingest(path, 1.0);
        }
        store.finish_frame();
        // A path moves, then one goes in at the front.
        paths[3] = outline(3, 5.0);
        store.begin_frame();
        for path in &paths {
            store.ingest(path, 1.0);
        }
        store.finish_frame();
        paths.insert(0, outline(40, 0.0));
        store.begin_frame();
        for path in &paths {
            store.ingest(path, 1.0);
        }
        assert_eq!(store.churning, paths[0].cmds.len(), "only the new one");
        check(&store, &paths);
        store.finish_frame();
        // And goes again.
        paths.remove(0);
        store.begin_frame();
        for path in &paths {
            store.ingest(path, 1.0);
        }
        assert_eq!(store.churning, 0, "a removal tessellates nothing");
        check(&store, &paths);
        store.finish_frame();
    }

    #[test]
    fn within_bucket_scale_change_reuses_geometry() {
        let path = curved_path();
        let mut store = VectorPathStore::default();
        store.begin_frame();
        let (_, d0) = store.ingest(&path, 1.0);
        assert!(d0.appended);
        let verts0 = store.entries[0].geometry.verts.len();

        // A scale change that stays inside bucket 0's band: no rebuild.
        store.begin_frame();
        let (_, d1) = store.ingest(&path, 1.3);
        assert!(!d1.geometry, "in-band scale change must not re-tessellate");
        assert_eq!(store.entries[0].geometry.verts.len(), verts0);
    }

    #[test]
    fn cross_threshold_scale_change_retessellates_finer() {
        let path = curved_path();
        let mut store = VectorPathStore::default();
        store.begin_frame();
        store.ingest(&path, 1.0);
        let coarse = store.entries[0].geometry.verts.len();
        assert_eq!(store.entries[0].geom_key.quality_bucket, 0);

        // Cross well past the first boundary: rebuild into a finer bucket with
        // strictly more flattened vertices.
        store.begin_frame();
        let (_, d) = store.ingest(&path, 3.0);
        assert!(d.geometry, "crossing a bucket boundary must re-tessellate");
        assert!(store.entries[0].geom_key.quality_bucket > 0);
        assert!(
            store.entries[0].geometry.verts.len() > coarse,
            "finer bucket must produce more vertices: {} vs {}",
            store.entries[0].geometry.verts.len(),
            coarse,
        );
    }

    #[test]
    fn hysteresis_band_does_not_retessellate_across_frames() {
        let path = curved_path();
        let mut store = VectorPathStore::default();
        store.begin_frame();
        store.ingest(&path, 1.0);
        let verts = store.entries[0].geometry.verts.len();

        // Wobble across the 1.5 boundary within the band over several frames.
        for &s in &[1.48, 1.52, 1.49, 1.51, 1.5] {
            store.begin_frame();
            let (_, d) = store.ingest(&path, s);
            assert!(!d.geometry, "in-band wobble at {s} must not re-tessellate");
        }
        assert_eq!(store.entries[0].geometry.verts.len(), verts);
        assert_eq!(store.entries[0].geom_key.quality_bucket, 0);
    }

    fn rect(x: f32, y: f32, w: f32, h: f32) -> crate::primitive::Rect {
        crate::primitive::Rect { x, y, w, h }
    }

    /// Nested axis-aligned rects are pre-intersected into one box on resolve —
    /// the descriptor carries the fold, not the stack.
    #[test]
    fn chain_pre_intersects_nested_rects() {
        let mut store = ClipChainStore::default();
        store.begin_frame();
        let outer = rect(0.0, 0.0, 100.0, 100.0);
        let inner = rect(20.0, 30.0, 100.0, 100.0);
        let (_id, d, changed) = store.resolve(&[outer, inner], None, 1);
        assert!(changed, "first resolve is a cold build");
        // Intersection: origin maxed, far edge minned → (20,30)..(100,100).
        assert_eq!(d.rect, rect(20.0, 30.0, 80.0, 70.0));
        assert!(d.mask.is_none(), "rect-only chain carries no mask");
        assert!(!d.is_empty());
    }

    /// An empty stack resolves to the unbounded identity, not a zero rect.
    #[test]
    fn empty_stack_resolves_to_infinite() {
        let mut store = ClipChainStore::default();
        store.begin_frame();
        let (_id, d, _) = store.resolve(&[], None, 7);
        assert_eq!(d.rect, crate::primitive::Rect::INFINITE);
        assert!(!d.is_empty());
    }

    /// Disjoint rects fold to a zero-area box — an empty clip that rejects the
    /// whole subtree.
    #[test]
    fn disjoint_rects_are_an_empty_clip() {
        let mut store = ClipChainStore::default();
        store.begin_frame();
        let a = rect(0.0, 0.0, 10.0, 10.0);
        let b = rect(50.0, 50.0, 10.0, 10.0);
        let (_id, d, _) = store.resolve(&[a, b], None, 1);
        assert!(d.is_empty(), "non-overlapping clips draw nothing");
    }

    /// An unchanged input fingerprint returns the retained descriptor without
    /// re-folding: the second frame reports no change (no path reparse / mask
    /// re-raster / tree walk owed).
    #[test]
    fn unchanged_chain_skips_re_resolution() {
        let mut store = ClipChainStore::default();
        let r = rect(0.0, 0.0, 40.0, 40.0);

        store.begin_frame();
        let (id0, _d0, changed0) = store.resolve(&[r], None, 42);
        assert!(changed0);

        store.begin_frame();
        let (id1, _d1, changed1) = store.resolve(&[r], None, 42);
        assert!(!changed1, "same fingerprint reuses the resolved chain");
        assert_eq!(id0.index(), id1.index(), "same positional slot");
    }

    /// A changed fingerprint at the same slot re-resolves and reports the change,
    /// so the caller bumps the clip plane.
    #[test]
    fn changed_fingerprint_re_resolves() {
        let mut store = ClipChainStore::default();

        store.begin_frame();
        let (_id, _d, _) = store.resolve(&[rect(0.0, 0.0, 40.0, 40.0)], None, 1);

        store.begin_frame();
        let (_id, d, changed) = store.resolve(&[rect(0.0, 0.0, 60.0, 60.0)], None, 2);
        assert!(changed, "a moved clip re-resolves");
        assert_eq!(d.rect, rect(0.0, 0.0, 60.0, 60.0));
    }

    /// A complex tail carries its mask key; a changed key (a geometry-revision
    /// bump) is a changed fingerprint and re-resolves.
    #[test]
    fn complex_chain_carries_and_rekeys_its_mask() {
        let mut store = ClipChainStore::default();
        let key = |rev| ClipMaskKey {
            geometry_revision: rev,
            transform_bucket: 0,
            device_scale_q: 2,
            fill_rule: ClipFillRule::NonZero,
            composition: ClipComposition::Intersect,
        };

        store.begin_frame();
        let (_id, d, _) = store.resolve(&[rect(0.0, 0.0, 40.0, 40.0)], Some(key(1)), 1);
        assert_eq!(d.mask, Some(key(1)));

        // Geometry unchanged → same fingerprint → mask stands.
        store.begin_frame();
        let (_id, _d, changed) = store.resolve(&[rect(0.0, 0.0, 40.0, 40.0)], Some(key(1)), 1);
        assert!(!changed, "unchanged geometry keeps the retained mask");

        // Geometry revision bumped → new fingerprint → re-raster owed.
        store.begin_frame();
        let (_id, d, changed) = store.resolve(&[rect(0.0, 0.0, 40.0, 40.0)], Some(key(2)), 2);
        assert!(changed, "a geometry-revision bump invalidates the mask");
        assert_eq!(d.mask, Some(key(2)));
    }

    /// Chains resolved past the cursor are trimmed when the frame revisits fewer,
    /// mirroring the clip store's shrink discipline.
    #[test]
    fn finish_frame_trims_unrevisited_chains() {
        let mut store = ClipChainStore::default();
        store.begin_frame();
        store.resolve(&[rect(0.0, 0.0, 10.0, 10.0)], None, 1);
        store.resolve(&[rect(0.0, 0.0, 20.0, 20.0)], None, 2);
        assert!(!store.finish_frame(), "all revisited → no trim");
        assert_eq!(store.len(), 2);

        store.begin_frame();
        store.resolve(&[rect(0.0, 0.0, 10.0, 10.0)], None, 1);
        assert!(store.finish_frame(), "one chain went unvisited → trimmed");
        assert_eq!(store.len(), 1);
    }

    #[test]
    fn an_image_that_starts_to_recolor_is_repainted() {
        let source = ImageSource {
            texture: viso_gpu::TextureId::new(1),
            sampler: Default::default(),
            revision: 0,
        };
        let mut store = ImageStore::default();
        store.begin_frame();
        let (id, _) = store.ingest(ImageInstance::UNMASKED, source);
        let recolored = ImageInstance {
            recolor: 1.0,
            ..ImageInstance::UNMASKED
        };
        let dirty = store.set(id, recolored, source);
        assert!(dirty.paint && !dirty.geometry && !dirty.transform && !dirty.resource);
        assert_eq!(store.get(id).unwrap().instance.recolor, 1.0);
    }

    #[test]
    fn a_glyph_run_shares_its_quads_and_is_diffed_against_them() {
        use crate::primitive::{GlyphLane, Rect};
        let quad = |x: f32| GlyphInstanceData {
            rect: Rect::new(x, 0.0, 1.0, 10.0),
            uv: Rect::new(0.0, 0.0, 0.1, 0.1),
            turn: 0.0,
            grow: 0.0,
        };
        let draw = |quads: &GlyphQuads, x: f32, color: Rgba| GlyphRunDraw {
            glyphs: quads.clone(),
            origin: Point::new(x, 0.0),
            atlas: viso_gpu::TextureId::new(1),
            color,
            lane: GlyphLane::CoverageA8,
        };
        let white = Rgba::new(1.0, 1.0, 1.0, 1.0);
        let quads: GlyphQuads = (0..5).map(|i| quad(i as f32)).collect();
        let mut store = GlyphRunStore::default();
        let frame = |store: &mut GlyphRunStore, run: &GlyphRunDraw| {
            store.begin_frame();
            let d = store.ingest_run(run).1;
            store.finish_frame();
            d
        };
        assert!(frame(&mut store, &draw(&quads, 0.0, white)).appended);
        assert!(
            store.run(0).unwrap().quads.ptr_eq(&quads),
            "shared, not copied"
        );
        // The same quads again, or equal ones: nothing moves.
        assert_eq!(
            frame(&mut store, &draw(&quads, 0.0, white)),
            DirtyPlanes::default()
        );
        let equal: GlyphQuads = quads.iter().copied().collect();
        assert_eq!(
            frame(&mut store, &draw(&equal, 0.0, white)),
            DirtyPlanes::default()
        );
        assert!(
            store.run(0).unwrap().quads.ptr_eq(&equal),
            "the text's own quads held"
        );
        // Moved, recolored, a glyph more.
        assert!(frame(&mut store, &draw(&equal, 2.0, white)).geometry);
        let d = frame(
            &mut store,
            &draw(&equal, 2.0, Rgba::new(0.0, 0.0, 0.0, 1.0)),
        );
        assert!(d.paint && !d.geometry);
        let more: GlyphQuads = (0..6).map(|i| quad(i as f32)).collect();
        assert!(frame(&mut store, &draw(&more, 2.0, white)).geometry);
        let e = store.run(0).unwrap();
        assert_eq!(e.count, 6);
        assert_eq!(e.instances().nth(5).unwrap().rect_pos, [7.0, 0.0]);
    }
}
