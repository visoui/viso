//! Patching an uploaded frame in place.
//!
//! A frame that only repaints — a hover recolors a card, a progress label
//! changes color — rewrites a handful of primitives of the stream it uploaded
//! last, each the same kind over the same box. [`Renderer::patch`] touches
//! only those: each is re-ingested at the store slot it holds, re-lowered into
//! the instance slots it was lowered to, uploaded alone, and its surface draw
//! re-keyed, so the frame costs the primitives it changed and not the scene.
//!
//! A layer that only fades — its opacity moves and its plan does not — is a
//! patch too: an offscreen layer re-tints its composite, a folded one rewrites
//! every child at the new factor.
//!
//! A leaf drawn straight into the surface pass outside any group may take a
//! new box in place as well: its segment's cover grows to hold it (the draws
//! planned again when it does) and its old and new rects are damage.
//!
//! A mesh or a line mesh rewritten to as many vertices and indices is laid
//! again over the resident range it was laid in, a mesh in its new place
//! too, so its draw is the one it was. A line mesh keeps its place: its
//! draw holds it. A path moved whole or recolored keeps its tessellation
//! and is laid again over its range alike.
//!
//! Anything that would move another entry — a new kind or count, a new box
//! under a layer, a new texture, a layer that changes how it is drawn, a
//! backdrop capture re-rendering what lies under it — is not a patch: the
//! caller uploads the stream whole.

use viso_gpu::GpuBackend;

use std::sync::Arc;

use super::splice::within;
use super::{CompositeLowering, LayerDrawn, LayerRecord, Renderer, Splice};
use crate::effect_plan::plan_layer;
use crate::pool::Owner;
use crate::primitive::{LayerClip, Primitive};
use crate::scene::PaintEntry;
use crate::scene::bounds::Bounds;
use crate::scene::ingest::Instance;
use crate::scene::store::{DirtyPlanes, Spread, StoreRef, line_spread, mesh_spread};

/// An entry a patch cannot rewrite in place, or one culled from its pass.
pub(super) const NOT_LOWERED: u32 = u32::MAX;

/// A patch rewriting at least this many entries redraws the frame whole:
/// the leaves it rewrites in the surface pass are left unkeyed for damage
/// until a later frame needs their keys ([`Renderer::refresh_keys`]).
const LAZY_KEYS: usize = 1024;

/// One validated rewrite.
#[derive(Debug, Clone, Copy)]
pub(super) enum Edit {
    /// Paint-order entry `entry` takes the primitive at stream index `source`
    /// under group opacity `fold`, over the new bounds `moved` holds when it
    /// moved. Its instance
    /// is made again where it is applied: cheaper than carrying it.
    Draw {
        entry: u32,
        source: u32,
        fold: f32,
        moved: Option<Bounds>,
    },
    /// Layer record `record` takes `layer`, whose opacity alone moved; an
    /// offscreen layer re-tints composite entry `composite`.
    Fade {
        record: u32,
        layer: LayerClip,
        composite: u32,
    },
}

/// What a layer primitive's rewrite asks of the layer it opens.
enum Faded {
    /// Nothing, or a fade drawn by one composite.
    Kept,
    /// Every entry before stream index `end` is redrawn at group opacity
    /// `fold`.
    Refolded { end: u32, fold: f32 },
}

/// The instance families a patch writes.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub(super) enum Family {
    Quad,
    AnalyticRRect,
    AnalyticEllipse,
    AnalyticCapsule,
    AnalyticLine,
    AnalyticShadow,
    Image,
    Glyph,
}

impl Family {
    /// The boxes a partial redraw culls this family's instances by, if any.
    fn cull(self) -> Option<super::present::CullFamily> {
        use super::present::CullFamily as C;
        Some(match self {
            Family::Quad => C::Quad,
            Family::AnalyticRRect => C::RRect,
            Family::AnalyticEllipse => C::Ellipse,
            Family::AnalyticCapsule => C::Capsule,
            Family::AnalyticShadow => C::Shadow,
            Family::Image => C::Image,
            Family::Glyph => C::Glyph,
            Family::AnalyticLine => return None,
        })
    }

    fn of(store: StoreRef) -> Option<Family> {
        Some(match store {
            StoreRef::Quad(_) | StoreRef::QuadBatch(_) => Family::Quad,
            StoreRef::AnalyticRRect(_) => Family::AnalyticRRect,
            StoreRef::AnalyticEllipse(_) => Family::AnalyticEllipse,
            StoreRef::AnalyticCapsule(_) => Family::AnalyticCapsule,
            StoreRef::AnalyticLine(_) => Family::AnalyticLine,
            StoreRef::AnalyticShadow(_) => Family::AnalyticShadow,
            StoreRef::Image(_) | StoreRef::Composite { .. } => Family::Image,
            StoreRef::GlyphRun(_) => Family::Glyph,
            _ => return None,
        })
    }
}

impl Renderer {
    /// Rewrite the uploaded frame for `primitives`: the stream last uploaded,
    /// with the primitives at the ascending stream indices `changed` rewritten
    /// in place. Only those are re-ingested, re-lowered, uploaded and
    /// re-keyed for damage.
    ///
    /// A rewritten leaf that no longer fits its slot — another kind, glyph
    /// count or texture, or a new box under a layer — is spliced in its
    /// place instead ([`Renderer::splice`]).
    ///
    /// Returns `false`, having changed nothing, when the rewrite is neither a
    /// patch nor a splice — the stream changed length, a layer changed how it
    /// draws, a leaf that does not fit lies inside a folded group or an
    /// offscreen pass, a rounded clip's children change whether they keep to
    /// it, or a backdrop capture would draw a rewrite behind it as it was
    /// uploaded (see `edits_keep_captures`). Upload the stream whole then.
    pub fn patch<B: GpuBackend>(
        &mut self,
        backend: &mut B,
        primitives: &[Primitive],
        changed: &[u32],
    ) -> bool {
        if self.stream_stale || primitives.len() != self.stream_len {
            return false;
        }
        if changed.is_empty() {
            self.uploaded_ranges = 0;
            self.gpu_upload_bytes = 0;
            return true;
        }
        let captures = !self.backdrop_captures.is_empty();
        if captures
            && changed
                .iter()
                .any(|&i| matches!(primitives.get(i as usize), Some(Primitive::Scene(_))))
        {
            return false;
        }
        // A rewrite may bring in a color past sRGB; one leaving it out is
        // seen at the next whole upload.
        let rewritten = || changed.iter().filter_map(|&i| primitives.get(i as usize));
        let extends = rewritten().any(Primitive::extends_range);
        // An sRGB surface maps such a color into it, and an extended one
        // scales light past the display's headroom down to it, which a whole
        // upload does.
        if extends {
            if !self.color_domain().requires_extended_range() {
                return false;
            }
            let peak = rewritten()
                .filter(|p| p.extends_range())
                .map(Primitive::peak)
                .fold(1.0, f32::max);
            if peak > self.headroom * viso_math::PEAK_SLACK {
                return false;
            }
            if peak > viso_math::PEAK_SLACK {
                self.color_peak = self.color_peak.max(peak);
            }
        }
        self.extended |= extends || rewritten().any(|p| self.light_of(p).is_some());
        for &i in changed {
            if let Some(prim @ Primitive::Scene(_)) = primitives.get(i as usize) {
                self.place_scenes(backend, std::slice::from_ref(prim));
            }
        }
        let mut edits = std::mem::take(&mut self.edits);
        edits.clear();
        if !self.edits_for(primitives, changed, &mut edits) {
            self.edits = edits;
            return self.splice_rewrites(backend, primitives, changed);
        }
        if captures && !self.edits_keep_captures(&edits) {
            self.edits = edits;
            return false;
        }
        // A rounded clip rounds in its pass only the children that keep to it.
        let shaped = changed.iter().filter(|&&i| {
            matches!(
                primitives[i as usize],
                Primitive::Quad(_)
                    | Primitive::AnalyticRRect(_)
                    | Primitive::Image(_)
                    | Primitive::Gradient(_)
            )
        });
        if !self.rounds_hold(primitives, shaped.map(|&i| i..i + 1), |i| i as usize) {
            self.edits = edits;
            return false;
        }
        self.scene.ingest_stats.dirty_primitives = 0;
        self.scene.ingest_stats.path_tessellations = 0;
        self.begin_leaf_lowering(backend, false);
        let mut slots = std::mem::take(&mut self.edit_slots);
        slots.clear();
        // Whether the meshes', the line meshes' and the painted paths'
        // buffers were rewritten.
        let mut meshes = [false; 3];
        // The segment the last cover grown was in.
        let mut segment = 0;
        let lazy = edits.len() >= LAZY_KEYS;
        let (mut lo, mut hi) = (usize::MAX, 0);
        for &edit in &edits {
            // A moved leaf's cover, and a glyph run's extent, which follows
            // its glyphs, may outgrow its segment's.
            let mut grows = false;
            let index = match edit {
                Edit::Draw {
                    entry,
                    source,
                    fold,
                    moved,
                } => {
                    let index = entry as usize;
                    let store = self.scene.paint_order[index].store;
                    self.scene.paint_order[index].context.fold = fold;
                    let dirty = match (&primitives[source as usize], store) {
                        (Primitive::GlyphRun(draw), StoreRef::GlyphRun(run)) => {
                            grows = true;
                            self.scene.glyph_runs.set(run, draw)
                        }
                        (Primitive::Quads(batch), StoreRef::QuadBatch(id)) => {
                            if let Some(bounds) = moved {
                                self.scene.paint_order[index].bounds = bounds;
                                grows = true;
                            }
                            self.scene.quad_batches.set(id, batch)
                        }
                        // Its extent is its key's, which the restamp makes.
                        (Primitive::Mesh(mesh), StoreRef::Mesh(id)) => {
                            grows = moved.is_some();
                            self.scene.meshes.set(id, mesh)
                        }
                        (Primitive::Lines(lines), StoreRef::Lines(id)) => {
                            grows = moved.is_some();
                            self.scene.lines.set(id, lines)
                        }
                        (Primitive::Path(path), StoreRef::Path(id)) => {
                            grows = moved.is_some();
                            self.scene.paths.set(id, path, self.scale)
                        }
                        (prim, store) => match self.leaf_instance(prim, fold) {
                            Some((instance, bounds)) => {
                                if moved.is_some() {
                                    self.scene.paint_order[index].bounds = bounds;
                                    grows = true;
                                }
                                let dirty = self.scene_set(store, instance);
                                if lazy
                                    && dirty.any()
                                    && self.scene.paint_order[index].context.offscreen.is_none()
                                {
                                    self.scene.restamp_unkeyed(index, dirty);
                                    if let Some(slot) = self.relower(index) {
                                        slots.push(slot);
                                    }
                                    if grows {
                                        self.grow_cover(index, &mut segment);
                                    }
                                    (lo, hi) = (lo.min(index), hi.max(index + 1));
                                    continue;
                                }
                                dirty
                            }
                            None => DirtyPlanes::default(),
                        },
                    };
                    if !dirty.any() {
                        continue;
                    }
                    self.scene.restamp(index, dirty);
                    index
                }
                Edit::Fade {
                    record,
                    layer,
                    composite,
                } => match self.fade(record, layer, composite) {
                    Some(index) => index,
                    None => continue,
                },
            };
            if !self.replace_mesh(backend, index, &mut meshes)
                && let Some(slot) = self.relower(index)
            {
                slots.push(slot);
            }
            if grows {
                self.grow_cover(index, &mut segment);
            }
            self.rekey(index);
        }
        if lo < hi {
            let (lo, hi) = match self.stale_keys {
                Some((a, b)) => (lo.min(a as usize), hi.max(b as usize)),
                None => (lo, hi),
            };
            self.stale_keys = Some((lo as u32, hi as u32));
            self.lazy_frame = true;
        }
        self.plan_stale_chunks();
        // Group the slots by family, each family's ascending: a folded
        // layer's fade rewrites entries under it that a draw edit may have
        // rewritten too, out of paint order.
        slots.sort_unstable_by_key(|&(family, start, _)| (family, start));
        let mut writes = 0;
        let mut bytes = 0;
        let mut at = 0;
        while at < slots.len() {
            let family = slots[at].0;
            let end = at + slots[at..].iter().take_while(|s| s.0 == family).count();
            let ranges = slots[at..end]
                .iter()
                .map(|&(_, start, len)| (start as usize, len as usize));
            let (w, b) = self.write_family(backend, family, ranges);
            writes += w;
            bytes += b;
            at = end;
        }
        if meshes[0] {
            let (paths, count) = (self.scene.paths.len(), self.scene.meshes.len());
            writes += self.meshes.finish(backend, paths, count);
            bytes += self.meshes.last_upload_bytes();
        }
        if meshes[1] {
            writes += self.line_meshes.finish(backend, 0, self.scene.lines.len());
            bytes += self.line_meshes.last_upload_bytes();
        }
        if meshes[2] {
            writes += self.paint_meshes.finish(backend, self.scene.paths.len(), 0);
            bytes += self.paint_meshes.last_upload_bytes();
        }
        self.finish_leaf_lowering();
        self.uploaded_ranges = writes;
        self.gpu_upload_bytes = bytes;
        self.edits = edits;
        self.edit_slots = slots;
        true
    }

    /// Splice each run of rewritten primitives `changed` over the run it
    /// rewrote, one for one.
    fn splice_rewrites<B: GpuBackend>(
        &mut self,
        backend: &mut B,
        primitives: &[Primitive],
        changed: &[u32],
    ) -> bool {
        let mut runs = std::mem::take(&mut self.rewrites);
        runs.clear();
        for &at in changed {
            match runs.last_mut() {
                Some(run) if run.at + run.inserted == at => {
                    run.removed += 1;
                    run.inserted += 1;
                }
                _ => runs.push(Splice {
                    at,
                    removed: 1,
                    inserted: 1,
                }),
            }
        }
        let spliced = self.splice(backend, primitives, &runs);
        self.rewrites = runs;
        spliced
    }

    /// Whether `edits` leave each backdrop capture drawing what it was
    /// uploaded with. A capture draws the surface entries behind it over
    /// their own instances, so one rewritten in place shows in it as on the
    /// surface, and its re-key captures again. What the capture copied at the
    /// upload does not follow a rewrite behind it: a leaf's new box (its
    /// cover culls the copy), a program (lowered again at the capture's
    /// origin), a fade, or a batch large enough to leave its keys for later.
    /// The content of a backdrop layer itself is not patched either: a
    /// partial redraw of it does not draw the blurred backdrop under it.
    fn edits_keep_captures(&self, edits: &[Edit]) -> bool {
        let in_backdrop = |source: u32| {
            self.layers
                .iter()
                .any(|l| l.layer.backdrop_sigma > 0.0 && l.source < source && source < l.end)
        };
        if edits.iter().any(|edit| match *edit {
            Edit::Draw { source, .. } => in_backdrop(source),
            Edit::Fade { .. } => false,
        }) {
            return false;
        }
        let behind = self
            .backdrop_captures
            .iter()
            .map(|c| c.under)
            .max()
            .unwrap_or(0);
        let entry = |edit: &Edit| match *edit {
            Edit::Draw { entry, .. } => entry as usize,
            Edit::Fade { composite, .. } => composite as usize,
        };
        if edits.len() >= LAZY_KEYS {
            return edits.iter().all(|e| entry(e) >= behind);
        }
        edits.iter().all(|edit| {
            entry(edit) >= behind
                || match *edit {
                    Edit::Draw { entry, moved, .. } => {
                        moved.is_none()
                            && !matches!(
                                self.scene.paint_order[entry as usize].store,
                                StoreRef::Shader(_)
                            )
                    }
                    Edit::Fade { .. } => false,
                }
        })
    }

    /// Every rewrite `changed` asks of the stream last uploaded, into
    /// `edits`; `false` when one of them is not a patch.
    fn edits_for(&self, primitives: &[Primitive], changed: &[u32], edits: &mut Vec<Edit>) -> bool {
        // A folded layer that fades rewrites its whole subtree at the new
        // factor, so a changed child under it is rewritten at that factor too.
        let mut refold: Option<(u32, f32)> = None;
        // `changed` ascends, and so do the entries it names.
        let mut from = 0;
        for &source in changed {
            let Some(prim) = primitives.get(source as usize) else {
                return false;
            };
            if let Primitive::Layer(layer) = prim {
                match self.fade_edit(primitives, source, layer, edits) {
                    Some(Faded::Kept) => {}
                    Some(Faded::Refolded { end, fold }) => refold = Some((end, fold)),
                    None => return false,
                }
                continue;
            }
            let fold = match refold {
                Some((end, fold)) if source < end => Some(fold),
                _ => None,
            };
            match self.draw_edit(primitives, source, fold, from) {
                Some(edit) => {
                    if let Edit::Draw { entry, .. } = edit {
                        from = entry as usize + 1;
                    }
                    edits.push(edit);
                }
                None => return false,
            }
        }
        true
    }

    /// The rewrite of the entry stream index `source` recorded, at group
    /// opacity `fold` or the one it was uploaded under, if it is a patch;
    /// it is looked for from entry `from` on first.
    fn draw_edit(
        &self,
        primitives: &[Primitive],
        source: u32,
        fold: Option<f32>,
        from: usize,
    ) -> Option<Edit> {
        let prim = primitives.get(source as usize)?;
        let order = &self.scene.paint_order;
        let index = match order.get(from) {
            Some(e) if e.source == source => from,
            Some(e) if e.source < source => {
                from + order[from..].partition_point(|e| e.source < source)
            }
            _ => order.partition_point(|e| e.source < source),
        };
        let entry = order.get(index)?;
        if entry.source != source || order.get(index + 1).is_some_and(|e| e.source == source) {
            return None;
        }
        self.lowered.get(index)?;
        let fold = fold.unwrap_or(entry.context.fold);
        let moved = match (prim, entry.store) {
            (Primitive::GlyphRun(draw), StoreRef::GlyphRun(run)) => {
                if fold != entry.context.fold || !self.scene.glyph_runs.fits(run, draw) {
                    return None;
                }
                // Glyphs over other rects move the run's extent, as a leaf
                // that moves does.
                if self.scene.glyph_runs.covers(run, draw) {
                    None
                } else if self.moves_in_place(entry, index) {
                    Some(entry.bounds)
                } else {
                    return None;
                }
            }
            (Primitive::Mesh(mesh), StoreRef::Mesh(id)) => {
                let held = self.scene.meshes.get(id)?;
                let owner = Owner::Mesh(id.index());
                if fold != entry.context.fold
                    || !self
                        .meshes
                        .fits(owner, mesh.vertices.len(), mesh.indices.len())
                {
                    return None;
                }
                let spread = match Arc::ptr_eq(&held.vertices, &mesh.vertices) {
                    true => held.spread,
                    false => mesh_spread(&mesh.vertices),
                };
                let extent = |s: Option<Spread>, place| s.map(|s| (s.placed(place), s.reach));
                if extent(spread, mesh.place) == extent(held.spread, held.place) {
                    None
                } else if self.moves_in_place(entry, index) {
                    Some(entry.bounds)
                } else {
                    return None;
                }
            }
            // One moved whole or recolored keeps its tessellation, laid out
            // again where it lies.
            (Primitive::Path(path), StoreRef::Path(id)) => {
                let held = self.scene.paths.get(id)?;
                let owner = Owner::Path(id.index());
                let geometry = &held.geometry;
                if fold != entry.context.fold
                    || !self.is_leaf(prim)
                    || !self.scene.paths.holds_shape(id, path, self.scale)
                    || !self
                        .meshes
                        .fits(owner, geometry.verts.len(), geometry.indices.len())
                {
                    return None;
                }
                if path.translation_from(&held.path)? == [0.0, 0.0] {
                    None
                } else if self.moves_in_place(entry, index) {
                    Some(entry.bounds)
                } else {
                    return None;
                }
            }
            // Its segment holds where its draw puts its positions, so a line
            // mesh moved is not rewritten in place.
            (Primitive::Lines(lines), StoreRef::Lines(id)) => {
                let held = self.scene.lines.get(id)?;
                let owner = Owner::Mesh(id.index());
                if fold != entry.context.fold
                    || held.frame != lines.frame
                    || held.place != lines.place
                    || !self
                        .line_meshes
                        .fits(owner, lines.vertices.len(), lines.indices.len())
                {
                    return None;
                }
                if Arc::ptr_eq(&held.vertices, &lines.vertices)
                    || line_spread(&lines.vertices) == held.spread
                {
                    None
                } else if self.moves_in_place(entry, index) {
                    Some(entry.bounds)
                } else {
                    return None;
                }
            }
            (Primitive::Quads(batch), StoreRef::QuadBatch(id)) => {
                let held = self.scene.quad_batches.get(id)?;
                if held.quads.len() != batch.quads.len() || fold != entry.context.fold {
                    return None;
                }
                let bounds = Bounds::from_world(batch.bounds()?, 0.0, 0.0);
                if bounds == entry.bounds {
                    None
                } else if self.moves_in_place(entry, index) {
                    Some(bounds)
                } else {
                    return None;
                }
            }
            _ => {
                let bounds = match plain_bounds(prim, entry.store) {
                    Some(bounds) => bounds,
                    None => {
                        let (instance, bounds) = self.leaf_instance(prim, fold)?;
                        if !self.holds(entry.store, &instance) {
                            return None;
                        }
                        bounds
                    }
                };
                if bounds == entry.bounds {
                    None
                } else if fold == entry.context.fold && self.moves_in_place(entry, index) {
                    Some(bounds)
                } else {
                    return None;
                }
            }
        };
        Some(Edit::Draw {
            entry: index as u32,
            source,
            fold,
            moved,
        })
    }

    /// Whether paint-order entry `index`, `entry`, may take a new box in
    /// place: a leaf lowered into the surface pass outside any group, whose
    /// segment the lowering recorded.
    fn moves_in_place(&self, entry: &PaintEntry, index: usize) -> bool {
        entry.context.offscreen.is_none()
            && entry.context.fold.to_bits() == 1.0f32.to_bits()
            && self.lowered[index] != NOT_LOWERED
            && self.segment_entries.len() == self.segments.len()
    }

    /// Grow the cover of the segment paint-order entry `index` was lowered
    /// into to hold the entry's bounds now, planning its draws again when it
    /// grew: the planner moves a segment past only those it does not cover.
    /// The segment is looked for at `segment` first, and left there.
    fn grow_cover(&mut self, index: usize, segment: &mut usize) {
        let firsts = &self.segment_entries;
        if firsts.len() != self.segments.len() {
            return;
        }
        let holds = |s: usize| {
            firsts.get(s).is_some_and(|&f| f as usize <= index)
                && firsts.get(s + 1).is_none_or(|&f| f as usize > index)
        };
        let s = match *segment {
            s if holds(s) => s,
            s if holds(s + 1) => s + 1,
            _ => match firsts
                .partition_point(|&f| f as usize <= index)
                .checked_sub(1)
            {
                Some(s) => s,
                None => return,
            },
        };
        *segment = s;
        let Some(cover) = self.segments[s].cover else {
            return;
        };
        let entry = self.scene.paint_order[index];
        let grown = self
            .entry_cover(&entry, index, entry.context.origin)
            .map(|region| cover.union(region));
        if grown != Some(cover) {
            self.segments[s].cover = grown;
            self.replan(s, s + 1, 1);
        }
    }

    /// Push the rewrites the layer opening at stream index `source` asks for
    /// as `layer`: none when it is unchanged, else its fade, and for a folded
    /// layer every entry under it at the new factor. `None` when the change is
    /// not a fade its plan survives.
    fn fade_edit(
        &self,
        primitives: &[Primitive],
        source: u32,
        layer: &LayerClip,
        edits: &mut Vec<Edit>,
    ) -> Option<Faded> {
        let at = self.layers.partition_point(|r| r.source < source);
        let record = self
            .layers
            .get(at)
            .filter(|r| r.source == source && r.end > source)?;
        let was = record.layer;
        if *layer == was {
            return Some(Faded::Kept);
        }
        let same = LayerClip {
            opacity: was.opacity,
            ..*layer
        };
        if same != was && !self.reclips(record, layer) {
            return None;
        }
        // The plan decided how the layer is drawn; a fade that would change it
        // draws the frame differently.
        let old = self.layer_plans.get(at)?;
        let new = plan_layer(&crate::effect_plan::LayerRequest {
            opacity: layer.opacity,
            ..record.request
        });
        if new.requested != old.requested
            || new.eliminated != old.eliminated
            || new.surviving != old.surviving
        {
            return None;
        }
        let fade = |composite| Edit::Fade {
            record: at as u32,
            layer: *layer,
            composite,
        };
        match record.drawn {
            LayerDrawn::InPass => None,
            LayerDrawn::Offscreen(pass) => {
                let p = self.offscreen_passes.get(pass)?;
                // Its key covers its color ops and filters; a fade keys none.
                if p.blend.is_some()
                    || p.color.is_some()
                    || p.colors[0] != p.colors[1]
                    || p.filters[0] != p.filters[1]
                {
                    return None;
                }
                let order = &self.scene.paint_order;
                let composite = order.partition_point(|e| e.source < record.end);
                match order.get(composite)?.store {
                    StoreRef::Composite { pass: of, .. } if of as usize == pass => {}
                    _ => return None,
                }
                if self.lowered.get(composite) == Some(&NOT_LOWERED) {
                    return None;
                }
                edits.push(fade(composite as u32));
                Some(Faded::Kept)
            }
            LayerDrawn::Folded => {
                let fold = record.parent_fold * new.fold_opacity;
                let order = &self.scene.paint_order;
                let start = order.partition_point(|e| e.source <= source);
                let end = order.partition_point(|e| e.source < record.end);
                for (i, entry) in order[start..end].iter().enumerate() {
                    let edit = self.draw_edit(primitives, entry.source, Some(fold), start + i);
                    edits.push(edit?);
                }
                edits.push(fade(NOT_LOWERED));
                Some(Faded::Refolded {
                    end: record.end,
                    fold,
                })
            }
        }
    }

    /// Whether the offscreen layer `record` draws may take `layer`'s clip in
    /// place of its own: both hold the whole region its pass draws, so
    /// neither cuts what it draws, and what of its content the new one and
    /// the surface show lies within that region. A blurred, filtered or
    /// rounded one is cut to its clip by more than the scissor.
    fn reclips(&self, record: &LayerRecord, layer: &LayerClip) -> bool {
        let LayerDrawn::Offscreen(pass) = record.drawn else {
            return false;
        };
        let p = &self.offscreen_passes[pass];
        let was = record.layer;
        let seen = super::seen_from(self.surface_rect(), &self.transforms.place(p.slot));
        was.blur_sigma == layer.blur_sigma
            && was.backdrop_sigma == layer.backdrop_sigma
            && p.base.is_some()
            && p.mask.is_none()
            && p.blurs[0] == p.blurs[1]
            && p.filters[0] == p.filters[1]
            && within(p.rect, p.clip)
            && within(p.rect, layer.clip)
            && within(
                self.snap(p.covers.intersect(layer.clip).intersect(seen)),
                p.rect,
            )
    }

    /// Apply a validated fade of layer record `record` to `layer`: the
    /// composite entry it re-tinted, if any.
    fn fade(&mut self, record: u32, layer: LayerClip, composite: u32) -> Option<usize> {
        let r = &mut self.layers[record as usize];
        // A clip that changed holds the region: it stands for the world clip,
        // which lies within it and holds the region too.
        if let LayerDrawn::Offscreen(pass) = r.drawn
            && r.layer.clip != layer.clip
        {
            self.offscreen_passes[pass].clip = layer.clip;
        }
        r.layer = layer;
        r.request.opacity = layer.opacity;
        let (drawn, parent_fold) = (r.drawn, r.parent_fold);
        match drawn {
            LayerDrawn::Folded => {
                self.layer_plans[record as usize].fold_opacity = layer.opacity;
                None
            }
            LayerDrawn::InPass => None,
            LayerDrawn::Offscreen(pass) => {
                self.offscreen_passes[pass].opacity = layer.opacity;
                self.offscreen_passes[pass].key =
                    self.pass_key(pass, layer.blur_sigma, parent_fold, 0..0, 0..0);
                let index = composite as usize;
                if let StoreRef::Composite { slot, .. } = self.scene.paint_order[index].store {
                    self.scene.composites[slot as usize].color[3] = layer.opacity;
                }
                self.scene.restamp_derived(index);
                Some(index)
            }
        }
    }

    /// Whether `store` is a slot `instance` can be written over: the same
    /// kind, and for an image the same texture and sampler.
    fn holds(&self, store: StoreRef, instance: &Instance) -> bool {
        match (store, instance) {
            (StoreRef::Quad(_), Instance::Quad(_))
            | (StoreRef::AnalyticRRect(_), Instance::AnalyticRRect(_))
            | (StoreRef::AnalyticEllipse(_), Instance::AnalyticEllipse(_))
            | (StoreRef::AnalyticCapsule(_), Instance::AnalyticCapsule(_))
            | (StoreRef::AnalyticLine(_), Instance::AnalyticLine(_))
            | (StoreRef::AnalyticShadow(_), Instance::AnalyticShadow(_)) => true,
            (StoreRef::Image(id), Instance::Image(_, source)) => self
                .scene
                .images
                .get(id)
                .is_some_and(|e| e.texture == source.texture && e.sampler == source.sampler),
            _ => false,
        }
    }

    /// Write `instance` over its store slot; the planes it moved.
    fn scene_set(&mut self, store: StoreRef, instance: Instance) -> DirtyPlanes {
        let scene = &mut self.scene;
        match (store, instance) {
            (StoreRef::Quad(id), Instance::Quad(i)) => scene.quads.set(id, i),
            (StoreRef::AnalyticRRect(id), Instance::AnalyticRRect(i)) => {
                scene.analytic_rrects.set(id, i)
            }
            (StoreRef::AnalyticEllipse(id), Instance::AnalyticEllipse(i)) => {
                scene.analytic_ellipses.set(id, i)
            }
            (StoreRef::AnalyticCapsule(id), Instance::AnalyticCapsule(i)) => {
                scene.analytic_capsules.set(id, i)
            }
            (StoreRef::AnalyticLine(id), Instance::AnalyticLine(i)) => {
                scene.analytic_lines.set(id, i)
            }
            (StoreRef::AnalyticShadow(id), Instance::AnalyticShadow(i)) => {
                scene.analytic_shadows.set(id, i)
            }
            (StoreRef::Image(id), Instance::Image(i, source)) => scene.images.set(id, i, source),
            _ => DirtyPlanes::default(),
        }
    }

    /// Where entry `store`'s instances begin in its family's scratch were it
    /// lowered now, or [`NOT_LOWERED`] for one a patch cannot rewrite.
    pub(super) fn lowering_cursor(&self, store: StoreRef) -> u32 {
        if let StoreRef::Composite { pass, .. } = store
            && self.composite_lowering(pass as usize) != CompositeLowering::Image
        {
            return NOT_LOWERED;
        }
        let len = match Family::of(store) {
            Some(Family::Quad) => self.quad_scratch.len(),
            Some(Family::AnalyticRRect) => self.analytic_rrect_scratch.len(),
            Some(Family::AnalyticEllipse) => self.analytic_ellipse_scratch.len(),
            Some(Family::AnalyticCapsule) => self.analytic_capsule_scratch.len(),
            Some(Family::AnalyticLine) => self.analytic_line_scratch.len(),
            Some(Family::AnalyticShadow) => self.analytic_shadow_scratch.len(),
            Some(Family::Image) => self.image_scratch.len(),
            Some(Family::Glyph) => self.glyph_scratch.len(),
            None => return NOT_LOWERED,
        };
        len as u32
    }

    /// Lay paint-order entry `index` again over the resident range it was
    /// laid in, when it is a mesh, a line mesh or a path: `opened` notes which of
    /// their buffers this frame rewrote. `false` for any other entry.
    fn replace_mesh<B: GpuBackend>(
        &mut self,
        backend: &mut B,
        index: usize,
        opened: &mut [bool; 3],
    ) -> bool {
        let entry = self.scene.paint_order[index];
        let pool = match entry.store {
            StoreRef::Path(_) if self.is_painted_path(entry.store) => 2,
            StoreRef::Mesh(_) | StoreRef::Path(_) => 0,
            StoreRef::Lines(_) => 1,
            _ => return false,
        };
        // One its pass culled draws nothing to rewrite.
        if self.lowered[index] == NOT_LOWERED {
            return true;
        }
        if !std::mem::replace(&mut opened[pool], true) {
            match pool {
                0 => self.meshes.begin_in_place(),
                1 => self.line_meshes.begin_in_place(),
                _ => self.paint_meshes.begin_in_place(),
            }
        }
        let origin = entry.context.origin;
        let at = match entry.store {
            StoreRef::Mesh(id) => self.place_mesh(backend, id, origin).0,
            StoreRef::Lines(id) => self.place_lines(backend, id, origin).0,
            StoreRef::Path(id) => self.place_path(backend, id, origin).0,
            _ => unreachable!("a mesh, a line mesh or a path"),
        };
        debug_assert_eq!(at, self.lowered[index], "laid over itself");
        true
    }

    /// Lower paint-order entry `index` again over the scratch slots it was
    /// lowered to, as [`lower_entry`](Self::lower_entry) lowers it: its
    /// family and the slots `(start, len)`, or `None` for an entry its pass
    /// culled.
    fn relower(&mut self, index: usize) -> Option<(Family, u32, u32)> {
        let start = self.lowered[index];
        if start == NOT_LOWERED {
            return None;
        }
        let entry = self.scene.paint_order[index];
        let [ox, oy] = entry.context.origin;
        let at = start as usize;
        macro_rules! place {
            ($store:ident, $scratch:ident, $id:expr) => {{
                let mut inst = self.scene.$store.get($id)?.instance;
                inst.rect_pos[0] -= ox;
                inst.rect_pos[1] -= oy;
                self.$scratch.write(at, std::iter::once(inst))?;
                1
            }};
        }
        let family = Family::of(entry.store)?;
        let len = match entry.store {
            StoreRef::Quad(id) => place!(quads, quad_scratch, id),
            StoreRef::QuadBatch(id) => {
                let e = self.scene.quad_batches.get(id)?;
                let fold = entry.context.fold;
                let quads = e.quads.iter();
                let lowered = quads.map(|q| super::batch_instance(e, q, fold, [ox, oy]));
                self.quad_scratch.write(at, lowered)? as u32
            }
            StoreRef::AnalyticRRect(id) => place!(analytic_rrects, analytic_rrect_scratch, id),
            StoreRef::AnalyticEllipse(id) => {
                place!(analytic_ellipses, analytic_ellipse_scratch, id)
            }
            StoreRef::AnalyticCapsule(id) => {
                place!(analytic_capsules, analytic_capsule_scratch, id)
            }
            StoreRef::AnalyticShadow(id) => {
                place!(analytic_shadows, analytic_shadow_scratch, id)
            }
            StoreRef::Image(id) => {
                let e = self.scene.images.get(id)?;
                let mut inst = e.instance.rebased([ox, oy]);
                // The texture is the one drawn before, so its table entry
                // holds; it is looked up, as the array keeps only what this
                // frame writes and its other slots may be a frame's before.
                if let Some(entry) = self
                    .sampler_cache
                    .get(e.sampler)
                    .and_then(|sampler| self.texture_tables.held(e.texture, sampler))
                {
                    inst.slot = entry as f32;
                }
                self.image_scratch.write(at, std::iter::once(inst))?;
                1
            }
            StoreRef::Composite { slot, .. } => {
                let instance = self.scene.composites.get(slot as usize)?.rebased([ox, oy]);
                self.image_scratch.write(at, std::iter::once(instance))?;
                1
            }
            StoreRef::AnalyticLine(id) => {
                let mut inst = self.scene.analytic_lines.get(id)?.instance;
                inst.p0[0] -= ox;
                inst.p0[1] -= oy;
                inst.p1[0] -= ox;
                inst.p1[1] -= oy;
                self.analytic_line_scratch
                    .write(at, std::iter::once(inst))?;
                1
            }
            StoreRef::GlyphRun(run) => {
                let e = self.scene.glyph_runs.run(run)?;
                let lowered = e.instances().map(|mut inst| {
                    inst.rect_pos[0] -= ox;
                    inst.rect_pos[1] -= oy;
                    inst
                });
                self.glyph_scratch.write(at, lowered)? as u32
            }
            _ => return None,
        };
        Some((family, start, len))
    }

    /// Upload `ranges` of `family`'s scratch: the writes issued and the
    /// bytes they carried.
    fn write_family<B: GpuBackend>(
        &mut self,
        backend: &mut B,
        family: Family,
        ranges: impl Iterator<Item = (usize, usize)>,
    ) -> (usize, usize) {
        let boxes = &mut self.present.cull_boxes;
        let cull = family.cull();
        let ranges = ranges.inspect(|&(start, len)| {
            if let Some(cull) = cull {
                boxes.forget(cull, start, len);
            }
        });
        macro_rules! write {
            ($pool:ident, $scratch:ident) => {{
                let writes = self.$pool.write_slots(backend, &mut self.$scratch, ranges);
                (writes, self.$pool.last_upload_bytes())
            }};
        }
        match family {
            Family::Quad => write!(quad_pool, quad_scratch),
            Family::AnalyticRRect => write!(analytic_rrect_pool, analytic_rrect_scratch),
            Family::AnalyticEllipse => write!(analytic_ellipse_pool, analytic_ellipse_scratch),
            Family::AnalyticCapsule => write!(analytic_capsule_pool, analytic_capsule_scratch),
            Family::AnalyticLine => write!(analytic_line_pool, analytic_line_scratch),
            Family::AnalyticShadow => write!(analytic_shadow_pool, analytic_shadow_scratch),
            Family::Image => write!(image_pool, image_scratch),
            Family::Glyph => write!(glyph_pool, glyph_scratch),
        }
    }
}

/// The bounds of `prim` were it lowered over `store`, a slot of its own
/// kind, for the kinds whose bounds are their rect: what
/// [`Instance::of`] gives them, without making the instance. `None` for
/// any other pair.
fn plain_bounds(prim: &Primitive, store: StoreRef) -> Option<Bounds> {
    let rect = match (prim, store) {
        (Primitive::Quad(p), StoreRef::Quad(_)) => p.rect,
        (Primitive::AnalyticRRect(p), StoreRef::AnalyticRRect(_)) => p.rect,
        (Primitive::AnalyticEllipse(p), StoreRef::AnalyticEllipse(_)) => p.rect,
        (Primitive::AnalyticCapsule(p), StoreRef::AnalyticCapsule(_)) => p.rect,
        _ => return None,
    };
    Some(Bounds::from_world(rect, 0.0, 0.0))
}

#[cfg(test)]
mod tests {
    use super::super::testing::*;
    use crate::primitive::{
        AnalyticEllipse, AnalyticRRect, Border, Corners, LayerClip, Primitive, TransformSlot,
    };
    use crate::transform::TransformUpdate;
    use viso_math::Affine2;

    /// Uploads `before`, then brings one renderer to `after` by patching
    /// `changed` and another by uploading `after` whole; both must agree.
    #[track_caller]
    /// The patched renderer lowers its instances in place, and then uploads
    /// them; the one returned uploads.
    fn agree(before: &[Primitive], after: &[Primitive], changed: &[u32]) -> (Gpu, Gpu) {
        let mut pair = None;
        for mapped in [true, false] {
            let mut patched = if mapped { Gpu::mapped() } else { Gpu::new() };
            let mut whole = Gpu::new();
            patched.upload(before);
            whole.upload(before);
            assert!(patched.patch(after, changed), "a patch");
            patched.r.refresh_keys();
            whole.upload(after);
            same_state(&patched.r, &whole.r);
            pair = Some((patched, whole));
        }
        pair.unwrap()
    }

    #[test]
    fn a_patch_leaves_what_a_whole_upload_leaves() {
        let mut gpu = Gpu::new();
        let texture = gpu.texture();
        let before = kinds(texture, 0.2);
        let after = kinds(texture, 0.9);
        let changed: Vec<u32> = (1..after.len() as u32).collect();
        agree(&before, &after, &changed);
    }

    /// Meshes and line meshes, two of the meshes drawn back to back, over a
    /// background, `t` tinting the first mesh and the line, `dx` moving the
    /// second mesh.
    fn meshes(t: f32, dx: f32) -> Vec<Primitive> {
        vec![
            quad(rect(0.0, 0.0, SIZE, SIZE), rgba(0.1, 1.0)),
            disc(20.0, 20.0, 12, rgba(t, 1.0)),
            disc(40.0 + dx, 20.0, 12, rgba(0.6, 0.8)),
            line(60.0, 9, rgba(t, 1.0)),
            quad(rect(4.0, 90.0, 30.0, 10.0), rgba(0.7, 1.0)),
            disc(80.0, 100.0, 8, rgba(0.3, 1.0)),
        ]
    }

    #[test]
    fn a_mesh_or_a_line_mesh_rewritten_to_as_many_vertices_is_a_patch() {
        for (after, changed) in [
            (meshes(0.9, 0.0), vec![1, 3]),
            (meshes(0.2, 7.5), vec![2]),
            (meshes(0.9, -3.0), vec![1, 2, 3]),
        ] {
            let (mut patched, mut whole) = agree(&meshes(0.2, 0.0), &after, &changed);
            assert_eq!(patched.present(), whole.present(), "the same pixels");
        }
    }

    /// Two polygons and a stroked one over a background, `t` tinting the
    /// first, `dx` moving the second, `reshaped` giving the third a corner
    /// more.
    fn paths(t: f32, dx: f32, reshaped: bool) -> Vec<Primitive> {
        let third: &[(f32, f32)] = if reshaped {
            &[
                (70.0, 70.0),
                (100.0, 70.0),
                (110.0, 90.0),
                (100.0, 100.0),
                (70.0, 100.0),
            ]
        } else {
            &[(70.0, 70.0), (100.0, 70.0), (100.0, 100.0), (70.0, 100.0)]
        };
        vec![
            quad(rect(0.0, 0.0, SIZE, SIZE), rgba(0.1, 1.0)),
            polygon(
                &[(10.0, 10.0), (40.0, 12.0), (20.0, 40.0)],
                rgba(t, 1.0),
                None,
            ),
            polygon(
                &[(50.0 + dx, 10.0), (60.0 + dx, 10.0), (60.0 + dx, 30.0)],
                rgba(0.5, 0.9),
                None,
            ),
            polygon(third, rgba(0.3, 1.0), Some(rgba(0.9, 1.0))),
        ]
    }

    /// [`agree`] for renderers that tessellate their paths.
    #[track_caller]
    fn agree_tessellated(before: &[Primitive], after: &[Primitive], changed: &[u32]) {
        for mapped in [true, false] {
            let mut patched = Gpu::tessellating(mapped);
            let mut whole = Gpu::tessellating(false);
            patched.upload(before);
            whole.upload(before);
            patched.present();
            assert!(patched.patch(after, changed), "a patch");
            patched.r.refresh_keys();
            whole.upload(after);
            same_state_but_stamps(&patched.r, &whole.r);
            assert!(patched.present() == whole.present(), "the same pixels");
        }
    }

    #[test]
    fn a_path_moved_or_recolored_is_laid_again_where_it_lies() {
        let before = paths(0.2, 0.0, false);
        agree_tessellated(&before, &paths(0.8, 0.0, false), &[1]);
        agree_tessellated(&before, &paths(0.2, 6.0, false), &[2]);
        agree_tessellated(&before, &paths(0.7, -4.0, false), &[1, 2]);
        let mut gpu = Gpu::tessellating(false);
        gpu.upload(&before);
        assert_eq!(gpu.r.frame_stats().path_tessellations, 3);
        assert!(gpu.patch(&paths(0.7, -4.0, false), &[1, 2]));
        assert_eq!(
            gpu.r.frame_stats().path_tessellations,
            0,
            "none tessellated"
        );
    }

    #[test]
    fn a_path_reshaped_splices() {
        let mut spliced = Gpu::tessellating(false);
        let mut whole = Gpu::tessellating(false);
        let after = paths(0.2, 0.0, true);
        spliced.upload(&paths(0.2, 0.0, false));
        spliced.present();
        assert!(spliced.patch(&after, &[3]));
        whole.upload(&after);
        same_scene(&spliced.r, &whole.r);
        assert!(spliced.present() == whole.present(), "the same pixels");
    }

    #[test]
    fn a_mesh_rewritten_to_other_counts_splices() {
        let before = meshes(0.2, 0.0);
        let mut after = before.clone();
        after[1] = disc(20.0, 20.0, 16, rgba(0.2, 1.0));
        after[3] = line(60.0, 5, rgba(0.5, 1.0));
        for mapped in [false, true] {
            let mut spliced = if mapped { Gpu::mapped() } else { Gpu::new() };
            spliced.upload(&before);
            spliced.present();
            assert!(spliced.patch(&after, &[1, 3]));
            let mut whole = Gpu::new();
            whole.upload(&after);
            same_scene(&spliced.r, &whole.r);
            assert!(spliced.present() == whole.present(), "the same pixels");
        }
    }

    #[test]
    fn a_mesh_in_a_translucent_layer_recolors_in_place_and_moves_within_its_pass() {
        let scene = |t: f32, dx: f32| {
            vec![
                quad(rect(0.0, 0.0, SIZE, SIZE), rgba(0.1, 1.0)),
                layer(rect(10.0, 10.0, 60.0, 60.0), 0.5),
                quad(rect(10.0, 10.0, 40.0, 40.0), rgba(0.4, 1.0)),
                disc(30.0 + dx, 30.0, 12, rgba(t, 1.0)),
                Primitive::LayerEnd,
            ]
        };
        let (mut patched, mut whole) = agree(&scene(0.2, 0.0), &scene(0.9, 0.0), &[3]);
        assert!(
            !patched.r.offscreen_passes.is_empty(),
            "the layer is a pass"
        );
        assert_eq!(patched.present(), whole.present(), "the same pixels");
        // Moved, it is spliced into its pass while it keeps to its region.
        let (mut moved, mut whole) = (Gpu::new(), Gpu::new());
        moved.upload(&scene(0.2, 0.0));
        assert!(moved.patch(&scene(0.2, 4.0), &[3]), "a splice");
        whole.upload(&scene(0.2, 4.0));
        same_scene(&moved.r, &whole.r);
        assert_eq!(moved.present(), whole.present(), "the same pixels");
        let mut gpu = Gpu::new();
        gpu.upload(&scene(0.2, 0.0));
        assert!(
            !gpu.patch(&scene(0.2, 30.0), &[3]),
            "past the region its pass was sized to"
        );
    }

    #[test]
    fn a_patch_uploads_only_the_slots_it_rewrote() {
        let rows = |hot: usize| -> Vec<Primitive> {
            (0..12)
                .map(|i| {
                    let t = if i == hot { 0.9 } else { 0.3 };
                    quad(rect(4.0, 4.0 + i as f32 * 10.0, 100.0, 8.0), rgba(t, 1.0))
                })
                .collect()
        };
        let (patched, _) = agree(&rows(1), &rows(10), &[1, 10]);
        let stats = patched.r.frame_stats();
        assert_eq!(stats.uploaded_ranges, 2, "the two rows, apart");
        assert_eq!(stats.gpu_upload_bytes, 2 * size_of::<crate::QuadInstance>());
    }

    #[test]
    fn a_patch_inside_a_translucent_layer_rekeys_its_composite() {
        let scene = |t: f32| {
            vec![
                quad(rect(0.0, 0.0, SIZE, SIZE), rgba(0.1, 1.0)),
                layer(rect(10.0, 10.0, 60.0, 60.0), 0.5),
                quad(rect(10.0, 10.0, 40.0, 40.0), rgba(t, 1.0)),
                quad(rect(30.0, 30.0, 40.0, 40.0), rgba(0.4, 1.0)),
                Primitive::LayerEnd,
            ]
        };
        let (patched, _) = agree(&scene(0.2), &scene(0.8), &[2]);
        assert!(
            !patched.r.offscreen_passes.is_empty(),
            "the layer is a pass"
        );
    }

    #[test]
    fn a_patch_inside_a_folded_layer_keeps_the_fold() {
        let scene = |t: f32| {
            vec![
                layer(rect(0.0, 0.0, 100.0, 40.0), 0.5),
                quad(rect(0.0, 0.0, 40.0, 40.0), rgba(t, 1.0)),
                quad(rect(50.0, 0.0, 40.0, 40.0), rgba(0.4, 1.0)),
                Primitive::LayerEnd,
            ]
        };
        let (patched, _) = agree(&scene(0.2), &scene(0.8), &[1]);
        assert!(
            patched.r.offscreen_passes.is_empty(),
            "disjoint children fold"
        );
    }

    /// Two overlapping children under a layer of `opacity`, which therefore
    /// draws through an offscreen pass, blurred by `blur`.
    #[test]
    fn a_fade_whose_clip_holds_its_region_retints_in_place() {
        // The quads overlap, so the layer is a pass; its clip `clip`.
        let faded = |opacity: f32, clip: crate::primitive::Rect| {
            let mut out = isolated(opacity, 0.0, 0.2);
            out[1] = Primitive::Layer(LayerClip {
                clip,
                opacity,
                blur_sigma: 0.0,
                backdrop_sigma: 0.0,
            });
            out
        };
        let (wide, wider) = (rect(0.0, 0.0, 100.0, 100.0), rect(-20.0, 4.0, 150.0, 110.0));
        let mut kept = Gpu::new();
        kept.upload(&faded(0.5, wide));
        kept.present();
        assert!(kept.patch(&faded(0.6, wider), &[1]), "a patch");
        assert_eq!(kept.r.frame_stats().uploaded_ranges, 1, "its composite");
        let mut fresh = Gpu::new();
        fresh.upload(&faded(0.6, wider));
        assert!(
            kept.present() == fresh.present(),
            "what a fresh frame draws"
        );
        // One that cuts what the layer draws changes it.
        let mut gpu = Gpu::new();
        gpu.upload(&faded(0.5, wide));
        assert!(!gpu.patch(&faded(0.6, rect(20.0, 20.0, 100.0, 100.0)), &[1]));
    }

    fn isolated(opacity: f32, blur: f32, t: f32) -> Vec<Primitive> {
        vec![
            quad(rect(0.0, 0.0, SIZE, SIZE), rgba(0.1, 1.0)),
            Primitive::Layer(LayerClip {
                clip: rect(10.0, 10.0, 60.0, 60.0),
                opacity,
                blur_sigma: blur,
                backdrop_sigma: 0.0,
            }),
            quad(rect(10.0, 10.0, 40.0, 40.0), rgba(t, 1.0)),
            quad(rect(30.0, 30.0, 40.0, 40.0), rgba(0.4, 1.0)),
            Primitive::LayerEnd,
        ]
    }

    /// Two disjoint children under a layer of `opacity`, which therefore
    /// folds into them.
    fn folded(opacity: f32, t: f32) -> Vec<Primitive> {
        vec![
            quad(rect(0.0, 0.0, SIZE, SIZE), rgba(0.1, 1.0)),
            layer(rect(0.0, 0.0, 100.0, 40.0), opacity),
            quad(rect(0.0, 0.0, 40.0, 40.0), rgba(t, 1.0)),
            quad(rect(50.0, 0.0, 40.0, 40.0), rgba(0.4, 1.0)),
            Primitive::LayerEnd,
        ]
    }

    #[test]
    fn a_fade_of_an_isolated_layer_retints_its_composite() {
        let (patched, _) = agree(&isolated(0.5, 0.0, 0.2), &isolated(0.7, 0.0, 0.2), &[1]);
        assert_eq!(patched.r.offscreen_passes.len(), 1, "the layer is a pass");
        assert_eq!(patched.r.frame_stats().uploaded_ranges, 1, "its composite");
        agree(&isolated(0.5, 0.0, 0.2), &isolated(0.7, 0.0, 0.9), &[1, 2]);
        agree(&isolated(0.5, 3.0, 0.2), &isolated(0.3, 3.0, 0.2), &[1]);
    }

    #[test]
    fn a_fade_of_a_folded_layer_refolds_its_children() {
        let (patched, _) = agree(&folded(0.5, 0.2), &folded(0.3, 0.2), &[1]);
        assert!(patched.r.offscreen_passes.is_empty(), "the layer folds");
        assert_eq!(patched.r.frame_stats().uploaded_ranges, 1, "both children");
        agree(&folded(0.5, 0.2), &folded(0.3, 0.9), &[1, 2]);
    }

    #[test]
    fn a_presented_fade_matches_a_fresh_frame() {
        for (before, after) in [
            (isolated(0.5, 0.0, 0.2), isolated(0.8, 0.0, 0.2)),
            (folded(0.5, 0.2), folded(0.8, 0.2)),
        ] {
            let mut kept = Gpu::new();
            kept.upload(&before);
            kept.present();
            kept.present();
            assert!(kept.patch(&after, &[1]));
            let shown = kept.present();
            assert!(
                matches!(kept.r.last_damage(), crate::damage::Region::Rects(_)),
                "a partial redraw, not {:?}",
                kept.r.last_damage()
            );
            let mut fresh = Gpu::new();
            fresh.upload(&after);
            assert!(shown == fresh.present(), "pixel-identical to a fresh frame");
        }
    }

    #[test]
    fn a_fade_that_changes_how_the_layer_draws_is_not_a_patch() {
        let mut gpu = Gpu::new();
        let mut refused = |before: Vec<Primitive>, after: Vec<Primitive>| {
            gpu.upload(&before);
            assert!(!gpu.patch(&after, &[1]));
        };
        // Opaque, or invisible: the plan changes.
        refused(isolated(0.5, 0.0, 0.2), isolated(1.0, 0.0, 0.2));
        refused(isolated(0.5, 0.0, 0.2), isolated(0.0, 0.0, 0.2));
        refused(folded(0.5, 0.2), folded(1.0, 0.2));
        refused(isolated(1.0, 0.0, 0.2), isolated(0.5, 0.0, 0.2));
        refused(isolated(1.0, 3.0, 0.2), isolated(0.5, 3.0, 0.2));
        // Another blur, or a clip that cuts what the layer draws.
        refused(isolated(0.5, 2.0, 0.2), isolated(0.5, 3.0, 0.2));
        let mut moved = isolated(0.5, 0.0, 0.2);
        moved[1] = layer(rect(12.0, 10.0, 60.0, 60.0), 0.5);
        refused(isolated(0.5, 0.0, 0.2), moved);
    }

    #[test]
    fn a_patch_under_a_moved_root_agrees() {
        let scene = |t: f32| {
            vec![
                quad(rect(0.0, 0.0, SIZE, SIZE), rgba(0.1, 1.0)),
                Primitive::Transform(TransformSlot(0)),
                quad(rect(10.0, 10.0, 20.0, 20.0), rgba(t, 1.0)),
                Primitive::TransformEnd,
            ]
        };
        let mut patched = Gpu::new();
        let mut whole = Gpu::new();
        for g in [&mut patched, &mut whole] {
            g.r.upload_with_transforms(&mut g.gpu, &scene(0.2), &[Affine2::translate(0.0, 0.0)]);
            assert_eq!(
                g.r.set_transforms(&[Affine2::translate(0.0, 12.0)]),
                TransformUpdate::Moved
            );
        }
        assert!(patched.patch(&scene(0.8), &[2]));
        whole.r.upload_with_transforms(
            &mut whole.gpu,
            &scene(0.8),
            &[Affine2::translate(0.0, 0.0)],
        );
        whole.r.set_transforms(&[Affine2::translate(0.0, 12.0)]);
        same_state(&patched.r, &whole.r);
        assert_eq!(patched.present(), whole.present());
    }

    #[test]
    fn an_unchanged_rewrite_patches_nothing() {
        let scene = vec![quad(rect(4.0, 4.0, 20.0, 20.0), rgba(0.3, 1.0))];
        let (patched, _) = agree(&scene, &scene, &[0]);
        assert_eq!(patched.r.frame_stats().uploaded_ranges, 0);
    }

    #[test]
    fn a_rewrite_that_does_not_fit_its_slot_splices() {
        let mut gpu = Gpu::new();
        let texture = gpu.texture();
        let other = gpu.texture();
        let before = kinds(texture, 0.2);
        let spliced = |after: Vec<Primitive>, at: u32| {
            let mut patched = Gpu::new();
            let mut whole = Gpu::new();
            patched.upload(&before);
            whole.upload(&before);
            assert!(patched.patch(&after, &[at]), "entry {at} spliced");
            whole.upload(&after);
            same_scene(&patched.r, &whole.r);
        };
        // A new kind.
        let mut after = before.clone();
        after[1] = quad(rect(4.0, 4.0, 20.0, 12.0), rgba(0.2, 0.8));
        spliced(after, 1);
        // A new texture.
        let mut after = before.clone();
        if let Primitive::Image(image) = &mut after[6] {
            image.texture = other;
        }
        spliced(after, 6);
        // Another glyph count, beside a recolored box.
        let mut after = before.clone();
        if let Primitive::GlyphRun(run) = &mut after[7] {
            run.glyphs = run.glyphs[..run.glyphs.len() - 1].into();
        }
        after[6] = before[6].clone();
        after[1] = kinds(texture, 0.9)[1].clone();
        let mut patched = Gpu::new();
        let mut whole = Gpu::new();
        patched.upload(&before);
        whole.upload(&before);
        assert!(patched.patch(&after, &[1, 6, 7]));
        whole.upload(&after);
        same_scene(&patched.r, &whole.r);
    }

    #[test]
    fn a_leaf_of_the_surface_takes_a_new_box_in_place() {
        let mut gpu = Gpu::new();
        let texture = gpu.texture();
        let before = kinds(texture, 0.2);
        let mut after = before.clone();
        after[1] = Primitive::AnalyticRRect(AnalyticRRect {
            rect: rect(4.0, 4.0, 22.0, 12.0),
            color: rgba(0.2, 0.8),
            radius: Corners::SHARP,
            border: Border::NONE,
        });
        // Far past the segment it was drawn in, over the others.
        after[2] = Primitive::AnalyticEllipse(AnalyticEllipse {
            rect: rect(2.0, 20.0, 90.0, 40.0),
            color: rgba(0.6, 0.8),
            border: Border::NONE,
        });
        let (patched, _) = agree(&before, &after, &[1, 2]);
        assert_eq!(patched.r.holes, 0, "rewritten where they were lowered");
    }

    #[test]
    fn a_run_whose_glyphs_take_other_boxes_is_rewritten_in_place() {
        use crate::primitive::GlyphInstanceData;
        let mut gpu = Gpu::new();
        let texture = gpu.texture();
        let before = kinds(texture, 0.2);
        let mut after = before.clone();
        // Another text of as many glyphs, each over a box of its own.
        let Primitive::GlyphRun(run) = &mut after[7] else {
            panic!("a glyph run");
        };
        let moved: Vec<GlyphInstanceData> = (run.glyphs.iter().enumerate())
            .map(|(i, g)| GlyphInstanceData {
                rect: rect(
                    g.rect.x + i as f32,
                    g.rect.y - 2.0,
                    g.rect.w + 1.0,
                    g.rect.h + 3.0,
                ),
                ..*g
            })
            .collect();
        run.glyphs = moved.into();
        let (patched, _) = agree(&before, &after, &[7]);
        assert_eq!(patched.r.holes, 0, "rewritten where it was lowered");
        let mut kept = Gpu::new();
        kept.upload(&before);
        kept.present();
        kept.present();
        assert!(kept.patch(&after, &[7]));
        let shown = kept.present();
        let mut fresh = Gpu::new();
        fresh.upload(&after);
        assert!(shown == fresh.present(), "pixel-identical to a fresh frame");
    }

    /// `n` quads in rows, moved right by `dx` and tinted `t`, as one batch
    /// over a background, and as the quads one by one.
    fn batched(n: usize, dx: f32, t: f32) -> (Vec<Primitive>, Vec<Primitive>) {
        let quads: Vec<_> = many(n, dx, t)
            .into_iter()
            .map(|p| match p {
                Primitive::Quad(q) => q,
                _ => unreachable!(),
            })
            .collect();
        let bg = quad(rect(0.0, 0.0, SIZE, SIZE), rgba(0.1, 1.0));
        let one = std::iter::once(bg.clone())
            .chain(quads.iter().map(|&q| Primitive::Quad(q)))
            .collect();
        (
            vec![bg, Primitive::Quads(crate::QuadBatch::new(quads))],
            one,
        )
    }

    #[test]
    fn a_batch_draws_what_its_quads_draw_one_by_one() {
        let (batch, one) = batched(300, 0.5, 0.4);
        let mut a = Gpu::new();
        a.upload(&batch);
        let mut b = Gpu::new();
        b.upload(&one);
        assert_eq!(a.r.quad_scratch, b.r.quad_scratch);
        assert_eq!(a.r.segments.len(), 1, "one draw");
        assert!(a.present() == b.present());
        // Placed: as the quads would be placed one by one.
        let place = crate::MeshPlace {
            scale: [0.5, 2.0],
            offset: [3.0, -4.0],
        };
        let Primitive::Quads(q) = &batch[1] else {
            unreachable!()
        };
        let placed = vec![batch[0].clone(), Primitive::Quads(q.clone().placed(place))];
        let mut a = Gpu::new();
        a.upload(&placed);
        let mut b = Gpu::new();
        let one: Vec<_> = std::iter::once(batch[0].clone())
            .chain(
                q.quads
                    .iter()
                    .map(|x| Primitive::Quad(q.clone().placed(place).placed_quad(x))),
            )
            .collect();
        b.upload(&one);
        assert_eq!(a.r.quad_scratch, b.r.quad_scratch);
    }

    #[test]
    fn a_batch_rewritten_in_place_matches_a_fresh_frame() {
        let mut kept = Gpu::new();
        kept.upload(&batched(300, 0.0, 0.2).0);
        kept.present();
        kept.present();
        let after = batched(300, 1.5, 0.7).0;
        assert!(kept.patch(&after, &[1]));
        assert_eq!(kept.r.holes, 0, "rewritten where it was lowered");
        let shown = kept.present();
        let mut fresh = Gpu::new();
        fresh.upload(&after);
        assert_eq!(kept.r.quad_scratch, fresh.r.quad_scratch);
        assert!(shown == fresh.present(), "pixel-identical to a fresh frame");
        // The same quads again: nothing to draw.
        assert!(kept.patch(&after, &[1]));
        let skipped = kept.r.damage_stats().skipped_frames;
        kept.present();
        assert_eq!(kept.r.damage_stats().skipped_frames, skipped + 1);
        // Another count is not a patch.
        assert!(!kept.patch(&batched(200, 1.5, 0.7).0, &[1]));
    }

    #[test]
    fn a_presented_move_redraws_where_it_was_and_is() {
        let rows = |dx: f32| -> Vec<Primitive> {
            (0..10)
                .map(|i| {
                    let x = if i == 4 { 4.0 + dx } else { 4.0 };
                    quad(rect(x, 4.0 + i as f32 * 12.0, 30.0, 9.0), rgba(0.7, 0.8))
                })
                .collect()
        };
        let mut kept = Gpu::new();
        kept.upload(&rows(0.0));
        kept.present();
        kept.present();
        assert!(kept.patch(&rows(60.0), &[4]));
        let shown = kept.present();
        let crate::damage::Region::Rects(rects) = *kept.r.last_damage() else {
            panic!("a partial redraw, not {:?}", kept.r.last_damage());
        };
        let area: f32 = rects.iter().map(|r| r.w * r.h).sum();
        assert!(area < 2.0 * 34.0 * 13.0, "the row's two places: {rects:?}");
        let mut fresh = Gpu::new();
        fresh.upload(&rows(60.0));
        assert!(shown == fresh.present(), "pixel-identical to a fresh frame");
        // Off the surface and back.
        assert!(kept.patch(&rows(SIZE), &[4]));
        let shown = kept.present();
        let mut fresh = Gpu::new();
        fresh.upload(&rows(SIZE));
        assert!(shown == fresh.present());
        assert!(kept.patch(&rows(10.0), &[4]));
        let shown = kept.present();
        let mut fresh = Gpu::new();
        fresh.upload(&rows(10.0));
        assert!(shown == fresh.present());
    }

    #[test]
    fn a_presented_mesh_move_redraws_where_it_was_and_is() {
        for mapped in [false, true] {
            let mut kept = if mapped { Gpu::mapped() } else { Gpu::new() };
            kept.upload(&meshes(0.2, 0.0));
            kept.present();
            kept.present();
            for (t, dx) in [(0.2, 30.0), (0.8, 30.0), (0.8, -20.0)] {
                let after = meshes(t, dx);
                assert!(kept.patch(&after, &[1, 2, 3]));
                let shown = kept.present();
                let crate::damage::Region::Rects(rects) = *kept.r.last_damage() else {
                    panic!("a partial redraw, not {:?}", kept.r.last_damage());
                };
                assert!(!rects.is_empty());
                let mut fresh = Gpu::new();
                fresh.upload(&after);
                assert!(shown == fresh.present(), "pixel-identical to a fresh frame");
            }
        }
    }

    /// `n` quads in rows, each moved right by `dx` and tinted `t`.
    fn many(n: usize, dx: f32, t: f32) -> Vec<Primitive> {
        (0..n)
            .map(|i| {
                let (x, y) = ((i % 32) as f32 * 4.0, (i / 32) as f32 * 3.0);
                quad(rect(x + dx, y, 3.0, 2.0), rgba(t, 0.8))
            })
            .collect()
    }

    #[test]
    fn a_large_patch_keys_its_entries_once_they_are_needed() {
        let n = super::LAZY_KEYS + 64;
        let all: Vec<u32> = (0..n as u32).collect();
        agree(&many(n, 0.0, 0.2), &many(n, 1.0, 0.6), &all);
        let mut kept = Gpu::new();
        kept.upload(&many(n, 0.0, 0.2));
        kept.present();
        kept.present();
        assert!(kept.patch(&many(n, 1.0, 0.6), &all));
        assert!(kept.r.stale_keys.is_some(), "left unkeyed");
        let shown = kept.present();
        assert_eq!(*kept.r.last_damage(), crate::damage::Region::Full);
        let mut fresh = Gpu::new();
        fresh.upload(&many(n, 1.0, 0.6));
        assert!(shown == fresh.present(), "pixel-identical to a fresh frame");
        // One entry changes on its own: the others are keyed first, and
        // that frame is redrawn whole.
        let mut one = many(n, 1.0, 0.6);
        one[5] = quad(rect(20.0, 0.0, 3.0, 2.0), rgba(0.9, 0.8));
        assert!(kept.patch(&one, &[5]));
        assert!(kept.r.stale_keys.is_none());
        let shown = kept.present();
        let mut fresh = Gpu::new();
        fresh.upload(&one);
        assert!(shown == fresh.present());
        // And the next one only where it changed.
        assert!(kept.patch(&many(n, 1.0, 0.6), &[5]));
        let shown = kept.present();
        let crate::damage::Region::Rects(rects) = *kept.r.last_damage() else {
            panic!("a partial redraw, not {:?}", kept.r.last_damage());
        };
        assert!(rects.iter().all(|r| r.w * r.h < 64.0), "{rects:?}");
        let mut fresh = Gpu::new();
        fresh.upload(&many(n, 1.0, 0.6));
        assert!(shown == fresh.present());
    }

    #[test]
    fn keys_left_stale_are_brought_up_when_the_patches_stop() {
        let n = super::LAZY_KEYS;
        let all: Vec<u32> = (0..n as u32).collect();
        let mut kept = Gpu::new();
        kept.upload(&many(n, 0.0, 0.2));
        kept.present();
        assert!(kept.patch(&many(n, 1.0, 0.6), &all));
        kept.present();
        // Nothing changed since: one frame whole, then none.
        kept.present();
        assert!(kept.r.stale_keys.is_none());
        let skipped = kept.r.damage_stats().skipped_frames;
        kept.present();
        assert_eq!(kept.r.damage_stats().skipped_frames, skipped + 1);
        // A whole upload keys from the scene again.
        let mut whole = Gpu::new();
        whole.upload(&many(n, 1.0, 0.6));
        assert!(kept.patch(&many(n, 2.0, 0.3), &all));
        kept.upload(&many(n, 1.0, 0.6));
        same_state_but_stamps(&kept.r, &whole.r);
    }

    #[test]
    fn a_rewrite_neither_in_place_nor_of_surface_leaves_is_refused() {
        let mut gpu = Gpu::new();
        let texture = gpu.texture();
        let before = kinds(texture, 0.2);
        // A stream of another length.
        let mut after = before.clone();
        after.push(quad(rect(0.0, 0.0, 4.0, 4.0), rgba(0.2, 1.0)));
        gpu.upload(&before);
        assert!(!gpu.patch(&after, &[1]), "another length");
        // A leaf that no longer fits, over its neighbor in a folded group.
        let group = folded(0.5, 0.2);
        let mut after = group.clone();
        after[2] = quad(rect(0.0, 0.0, 60.0, 40.0), rgba(0.2, 1.0));
        gpu.upload(&group);
        assert!(!gpu.patch(&after, &[2]), "the group no longer folds");
        // A frame capturing a backdrop.
        let frosted = vec![
            quad(rect(0.0, 0.0, SIZE, SIZE), rgba(0.1, 1.0)),
            Primitive::Layer(LayerClip {
                clip: rect(10.0, 10.0, 50.0, 50.0),
                opacity: 1.0,
                blur_sigma: 0.0,
                backdrop_sigma: 6.0,
            }),
            quad(rect(20.0, 20.0, 10.0, 10.0), rgba(0.5, 1.0)),
            Primitive::LayerEnd,
        ];
        gpu.upload(&frosted);
        let mut after = frosted.clone();
        after[2] = quad(rect(20.0, 20.0, 10.0, 10.0), rgba(0.9, 1.0));
        assert!(!gpu.patch(&after, &[2]), "a capture refuses");
    }

    #[test]
    fn a_refused_patch_changes_nothing() {
        let mut patched = Gpu::new();
        let mut whole = Gpu::new();
        // One child of a folded group recolored, the other grown over it.
        let before = folded(0.5, 0.2);
        let mut after = folded(0.5, 0.9);
        after[3] = quad(rect(30.0, 0.0, 44.0, 40.0), rgba(0.4, 1.0));
        patched.upload(&before);
        whole.upload(&before);
        assert!(!patched.patch(&after, &[2, 3]));
        same_state(&patched.r, &whole.r);
    }

    #[test]
    fn a_presented_patch_redraws_only_its_draw_and_matches_a_fresh_frame() {
        let rows = |hot: usize| -> Vec<Primitive> {
            (0..10)
                .map(|i| {
                    let a = if i == hot { 0.9 } else { 0.5 };
                    quad(rect(4.0, 4.0 + i as f32 * 12.0, 100.0, 9.0), rgba(0.7, a))
                })
                .collect()
        };
        let mut kept = Gpu::new();
        kept.upload(&rows(99));
        kept.present();
        kept.present();
        assert!(kept.patch(&rows(4), &[4]));
        let shown = kept.present();
        let crate::damage::Region::Rects(rects) = *kept.r.last_damage() else {
            panic!("a partial redraw, not {:?}", kept.r.last_damage());
        };
        assert_eq!(rects.len(), 1);
        assert!(rects[0].h < 14.0, "one row: {:?}", rects[0]);
        let mut fresh = Gpu::new();
        fresh.upload(&rows(4));
        assert!(shown == fresh.present(), "pixel-identical to a fresh frame");
        // And a second patch back, without anything else in between.
        assert!(kept.patch(&rows(99), &[4]));
        let shown = kept.present();
        let mut fresh = Gpu::new();
        fresh.upload(&rows(99));
        assert!(shown == fresh.present());
    }
}
