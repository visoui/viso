//! Splicing an uploaded frame.
//!
//! A frame whose shape changed in one place — a virtual list mounts a row and
//! unmounts another, a label's text gains a glyph — rewrites a run of the
//! stream it uploaded last and leaves the rest where it was, only moved.
//! [`Renderer::splice`] takes those runs: each replaced run's entries are
//! spliced out of the retained scene and the new primitives' spliced in,
//! every later entry keeping its retained content and moving its stream index
//! and store slot by the difference. Only the inserted primitives are
//! ingested.
//!
//! A run may only cross leaves — quads, analytic shapes and shadows, images,
//! glyph runs, meshes, line meshes and paths tessellated in their color:
//! what opens a layer, a transform root or a capture is not spliced. A run
//! may lie in a folded group while its children stay provably apart, and in
//! an offscreen layer while the region its content covers stays the one its
//! target was sized to; a blurred, filtered or erasing layer is not spliced
//! into. The caller uploads the stream whole then.
//!
//! Lowering splices too. A draw reads its instances wherever its segment
//! points, so the inserted leaves are lowered at the tail of each family's
//! scratch and only that tail is uploaded; every other instance keeps its
//! slot, and the slots the replaced leaves held are left for the next whole
//! lowering to reclaim. The segments around the run are lowered again with
//! it, so they join as a whole lowering would join them; one too long to
//! lower again is cut where the run meets it, a join lost until the next
//! whole lowering. Past [`FRAGMENTS`] lost joins, once the slots left
//! behind outnumber half the live ones, or for a splice of more than
//! [`RUNS_IN_PLACE`] runs, a splice lowers whole.

use std::ops::Range;

use viso_gpu::GpuBackend;

use super::patch::NOT_LOWERED;
use super::{
    LayerDrawn, OffscreenPass, PassTarget, Renderer, RoundMask, Segment, SegmentKind,
    keeps_to_a_round_clip, scan_layer_subtree,
};
use crate::batch::joins;
use crate::effect_plan::{LayerPlan, LayerRequest, plan_layer};
use crate::primitive::Primitive;
use crate::primitive::Rect;
use crate::scene::EmitContext;
use crate::scene::bounds::Bounds;
use crate::scene::splice::{Draw, Inserted};
use crate::scene::store::{GlyphRunEntry, Spread, line_spread, mesh_spread};

/// A segment beside a spliced run is lowered again with it while it draws
/// at most this many instances; a longer one is cut where the run meets it.
const RELOWER: u32 = 256;

/// How many joins splices may lose before one lowers whole.
const FRAGMENTS: u32 = 64;

/// The most runs a splice lowers in place, and at most an eighth of the
/// paint order: each moves the segments after it, so a splice of more costs
/// more than lowering the frame whole.
const RUNS_IN_PLACE: usize = 64;

/// What lowering a run reuses from splice to splice.
#[derive(Debug, Default)]
pub(super) struct Lowering {
    /// The segments replacing the ones the run touched, and the entry each
    /// opens at.
    segments: Vec<Segment>,
    entries: Vec<u32>,
    /// The segments the run's entries were lowered into, and the entry each
    /// opens at.
    run: Vec<Segment>,
    opens: Vec<u32>,
    /// Where each entry lowered again starts in its family's scratch.
    cursors: Vec<u32>,
}

/// The leaf families' scratch lengths, by [`super::patch::Family`].
type Tails = [usize; 8];

/// Whether a segment of `kind` draws leaves only.
fn draws_leaves(kind: SegmentKind) -> bool {
    matches!(
        kind,
        SegmentKind::Quad
            | SegmentKind::AnalyticRRect
            | SegmentKind::AnalyticEllipse
            | SegmentKind::AnalyticCapsule
            | SegmentKind::AnalyticLine
            | SegmentKind::AnalyticShadow
            | SegmentKind::Image { .. }
            | SegmentKind::GlyphRun { .. }
            | SegmentKind::MtsdfRun { .. }
            | SegmentKind::CurveRun { .. }
            | SegmentKind::Mesh
            | SegmentKind::Lines { .. }
    )
}

/// What a splice that may go ahead changes beside the runs: the requests
/// and plans of the layers they lie in, by index in `layers`, and what the
/// offscreen ones' content covers, by pass.
struct Accepted {
    requests: Vec<(usize, LayerRequest, LayerPlan)>,
    covers: Vec<(u32, Rect)>,
}

/// Whether `inner` lies within `outer`: an empty one anywhere.
pub(super) fn within(inner: Rect, outer: Rect) -> bool {
    !inner.has_area() || outer.union(inner) == outer
}

/// Where old stream index `source`, opening a layer around or after the
/// runs `splices` cross, lies once they are spliced: the runs before it move
/// it, the ones it opens around do not.
fn moved_by(splices: &[Splice], source: u32) -> usize {
    let mut before = 0i64;
    let mut shift = 0i64;
    for s in splices {
        let at = i64::from(s.at) - before;
        if at + i64::from(s.removed) <= i64::from(source) {
            shift += s.shift();
        }
        before += s.shift();
    }
    (i64::from(source) + shift) as usize
}

/// The pass a run drawn into offscreen pass `pass` lowers into, the
/// surface's for `None`.
fn target_of(pass: Option<u32>) -> PassTarget {
    match pass {
        None => PassTarget::Main,
        Some(pass) => PassTarget::Offscreen(pass as usize),
    }
}

/// Whether a segment of `kind` draws instances from a leaf family's
/// scratch, where a splice leaves the slots it no longer draws: a mesh's
/// lie in its resident buffers, which count their own.
fn draws_scratch(kind: SegmentKind) -> bool {
    !matches!(
        kind,
        SegmentKind::Mesh | SegmentKind::Lines { .. } | SegmentKind::PaintMesh { .. }
    )
}

/// One run of a stream a splice rewrote: the `inserted` primitives from `at`
/// in the new stream stand where `removed` primitives stood in the old one.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Splice {
    pub at: u32,
    pub removed: u32,
    pub inserted: u32,
}

impl Splice {
    fn shift(&self) -> i64 {
        i64::from(self.inserted) - i64::from(self.removed)
    }
}

/// Whether a paint-order entry over `store` is a leaf.
fn is_leaf_entry(store: crate::scene::store::StoreRef) -> bool {
    crate::scene::splice::Leaf::of(store).is_some()
}

impl Renderer {
    /// Whether `prim` is a leaf a splice can cross: one paint-order entry
    /// over one slot of its kind's store. A path is one when it is
    /// tessellated in its color, with no shadow; one filled through a mask
    /// or a gradient's coverage is not.
    pub(super) fn is_leaf(&self, prim: &Primitive) -> bool {
        match prim {
            Primitive::Path(path) => {
                !self.coverage_paths && path.paint.is_solid() && path.shadow.is_none()
            }
            _ => is_leaf(prim),
        }
    }
}

/// Whether `prim` is a leaf a splice can cross whatever the renderer.
fn is_leaf(prim: &Primitive) -> bool {
    matches!(
        prim,
        Primitive::Quad(_)
            | Primitive::AnalyticRRect(_)
            | Primitive::AnalyticEllipse(_)
            | Primitive::AnalyticCapsule(_)
            | Primitive::AnalyticLine(_)
            | Primitive::AnalyticShadow(_)
            | Primitive::Image(_)
            | Primitive::Scene(_)
            | Primitive::GlyphRun(_)
            | Primitive::Mesh(_)
            | Primitive::Lines(_)
    )
}

impl Renderer {
    /// Bring the uploaded frame to `primitives`: the stream last uploaded with
    /// the runs `splices` — ascending, apart, in the new stream's indices —
    /// rewritten. Only the inserted primitives are ingested; the frame is
    /// lowered, uploaded and keyed for damage as an upload would.
    ///
    /// Returns `false`, having changed nothing, when a run crosses anything
    /// but leaves, when a folded group it lies in would no longer fold, when an
    /// offscreen layer it lies in is blurred, filtered or erasing, or would
    /// change the region it draws, or when the frame captures a
    /// backdrop. Upload the stream whole then.
    pub fn splice<B: GpuBackend>(
        &mut self,
        backend: &mut B,
        primitives: &[Primitive],
        splices: &[Splice],
    ) -> bool {
        if self.stream_stale {
            return false;
        }
        // Entries move: keys left stale cannot be found again after. The runs
        // are checked against the content the keys hold.
        self.refresh_keys();
        let Some(Accepted { requests, covers }) = self.splices(primitives, splices) else {
            return false;
        };
        let inserted = || {
            splices
                .iter()
                .flat_map(|s| &primitives[s.at as usize..(s.at + s.inserted) as usize])
        };
        let extends = inserted().any(Primitive::extends_range);
        // An sRGB surface maps such a color into it, which a whole upload does.
        if extends && !self.color_domain().requires_extended_range() {
            return false;
        }
        self.extended |= extends || inserted().any(|p| self.light_of(p).is_some());
        for s in splices {
            self.place_scenes(
                backend,
                &primitives[s.at as usize..(s.at + s.inserted) as usize],
            );
        }
        let mut in_place = self.lowers_in_place()
            && splices.len() <= RUNS_IN_PLACE
            && splices.len() * 8 <= self.scene.paint_order.len();
        let tails = self.tails();
        self.begin_leaf_lowering(backend, false);
        let mut new = std::mem::take(&mut self.spliced);
        let mut runs = std::mem::take(&mut self.spliced_runs);
        let (mut meshes, mut lines) = std::mem::take(&mut self.spliced_meshes);
        if in_place {
            self.meshes.begin_in_place();
            self.line_meshes.begin_in_place();
            self.paint_meshes.begin_in_place();
        }
        self.scene.ingest_stats.dirty_primitives = 0;
        self.scene.ingest_stats.path_tessellations = 0;
        // Right to left: a run's old indices are its new ones less what the
        // runs before it moved, and nothing before it has moved yet.
        let mut before: i64 = splices.iter().map(Splice::shift).sum();
        for s in splices.iter().rev() {
            before -= s.shift();
            let old = (i64::from(s.at) - before) as u32;
            let context = self.spliced_context(old);
            new.clear();
            runs.clear();
            meshes.clear();
            lines.clear();
            let mut paths: Vec<&crate::primitive::Path> = Vec::new();
            for (j, prim) in primitives[s.at as usize..(s.at + s.inserted) as usize]
                .iter()
                .enumerate()
            {
                let source = old + j as u32;
                let (draw, bounds) = match prim {
                    Primitive::GlyphRun(run) => {
                        if run.glyphs.is_empty() {
                            continue;
                        }
                        runs.push(GlyphRunEntry::of(run));
                        (Draw::Glyphs, Bounds::default())
                    }
                    Primitive::Mesh(mesh) => {
                        meshes.push(mesh.clone());
                        (Draw::Mesh, Bounds::default())
                    }
                    Primitive::Lines(line) => {
                        lines.push(line.clone());
                        (Draw::Lines, Bounds::default())
                    }
                    Primitive::Path(path) => {
                        paths.push(path);
                        (Draw::Path, Bounds::default())
                    }
                    _ => match self.leaf_instance(prim, context.fold) {
                        Some((instance, bounds)) => (Draw::Instance(instance), bounds),
                        None => continue,
                    },
                };
                new.push(Inserted {
                    draw,
                    context,
                    bounds,
                    source,
                });
            }
            let order = &self.scene.paint_order;
            let from = order.partition_point(|e| e.source < old);
            let to = order.partition_point(|e| e.source < old + s.removed);
            let [m, l, p] = self.scene.splice(
                from..to,
                &new,
                &runs,
                (&meshes, &lines, &paths),
                self.scale,
                s.shift(),
            );
            self.meshes.splice_slots(false, m.at, m.removed, m.added);
            self.meshes.splice_slots(true, p.at, p.removed, p.added);
            self.paint_meshes
                .splice_slots(true, p.at, p.removed, p.added);
            self.line_meshes
                .splice_slots(false, l.at, l.removed, l.added);
            in_place = in_place
                && self
                    .lower_run(backend, from, to - from, new.len(), context.offscreen)
                    .is_some();
            self.splice_surface_draws(from, to - from, new.len(), context.offscreen);
            self.shift_marks(old + s.removed, s.shift());
        }
        for (at, request, plan) in requests {
            let eliminated = |plan: &LayerPlan| u32::from(!plan.eliminated.is_empty());
            self.layers_eliminated =
                self.layers_eliminated + eliminated(&plan) - eliminated(&self.layer_plans[at]);
            self.layers[at].request = request;
            self.layer_plans[at] = plan;
        }
        for (pass, covers) in covers {
            self.offscreen_passes[pass as usize].covers = covers;
        }
        self.spliced = new;
        // The store holds the runs now.
        runs.clear();
        self.spliced_runs = runs;
        // The stores hold the meshes now: nothing else keeps their buffers.
        meshes.clear();
        lines.clear();
        self.spliced_meshes = (meshes, lines);
        self.stream_len = primitives.len();
        if in_place {
            self.plan_stale_chunks();
            self.append_pools(backend, tails);
            self.finish_leaf_lowering();
            let (paths, count) = (self.scene.paths.len(), self.scene.meshes.len());
            self.uploaded_ranges += self.meshes.finish(backend, paths, count)
                + self.line_meshes.finish(backend, 0, self.scene.lines.len())
                + self.paint_meshes.finish(backend, paths, 0);
            self.gpu_upload_bytes += self.meshes.last_upload_bytes()
                + self.line_meshes.last_upload_bytes()
                + self.paint_meshes.last_upload_bytes();
        } else {
            self.culled_this_frame = 0;
            self.program_draws_dropped = 0;
            self.lower_from_scene(backend);
            self.sync_pools(backend);
        }
        true
    }

    /// Whether a splice may lower in place: the segments index the paint
    /// order, and the joins lost and slots left behind since the last whole
    /// lowering are few, the meshes' as their leaves'.
    fn lowers_in_place(&self) -> bool {
        let live = self.tails().iter().sum::<usize>() - self.holes;
        !self.meshes.wants_compacting()
            && !self.line_meshes.wants_compacting()
            && !self.paint_meshes.wants_compacting()
            && self.segment_entries.len() == self.segments.len()
            && self.fragments < FRAGMENTS
            && self.holes <= live / 2
    }

    /// The leaf families' scratch lengths.
    fn tails(&self) -> Tails {
        [
            self.quad_scratch.len(),
            self.analytic_rrect_scratch.len(),
            self.analytic_ellipse_scratch.len(),
            self.analytic_capsule_scratch.len(),
            self.analytic_line_scratch.len(),
            self.analytic_shadow_scratch.len(),
            self.image_scratch.len(),
            self.glyph_scratch.len(),
        ]
    }

    /// Upload what each leaf family's scratch gained past `tails`.
    fn append_pools<B: GpuBackend>(&mut self, backend: &mut B, tails: Tails) {
        let mut writes = 0;
        let mut bytes = 0;
        use super::present::CullFamily as C;
        macro_rules! append {
            ($k:expr, $cull:expr, $pool:ident, $scratch:ident) => {
                if self.$scratch.len() > tails[$k] {
                    if let Some(cull) = $cull {
                        self.present.cull_boxes.forget_from(cull, tails[$k]);
                    }
                    writes += self.$pool.append(backend, &mut self.$scratch);
                    bytes += self.$pool.last_upload_bytes();
                }
            };
        }
        append!(0, Some(C::Quad), quad_pool, quad_scratch);
        append!(
            1,
            Some(C::RRect),
            analytic_rrect_pool,
            analytic_rrect_scratch
        );
        append!(
            2,
            Some(C::Ellipse),
            analytic_ellipse_pool,
            analytic_ellipse_scratch
        );
        append!(
            3,
            Some(C::Capsule),
            analytic_capsule_pool,
            analytic_capsule_scratch
        );
        append!(4, None, analytic_line_pool, analytic_line_scratch);
        append!(
            5,
            Some(C::Shadow),
            analytic_shadow_pool,
            analytic_shadow_scratch
        );
        append!(6, Some(C::Image), image_pool, image_scratch);
        append!(7, Some(C::Glyph), glyph_pool, glyph_scratch);
        self.uploaded_ranges = writes;
        self.gpu_upload_bytes = bytes;
    }

    /// Lower the run of paint-order entries a splice just replaced: the
    /// `removed` entries from `at` the last lowering drew are now the `added`
    /// ones there. The run, and each segment beside it short enough to lower
    /// again, is lowered at the scratch tails into segments of its own; a
    /// longer one beside it keeps the instances outside the run. `None`,
    /// having changed nothing, when the run meets a segment that does not
    /// draw leaves.
    fn lower_run<B: GpuBackend>(
        &mut self,
        backend: &mut B,
        at: usize,
        removed: usize,
        added: usize,
        pass: Option<u32>,
    ) -> Option<()> {
        let firsts = &self.segment_entries;
        let entries = self.lowered.len();
        let end = at + removed;
        let shift = added as i64 - removed as i64;
        let moved = |i: usize| (i as i64 + shift) as usize;
        let entry_end = |s: usize| firsts.get(s + 1).map_or(entries, |&f| f as usize);
        let before = firsts.partition_point(|&f| (f as usize) < at);
        let after = firsts.partition_point(|&f| (f as usize) < end);

        // The segments replaced are `x..y`; the entries lowered again are
        // `a..b`, numbered as the paint order now is.
        let (mut x, mut a, mut prefix) = (before, at, None);
        if let Some(s) = before.checked_sub(1) {
            let cut = match entry_end(s) > at {
                true => self.cut(s, at..entry_end(s))?,
                false => None,
            };
            if self.relowers(s, firsts[s] as usize..at, pass) {
                (x, a) = (s, firsts[s] as usize);
            } else if let Some(c) = cut {
                let seg = self.segments[s];
                x = s;
                prefix = Some(Segment {
                    count: c - seg.start,
                    ..seg
                });
            }
        }
        let (mut y, mut b, mut suffix) = (after, at + added, None);
        match after.checked_sub(1).filter(|&s| entry_end(s) > end) {
            Some(s) => {
                let cut = self.cut(s, end..entry_end(s))?;
                y = s + 1;
                if self.relowers(s, moved(end)..moved(entry_end(s)), pass) {
                    b = moved(entry_end(s));
                } else if let Some(c) = cut {
                    let seg = self.segments[s];
                    suffix = Some(Segment {
                        start: c,
                        count: seg.start + seg.count - c,
                        ..seg
                    });
                }
            }
            None => {
                if after < self.segments.len()
                    && self.relowers(after, moved(end)..moved(entry_end(after)), pass)
                {
                    (y, b) = (after + 1, moved(entry_end(after)));
                }
            }
        }

        let mut l = std::mem::take(&mut self.lowering);
        l.cursors.clear();
        l.opens.clear();
        l.run.clear();
        std::mem::swap(&mut self.segments, &mut l.run);
        let order = std::mem::take(&mut self.scene.paint_order);
        for (i, entry) in order.iter().enumerate().take(b).skip(a) {
            if self.outside_its_pass(entry) {
                l.cursors.push(NOT_LOWERED);
                continue;
            }
            l.cursors.push(self.lowering_cursor(entry.store));
            let opened = self.segments.len();
            let context = entry.context;
            if let Some(at) = self.lower_entry(
                backend,
                entry,
                context.clip,
                target_of(context.offscreen),
                context.origin,
                i,
            ) {
                *l.cursors.last_mut().expect("pushed above") = at;
            }
            for _ in opened..self.segments.len() {
                l.opens.push(i as u32);
            }
        }
        self.scene.paint_order = order;
        std::mem::swap(&mut self.segments, &mut l.run);

        let scratch = |s: &Segment| if draws_scratch(s.kind) { s.count } else { 0 };
        let drew: u32 = self.segments[x..y].iter().map(scratch).sum();
        let kept = prefix.as_ref().map_or(0, scratch) + suffix.as_ref().map_or(0, scratch);
        self.holes += (drew - kept) as usize;
        l.segments.clear();
        l.entries.clear();
        if let Some(p) = prefix {
            l.segments.push(p);
            l.entries.push(self.segment_entries[x]);
        }
        l.segments.extend_from_slice(&l.run);
        l.entries.extend_from_slice(&l.opens);
        if let Some(s) = suffix {
            l.segments.push(s);
            l.entries.push(moved(end) as u32);
        }
        let len = l.segments.len();
        self.segments.splice(x..y, l.segments.iter().copied());
        self.replan(x, y, len);
        self.segment_entries.splice(x..y, l.entries.iter().copied());
        if shift != 0 {
            for f in &mut self.segment_entries[x + len..] {
                *f = (i64::from(*f) + shift) as u32;
            }
        }
        let old_b = (b as i64 - shift) as usize;
        self.lowered.splice(a..old_b, l.cursors.iter().copied());

        // A join a whole lowering would make between segments now side by
        // side is lost until it runs.
        let lo = x.saturating_sub(1);
        let hi = (x + len + 1).min(self.segments.len());
        for w in self.segments[lo..hi].windows(2) {
            if joins(&w[0].batch_item(), &w[1].batch_item()) {
                self.fragments += 1;
            }
        }
        self.lowering = l;
        Some(())
    }

    /// Where segment `s` draws the first of the old entries `entries` it
    /// draws, `None` when it draws none of them; `None` outright when it
    /// does not draw leaves, so where it draws them is not known.
    fn cut(&self, s: usize, entries: Range<usize>) -> Option<Option<u32>> {
        if !draws_leaves(self.segments[s].kind) {
            return None;
        }
        Some(
            self.lowered[entries]
                .iter()
                .copied()
                .find(|&c| c != NOT_LOWERED),
        )
    }

    /// Whether segment `s` may be lowered again over the paint-order
    /// entries `entries`: it is short, drawn into the run's pass `pass` (the
    /// surface's for `None`), and every one of them is a leaf there.
    fn relowers(&self, s: usize, entries: Range<usize>, pass: Option<u32>) -> bool {
        let seg = &self.segments[s];
        seg.count <= RELOWER
            && seg.target == target_of(pass)
            && draws_leaves(seg.kind)
            && self.scene.paint_order[entries]
                .iter()
                .all(|e| is_leaf_entry(e.store) && e.context.offscreen == pass)
    }

    /// The context leaves spliced in at old stream index `at` are drawn
    /// under: the one the last mark before it left, with an offscreen pass's
    /// origin and clip as its target lies.
    fn spliced_context(&self, at: u32) -> EmitContext {
        let mut context = self.context_before(at);
        if let Some(pass) = context.offscreen {
            let OffscreenPass { rect, clip, .. } = self.offscreen_passes[pass as usize];
            context.origin = [rect.x, rect.y];
            context.clip = context
                .clip
                .map(|_| Rect::new(clip.x - rect.x, clip.y - rect.y, clip.w, clip.h));
        }
        context
    }

    /// Whether offscreen pass `pass` may take the run at old stream indices
    /// `old..old + removed`, drawn under `context`: the pass draws a region of
    /// its own that nothing spreads (a blur, a filter) or erases by, and the
    /// run lies straight in it, in its root, under no clip or fold of a layer
    /// inside it.
    fn pass_takes(&self, pass: u32, context: &EmitContext, old: u32, removed: u32) -> bool {
        let p = &self.offscreen_passes[pass as usize];
        if p.base.is_none()
            || p.erase.is_some()
            || p.blurs[0] != p.blurs[1]
            || p.filters[0] != p.filters[1]
            || context.space.slot != p.slot
        {
            return false;
        }
        let Some(at) = self.layer_around(old, removed) else {
            return false;
        };
        let layer = &self.layers[at];
        layer.drawn == LayerDrawn::Offscreen(pass as usize)
            && self.layers[at + 1..]
                .iter()
                .take_while(|r| r.source < layer.end)
                .all(|r| matches!(r.drawn, LayerDrawn::Offscreen(_)))
    }

    /// The innermost layer around the old stream indices `old..old +
    /// removed`, by its index in `layers`.
    fn layer_around(&self, old: u32, removed: u32) -> Option<usize> {
        let opened = self.layers.partition_point(|r| r.source < old);
        (0..opened)
            .rev()
            .find(|&i| self.layers[i].end >= old + removed)
    }

    /// What offscreen pass `pass`'s content covers once `runs` — each run's
    /// pass, old stream index, splice and the fold its leaves draw with,
    /// ascending — splice into it, gathered as a whole upload gathers it:
    /// `None` when what of it the clip and the surface keep reaches past the
    /// region the pass draws, whose target, origin and composite hold.
    fn covers_after(
        &self,
        pass: u32,
        primitives: &[Primitive],
        runs: &[(u32, u32, Splice, f32)],
    ) -> Option<Rect> {
        let p = &self.offscreen_passes[pass as usize];
        let layer = self
            .layers
            .iter()
            .find(|r| r.drawn == LayerDrawn::Offscreen(pass as usize))?;
        let order = &self.scene.paint_order;
        let lo = order.partition_point(|e| e.source < layer.source);
        let hi = order.partition_point(|e| e.source <= layer.end);
        let base = self.transforms.place(p.slot);
        let mut union = Rect::ZERO;
        let mut next = 0;
        let insert = |union: &mut Rect, &(_, _, s, fold): &(u32, u32, Splice, f32)| {
            for prim in &primitives[s.at as usize..(s.at + s.inserted) as usize] {
                match self.leaf_content(prim, fold) {
                    Some(paint) => *union = union.accumulate(paint),
                    None => return false,
                }
            }
            true
        };
        for (i, e) in order.iter().enumerate().take(hi).skip(lo) {
            while let Some(run) = runs.get(next).filter(|r| r.1 <= e.source) {
                if !insert(&mut union, run) {
                    return None;
                }
                next += 1;
            }
            if e.context.offscreen != Some(pass)
                || runs
                    .iter()
                    .any(|&(_, old, s, _)| (old..old + s.removed).contains(&e.source))
            {
                continue;
            }
            let paint = self.entry_content(i);
            let here = self.transforms.place(e.context.space.slot);
            let paint = if here != base && paint.has_area() {
                paint.transform_bounds(&here.then(&base.inverse()))
            } else {
                paint
            };
            union = union.accumulate(paint);
        }
        if !runs[next..].iter().all(|run| insert(&mut union, run)) {
            return None;
        }
        let seen = super::seen_from(self.surface_rect(), &base);
        within(self.snap(union.intersect(p.clip).intersect(seen)), p.rect).then_some(union)
    }

    /// What leaf `prim`, drawn with fold `fold`, covers once it is ingested,
    /// as [`entry_content`](Renderer::entry_content) reads it: `None` for a
    /// path, whose extent its tessellation decides.
    fn leaf_content(&self, prim: &Primitive, fold: f32) -> Option<Rect> {
        let spread = |s: Option<Spread>, place: crate::primitive::MeshPlace| {
            s.map_or(Rect::ZERO, |s| {
                s.placed(place).inflate(s.reach * std::f32::consts::SQRT_2)
            })
        };
        Some(match prim {
            Primitive::GlyphRun(run) => run
                .instances()
                .map(|g| g.bounds())
                .reduce(Rect::union)
                .unwrap_or(Rect::ZERO),
            Primitive::Mesh(mesh) => spread(mesh_spread(&mesh.vertices), mesh.place),
            Primitive::Lines(lines) => {
                spread(line_spread(&lines.vertices), lines.frame.then(lines.place))
            }
            Primitive::Path(_) => return None,
            _ => self
                .leaf_instance(prim, fold)
                .map_or(Rect::ZERO, |(_, bounds)| bounds.paint),
        })
    }

    /// The request the innermost layer around the old stream indices
    /// `old..old + removed` makes once `splices` — the runs before this one,
    /// and this one — bring the stream to `primitives`, and the planner's
    /// verdict on it, by the layer's index in `layers`: `None` when the
    /// planner would draw the layer otherwise.
    fn replans(
        &self,
        primitives: &[Primitive],
        splices: &[Splice],
        old: u32,
        removed: u32,
    ) -> Option<(usize, LayerRequest, LayerPlan)> {
        let at = self.layer_around(old, removed)?;
        let layer = &self.layers[at];
        // An opaque layer's children decide only whether its rounded clip
        // rounds them in its parent's pass ([`Renderer::rounds_hold`]).
        if layer.layer.opacity >= 1.0 {
            return Some((at, layer.request, self.layer_plans[at]));
        }
        let source = moved_by(splices, layer.source);
        if !matches!(primitives.get(source), Some(Primitive::Layer(_))) {
            return None;
        }
        let facts = scan_layer_subtree(primitives, source);
        let request = LayerRequest {
            overlap: facts.overlap,
            analytic_shadow: facts.analytic_shadow,
            ..layer.request
        };
        let (plan, was) = (plan_layer(&request), self.layer_plans[at]);
        (plan.surviving == was.surviving
            && plan.fold_opacity.to_bits() == was.fold_opacity.to_bits())
        .then_some((at, request, plan))
    }

    /// Whether `splices` bring the stream last uploaded to `primitives` by
    /// crossing leaves alone, each layer they lie in drawn as it was: then
    /// what those layers request of the planner, by their index in `layers`,
    /// and what the offscreen ones' content covers, by pass.
    fn splices(&self, primitives: &[Primitive], splices: &[Splice]) -> Option<Accepted> {
        // A run over every backdrop capture and the composites that draw
        // them leaves what they copied as it was; one under or among them,
        // or in a backdrop layer's own content, does not.
        let above = self.above_captures();
        let in_backdrop = |old: u32| {
            self.layers
                .iter()
                .any(|l| l.layer.backdrop_sigma > 0.0 && l.source < old && old <= l.end)
        };
        let mut requests = Vec::new();
        let mut len = self.stream_len as i64;
        let mut end = 0;
        let mut before = 0;
        // The runs spliced into offscreen passes: each one's pass, old index,
        // splice and fold.
        let mut passes: Vec<(u32, u32, Splice, f32)> = Vec::new();
        for (k, s) in splices.iter().enumerate() {
            if s.at < end {
                return None;
            }
            end = s.at + s.inserted;
            len += s.shift();
            let old = (i64::from(s.at) - before) as u32;
            before += s.shift();
            if let Some(above) = above {
                let from = self.scene.paint_order.partition_point(|e| e.source < old);
                if from < above || in_backdrop(old) {
                    return None;
                }
            }
            let mark = self.marks.partition_point(|&(at, _)| at < old);
            if self
                .marks
                .get(mark)
                .is_some_and(|&(at, _)| at < old + s.removed)
            {
                return None;
            }
            let context = self.spliced_context(old);
            let run = primitives.get(s.at as usize..end as usize)?;
            if !run.iter().all(|p| self.is_leaf(p)) {
                return None;
            }
            if self.layer_around(old, s.removed).is_some() {
                requests.push(self.replans(primitives, &splices[..=k], old, s.removed)?);
            }
            if let Some(pass) = context.offscreen {
                if !self.pass_takes(pass, &context, old, s.removed) {
                    return None;
                }
                passes.push((pass, old, *s, context.fold));
            }
        }
        if len != primitives.len() as i64 {
            return None;
        }
        let mut before = 0;
        let spans = splices.iter().map(|s| {
            let old = (i64::from(s.at) - before) as u32;
            before += s.shift();
            old..old + s.removed
        });
        if !self.rounds_hold(primitives, spans, |source| moved_by(splices, source)) {
            return None;
        }
        // Stable: each pass's runs stay ascending.
        passes.sort_by_key(|&(pass, ..)| pass);
        let covers = passes
            .chunk_by(|a, b| a.0 == b.0)
            .map(|runs| Some((runs[0].0, self.covers_after(runs[0].0, primitives, runs)?)))
            .collect::<Option<Vec<_>>>()?;
        Some(Accepted { requests, covers })
    }

    /// Whether the rounded clips of opaque layers around the old stream
    /// spans `touched` draw as they did once the stream is `primitives`,
    /// `new` taking a layer's old index to its index there: one rounding its
    /// children in its parent's pass while they keep to it, one drawn
    /// through a pass and its mask while they do not. Each is checked once.
    pub(super) fn rounds_hold(
        &self,
        primitives: &[Primitive],
        touched: impl Iterator<Item = Range<u32>>,
        new: impl Fn(u32) -> usize,
    ) -> bool {
        let mut rounded: Option<Vec<(usize, RoundMask, bool)>> = None;
        for span in touched {
            let rounded = rounded.get_or_insert_with(|| {
                self.layers
                    .iter()
                    .enumerate()
                    .filter(|(_, r)| r.layer.opacity >= 1.0)
                    .filter_map(|(at, r)| {
                        let radius = primitives
                            .get(new(r.source) + 1..)?
                            .iter()
                            .take_while(|p| p.is_layer_marker())
                            .filter_map(|p| match p {
                                Primitive::ClipCorners(corners) => Some(*corners),
                                _ => None,
                            })
                            .last()
                            .filter(|corners| !corners.is_sharp())?;
                        let mask = RoundMask {
                            rect: r.layer.clip,
                            radius,
                        };
                        Some((at, mask, false))
                    })
                    .collect()
            });
            for (at, mask, checked) in rounded.iter_mut() {
                let r = &self.layers[*at];
                if *checked || r.source >= span.start || r.end < span.end {
                    continue;
                }
                *checked = true;
                let keeps = keeps_to_a_round_clip(primitives, new(r.source), *mask);
                if keeps == r.request.complex_mask {
                    return false;
                }
            }
        }
        true
    }

    /// The context of a leaf at old stream index `at`: the one the last mark
    /// before it left.
    /// The first entry over every backdrop capture of the frame and every
    /// composite drawing one; `None` for a frame that captures none.
    fn above_captures(&self) -> Option<usize> {
        if self.backdrop_captures.is_empty() {
            return None;
        }
        let under = self.backdrop_captures.iter().map(|c| c.under).max();
        let composite = self.scene.paint_order.iter().rposition(|e| {
            matches!(
                e.store,
                crate::scene::store::StoreRef::BackdropComposite { .. }
                    | crate::scene::store::StoreRef::MaterialComposite { .. }
            )
        });
        Some(under.unwrap_or(0).max(composite.map_or(0, |i| i + 1)))
    }

    fn context_before(&self, at: u32) -> EmitContext {
        match self.marks.partition_point(|&(m, _)| m < at) {
            0 => self.root_context,
            i => self.marks[i - 1].1,
        }
    }

    /// Move every mark and layer bound from old stream index `from` on by
    /// `shift`.
    fn shift_marks(&mut self, from: u32, shift: i64) {
        if shift == 0 {
            return;
        }
        let moved = |at: &mut u32| {
            if *at >= from {
                *at = (i64::from(*at) + shift) as u32;
            }
        };
        let first = self.marks.partition_point(|&(at, _)| at < from);
        for (at, _) in &mut self.marks[first..] {
            moved(at);
        }
        for layer in &mut self.layers {
            moved(&mut layer.source);
            moved(&mut layer.end);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::super::testing::*;
    use super::*;
    use crate::primitive::{GlyphInstanceData, GlyphLane, GlyphRunDraw, LayerClip, TransformSlot};

    /// A run of `n` glyphs at `(x, y)`.
    fn text(texture: viso_gpu::TextureId, x: f32, y: f32, n: usize) -> Primitive {
        Primitive::GlyphRun(GlyphRunDraw {
            glyphs: (0..n)
                .map(|i| GlyphInstanceData {
                    rect: rect(x + i as f32 * 5.0, y, 4.0, 6.0),
                    uv: rect(0.0, 0.0, 0.5, 0.5),
                    turn: 0.0,
                    grow: 0.0,
                })
                .collect(),
            origin: crate::Point::ZERO,
            atlas: texture,
            color: rgba(0.9, 1.0),
            lane: GlyphLane::CoverageA8,
        })
    }

    /// Row `i` of a list: a quad and a label of `glyphs` glyphs.
    fn row(texture: viso_gpu::TextureId, i: usize, glyphs: usize) -> [Primitive; 2] {
        let y = 4.0 + i as f32 * 10.0;
        [
            quad(rect(4.0, y, 100.0, 8.0), rgba(0.1 * (i % 7) as f32, 1.0)),
            text(texture, 8.0, y + 1.0, glyphs),
        ]
    }

    /// Rows `rows` of a list scrolled in a viewport, between a background and
    /// a footer; row `long` has a longer label.
    fn list(
        texture: viso_gpu::TextureId,
        rows: std::ops::Range<usize>,
        long: usize,
    ) -> Vec<Primitive> {
        let mut out = vec![
            quad(rect(0.0, 0.0, SIZE, SIZE), rgba(0.05, 1.0)),
            layer(rect(0.0, 0.0, SIZE, 100.0), 1.0),
            Primitive::Transform(TransformSlot(0)),
        ];
        for i in rows {
            out.extend(row(texture, i, if i == long { 6 } else { 3 }));
        }
        out.extend([
            Primitive::TransformEnd,
            Primitive::LayerEnd,
            quad(rect(0.0, 110.0, SIZE, 10.0), rgba(0.3, 1.0)),
        ]);
        out
    }

    /// Uploads `before`, then brings one renderer to `after` by splicing
    /// `splices` and another by uploading `after` whole; both must agree.
    #[track_caller]
    /// The spliced renderer lowers its instances in place, and then uploads
    /// them; the one returned uploads.
    fn agree(before: &[Primitive], after: &[Primitive], splices: &[Splice]) -> (Gpu, Gpu) {
        let mut pair = None;
        for mapped in [true, false] {
            let mut spliced = if mapped { Gpu::mapped() } else { Gpu::new() };
            let mut whole = Gpu::new();
            spliced.upload(before);
            whole.upload(before);
            assert!(spliced.splice(after, splices), "a splice");
            whole.upload(after);
            same_scene(&spliced.r, &whole.r);
            pair = Some((spliced, whole));
        }
        pair.unwrap()
    }

    fn at(at: u32, removed: u32, inserted: u32) -> Splice {
        Splice {
            at,
            removed,
            inserted,
        }
    }

    #[test]
    fn a_list_scrolling_a_row_splices_one_row_out_and_one_in() {
        let mut gpu = Gpu::new();
        let t = gpu.texture();
        let before = list(t, 0..8, 99);
        let after = list(t, 1..9, 99);
        // Row 0 leaves at 3; row 8 lands after rows 1..8, at 3 + 7 * 2.
        agree(&before, &after, &[at(3, 2, 0), at(17, 0, 2)]);
        agree(&after, &before, &[at(3, 0, 2), at(19, 2, 0)]);
    }

    #[test]
    fn a_label_that_grows_splices_its_run() {
        let mut gpu = Gpu::new();
        let t = gpu.texture();
        // Row 2's label is the sixth primitive's neighbor: 3 + 2 * 2 + 1.
        agree(&list(t, 0..8, 99), &list(t, 0..8, 2), &[at(8, 1, 1)]);
        agree(&list(t, 0..8, 2), &list(t, 0..8, 99), &[at(8, 1, 1)]);
    }

    #[test]
    fn every_leaf_kind_splices_in_and_out() {
        let mut gpu = Gpu::new();
        let t = gpu.texture();
        let leaves = kinds(t, 0.4);
        let base = list(t, 0..4, 99);
        let mut after = base.clone();
        // Every kind lands between rows 1 and 2, and again at the very end.
        after.splice(7..7, leaves.iter().cloned());
        let n = leaves.len() as u32;
        after.extend(leaves.iter().cloned());
        let end = after.len() as u32 - n;
        agree(&base, &after, &[at(7, 0, n), at(end, 0, n)]);
        agree(&after, &base, &[at(7, n, 0), at(base.len() as u32, n, 0)]);
        // At the very start too.
        let mut first = leaves.clone();
        first.extend(base.iter().cloned());
        agree(&base, &first, &[at(0, 0, n)]);
    }

    #[test]
    fn meshes_and_line_meshes_splice_in_and_out() {
        let mut gpu = Gpu::new();
        let t = gpu.texture();
        let icons = [
            disc(30.0, 30.0, 10, rgba(0.6, 1.0)),
            line(50.0, 7, rgba(0.3, 1.0)),
            disc(60.0, 30.0, 5, rgba(0.2, 0.8)),
        ];
        let n = icons.len() as u32;
        let base = list(t, 0..4, 99);
        let mut after = base.clone();
        after.splice(7..7, icons.iter().cloned());
        after.extend(icons.iter().cloned());
        let end = after.len() as u32 - n;
        agree(&base, &after, &[at(7, 0, n), at(end, 0, n)]);
        agree(&after, &base, &[at(7, n, 0), at(base.len() as u32, n, 0)]);
        // One mesh for another of other counts, between two that stay.
        let mut other = after.clone();
        other[8] = line(52.0, 11, rgba(0.9, 1.0));
        let (mut spliced, mut whole) = agree(&after, &other, &[at(8, 1, 1)]);
        assert!(spliced.present() == whole.present(), "the same pixels");
    }

    #[test]
    fn a_spliced_frame_presents_what_a_fresh_frame_draws() {
        let mut gpu = Gpu::new();
        let t = gpu.texture();
        let mut kept = Gpu::new();
        let before = list(t, 0..8, 99);
        let after = list(t, 0..8, 4);
        kept.upload(&before);
        kept.present();
        kept.present();
        assert!(kept.splice(&after, &[at(12, 1, 1)]));
        let shown = kept.present();
        let crate::damage::Region::Rects(rects) = kept.r.last_damage() else {
            panic!("a partial redraw, not {:?}", kept.r.last_damage());
        };
        // Row 4's label, the old run and the new, with their fringe.
        let area: f32 = rects.iter().map(|r| r.w * r.h).sum();
        assert!(area < 60.0 * 10.0, "{rects:?}");
        let mut fresh = Gpu::new();
        fresh.upload(&after);
        assert!(shown == fresh.present(), "pixel-identical to a fresh frame");
    }

    #[test]
    fn a_patch_after_a_splice_agrees() {
        let mut gpu = Gpu::new();
        let t = gpu.texture();
        let before = list(t, 0..8, 99);
        let after = list(t, 1..9, 99);
        let (mut spliced, mut whole) = agree(&before, &after, &[at(3, 2, 0), at(17, 0, 2)]);
        let mut recolored = after.clone();
        recolored[5] = quad(rect(4.0, 24.0, 100.0, 8.0), rgba(0.95, 1.0));
        assert!(spliced.patch(&recolored, &[5]));
        whole.upload(&recolored);
        same_scene(&spliced.r, &whole.r);
    }

    #[test]
    fn a_run_across_anything_but_leaves_is_not_a_splice() {
        let mut gpu = Gpu::new();
        let t = gpu.texture();
        let before = list(t, 0..4, 99);
        let refused = |gpu: &mut Gpu, before: &[Primitive], after: &[Primitive], s: &[Splice]| {
            gpu.upload(before);
            assert!(!gpu.splice(after, s), "{s:?} refused");
        };
        // Across the viewport's layer and transform.
        let mut after = before.clone();
        after.drain(1..3);
        refused(&mut gpu, &before, &after, &[at(1, 2, 0)]);
        // Inserting a layer.
        let mut after = before.clone();
        after.insert(5, layer(rect(0.0, 0.0, 10.0, 10.0), 1.0));
        refused(&mut gpu, &before, &after, &[at(5, 0, 1)]);
        // A length the runs do not account for, and runs out of order.
        refused(&mut gpu, &before, &before, &[at(3, 1, 0)]);
        refused(&mut gpu, &before, &before, &[at(5, 1, 1), at(3, 1, 1)]);
    }

    #[test]
    fn a_run_over_a_backdrop_capture_splices_and_one_under_or_in_it_does_not() {
        let frosted = vec![
            quad(rect(0.0, 0.0, SIZE, SIZE), rgba(0.1, 1.0)),
            quad(rect(14.0, 14.0, 30.0, 6.0), rgba(0.8, 1.0)),
            Primitive::Layer(LayerClip {
                clip: rect(10.0, 10.0, 50.0, 50.0),
                opacity: 1.0,
                blur_sigma: 0.0,
                backdrop_sigma: 6.0,
            }),
            quad(rect(20.0, 20.0, 10.0, 10.0), rgba(0.5, 1.0)),
            Primitive::LayerEnd,
            quad(rect(70.0, 4.0, 8.0, 8.0), rgba(0.3, 1.0)),
        ];
        // Over the glass: what it blurs is as it was.
        let mut over = frosted.clone();
        over.push(quad(rect(0.0, 0.0, 4.0, 4.0), rgba(0.2, 1.0)));
        presents_alike(&frosted, &over, &[at(6, 0, 1)]);
        let mut recolored = frosted.clone();
        recolored[5] = quad(rect(70.0, 4.0, 8.0, 8.0), rgba(0.9, 1.0));
        presents_alike(&frosted, &recolored, &[at(5, 1, 1)]);
        // Under it, what it blurs changes; in it, its content.
        let mut under = frosted.clone();
        under[1] = quad(rect(14.0, 14.0, 30.0, 6.0), rgba(0.2, 1.0));
        refused(&frosted, &under, &[at(1, 1, 1)]);
        let mut inside = frosted.clone();
        inside.insert(4, quad(rect(30.0, 30.0, 4.0, 4.0), rgba(0.9, 1.0)));
        refused(&frosted, &inside, &[at(4, 0, 1)]);
    }

    /// Uploads `before`, and the splice to `after` is refused, the frame as
    /// it was.
    #[track_caller]
    fn refused(before: &[Primitive], after: &[Primitive], splices: &[Splice]) {
        let mut gpu = Gpu::new();
        let mut whole = Gpu::new();
        gpu.upload(before);
        whole.upload(before);
        assert!(!gpu.splice(after, splices), "{splices:?} refused");
        same_scene(&gpu.r, &whole.r);
    }

    /// A splice drawn as a whole upload draws it, and damages less than the
    /// surface.
    #[track_caller]
    fn presents_alike(before: &[Primitive], after: &[Primitive], splices: &[Splice]) {
        let mut kept = Gpu::new();
        kept.upload(before);
        kept.present();
        kept.present();
        assert!(kept.splice(after, splices), "{splices:?} a splice");
        let shown = kept.present();
        assert!(
            matches!(kept.r.last_damage(), crate::damage::Region::Rects(_)),
            "a partial redraw, not {:?}",
            kept.r.last_damage()
        );
        let mut fresh = Gpu::new();
        fresh.upload(after);
        assert!(shown == fresh.present(), "pixel-identical to a fresh frame");
    }

    #[test]
    fn a_folded_group_splices_while_its_children_stay_apart() {
        // Two quads apart under a fade, the second `w` wide; a third child
        // apart from both in `extra`.
        let group = |w: f32, extra: bool| {
            let mut out = vec![
                quad(rect(0.0, 0.0, SIZE, SIZE), rgba(0.05, 1.0)),
                layer(rect(0.0, 0.0, 100.0, 60.0), 0.5),
                quad(rect(0.0, 0.0, 40.0, 40.0), rgba(0.2, 1.0)),
                quad(rect(50.0, 0.0, w, 40.0), rgba(0.4, 1.0)),
            ];
            if extra {
                out.push(quad(rect(0.0, 45.0, 30.0, 10.0), rgba(0.7, 1.0)));
            }
            out.push(Primitive::LayerEnd);
            out
        };
        let (_, whole) = agree(&group(30.0, false), &group(45.0, false), &[at(3, 1, 1)]);
        assert_eq!(whole.r.layers[0].drawn, LayerDrawn::Folded, "still folded");
        agree(&group(30.0, false), &group(30.0, true), &[at(4, 0, 1)]);
        agree(&group(30.0, true), &group(20.0, false), &[at(3, 2, 1)]);
        presents_alike(&group(30.0, false), &group(45.0, true), &[at(3, 1, 2)]);
        // Grown over its neighbor, the second needs the group drawn apart.
        let mut over = group(30.0, false);
        over[3] = quad(rect(30.0, 0.0, 30.0, 40.0), rgba(0.4, 1.0));
        refused(&group(30.0, false), &over, &[at(3, 1, 1)]);
    }

    #[test]
    fn an_offscreen_layer_splices_while_its_region_holds() {
        let mut gpu = Gpu::new();
        let t = gpu.texture();
        // Two quads overlapping under a fade, in a clip wider than they are,
        // the second `w` wide, and a label of `glyphs` glyphs over them.
        let group = |w: f32, glyphs: usize, blur: f32| {
            vec![
                quad(rect(0.0, 0.0, SIZE, SIZE), rgba(0.05, 1.0)),
                Primitive::Layer(LayerClip {
                    clip: rect(0.0, 0.0, 100.0, 40.0),
                    opacity: 0.5,
                    blur_sigma: blur,
                    backdrop_sigma: 0.0,
                }),
                quad(rect(0.0, 0.0, 60.0, 40.0), rgba(0.2, 1.0)),
                quad(rect(20.0, 0.0, w, 40.0), rgba(0.4, 1.0)),
                text(t, 4.0, 10.0, glyphs),
                Primitive::LayerEnd,
            ]
        };
        let (_, whole) = agree(&group(40.0, 3, 0.0), &group(30.0, 3, 0.0), &[at(3, 1, 1)]);
        assert_eq!(whole.r.offscreen_passes.len(), 1, "drawn apart");
        agree(&group(40.0, 3, 0.0), &group(40.0, 6, 0.0), &[at(4, 1, 1)]);
        agree(&group(40.0, 3, 0.0), &group(30.0, 5, 0.0), &[at(3, 2, 2)]);
        presents_alike(&group(40.0, 3, 0.0), &group(30.0, 6, 0.0), &[at(3, 2, 2)]);
        // A label landing and leaving.
        let mut bare = group(40.0, 3, 0.0);
        bare.remove(4);
        agree(&group(40.0, 3, 0.0), &bare, &[at(4, 1, 0)]);
        agree(&bare, &group(40.0, 3, 0.0), &[at(4, 0, 1)]);
        // Past where the content reached, the target would be sized again.
        refused(&group(40.0, 3, 0.0), &group(60.0, 3, 0.0), &[at(3, 1, 1)]);
        refused(&group(40.0, 3, 0.0), &group(40.0, 20, 0.0), &[at(4, 1, 1)]);
        // Short of it, the region holds what it reaches, and more.
        presents_alike(&group(40.0, 20, 0.0), &group(40.0, 3, 0.0), &[at(4, 1, 1)]);
        // Past the clip it is cut to, it is not.
        let mut wide = group(40.0, 3, 0.0);
        wide[2] = quad(rect(0.0, 0.0, 100.0, 40.0), rgba(0.2, 1.0));
        let mut wider = wide.clone();
        wider[2] = quad(rect(0.0, 0.0, 140.0, 40.0), rgba(0.2, 1.0));
        agree(&wide, &wider, &[at(2, 1, 1)]);
        // Blurred, the content spreads past where it lies.
        refused(&group(40.0, 3, 4.0), &group(30.0, 3, 4.0), &[at(3, 1, 1)]);
    }

    #[test]
    fn a_rounded_clip_splices_while_its_children_keep_to_it() {
        // A card filling a rounded clip, and a chip `inner` on it or over its
        // corner.
        let card = |chip: Rect| {
            vec![
                quad(rect(0.0, 0.0, SIZE, SIZE), rgba(0.05, 1.0)),
                layer(rect(0.0, 0.0, 100.0, 60.0), 1.0),
                Primitive::ClipCorners(crate::primitive::Corners::uniform(12.0)),
                quad(rect(0.0, 0.0, 100.0, 60.0), rgba(0.3, 1.0)),
                quad(chip, rgba(0.8, 1.0)),
                Primitive::LayerEnd,
            ]
        };
        let (inside, moved) = (rect(20.0, 20.0, 10.0, 10.0), rect(40.0, 24.0, 20.0, 10.0));
        presents_alike(&card(inside), &card(moved), &[at(4, 1, 1)]);
        // Over a corner it reaches past the arc the card does: the clip
        // needs a pass of its own.
        let corner = card(rect(0.0, 0.0, 30.0, 30.0));
        let passes = |stream: &[Primitive]| {
            let mut gpu = Gpu::new();
            gpu.upload(stream);
            gpu.r.offscreen_passes.len()
        };
        assert_eq!((passes(&card(inside)), passes(&corner)), (0, 1));
        refused(&card(inside), &corner, &[at(4, 1, 1)]);
        // Moved there in place, too.
        let mut gpu = Gpu::new();
        gpu.upload(&card(inside));
        assert!(gpu.patch(&card(moved), &[4]), "a patch");
        assert!(!gpu.patch(&corner, &[4]), "refused");
    }

    /// A row of the randomized list: a quad and a label of `glyphs` glyphs,
    /// or, with no label, `glyphs` quads in a run; an icon row is a quad, a
    /// disc mesh of `glyphs` sides and a line; a path row a polygon of
    /// `glyphs` corners and a stroked triangle.
    #[derive(Debug, Clone, Copy)]
    struct Row {
        glyphs: usize,
        label: bool,
        icon: bool,
        path: bool,
        tint: f32,
        y: f32,
    }

    fn row_prims(t: viso_gpu::TextureId, r: Row) -> Vec<Primitive> {
        let y = r.y;
        if r.path {
            let n = 3 + r.glyphs % 5;
            let corners: Vec<(f32, f32)> = (0..n)
                .map(|i| {
                    let x = 4.0 + (i * 7 % 13) as f32;
                    (x + i as f32 * 3.0, y + (i % 3) as f32 * 2.0)
                })
                .collect();
            vec![
                polygon(&corners, rgba(r.tint, 1.0), None),
                polygon(
                    &[(60.0, y), (70.0, y), (64.0, y + 5.0)],
                    rgba(r.tint, 0.8),
                    Some(rgba(0.9, 1.0)),
                ),
            ]
        } else if r.icon {
            vec![
                quad(rect(4.0, y, 100.0, 3.0), rgba(r.tint, 1.0)),
                disc(12.0, y + 1.0, 3 + r.glyphs as u32 % 9, rgba(r.tint, 0.9)),
                line(y + 2.0, 2 + r.glyphs as u32 % 5, rgba(r.tint, 1.0)),
            ]
        } else if r.label {
            vec![
                quad(rect(4.0, y, 100.0, 3.0), rgba(r.tint, 1.0)),
                text(t, 8.0, y, r.glyphs),
            ]
        } else {
            (0..r.glyphs)
                .map(|i| quad(rect(i as f32 * 0.25, y, 0.2, 2.0), rgba(r.tint, 1.0)))
                .collect()
        }
    }

    /// What the randomized list's groups hold: the later group's first quad's
    /// tint and its children between its quads, and how wide the folded
    /// group's second quad is.
    #[derive(Debug, Clone, Copy)]
    struct Groups {
        tint: f32,
        inner: usize,
        wide: f32,
    }

    /// The randomized list's stream, and where each row starts in it.
    fn rows_stream(t: viso_gpu::TextureId, rows: &[Row], g: Groups) -> (Vec<Primitive>, Vec<u32>) {
        let mut out = vec![quad(rect(0.0, 0.0, SIZE, SIZE), rgba(0.05, 1.0))];
        out.extend([
            layer(rect(10.0, 100.0, 60.0, 20.0), 0.5),
            quad(rect(10.0, 100.0, 15.0, 20.0), rgba(0.3, 1.0)),
            quad(rect(30.0, 100.0, g.wide, 20.0), rgba(0.6, 1.0)),
            Primitive::LayerEnd,
        ]);
        out.extend([
            layer(rect(0.0, 0.0, SIZE, 100.0), 1.0),
            Primitive::Transform(TransformSlot(0)),
        ]);
        let mut starts = Vec::new();
        for r in rows {
            starts.push(out.len() as u32);
            out.extend(row_prims(t, *r));
        }
        starts.push(out.len() as u32);
        out.extend([
            Primitive::TransformEnd,
            Primitive::LayerEnd,
            quad(rect(0.0, 110.0, SIZE, 10.0), rgba(0.3, 1.0)),
        ]);
        out.extend(group(t, g.tint, g.inner));
        (out, starts)
    }

    /// A translucent group of two overlapping quads, drawn through an
    /// offscreen pass, the first tinted `tint`, with `inner` small quads and
    /// labels between them.
    fn group(t: viso_gpu::TextureId, tint: f32, inner: usize) -> Vec<Primitive> {
        let mut out = vec![
            layer(rect(10.0, 100.0, 60.0, 20.0), 0.5),
            quad(rect(10.0, 100.0, 40.0, 20.0), rgba(tint, 1.0)),
        ];
        for i in 0..inner {
            let x = 32.0 + i as f32 * 6.0;
            out.push(match i % 2 {
                0 => quad(rect(x, 104.0, 4.0, 4.0), rgba(0.1 * i as f32, 1.0)),
                _ => text(t, x, 108.0, i),
            });
        }
        out.extend([
            quad(rect(30.0, 100.0, 40.0, 20.0), rgba(0.6, 1.0)),
            Primitive::LayerEnd,
        ]);
        out
    }

    #[test]
    fn every_splice_lowers_into_what_a_whole_upload_draws() {
        let mut lcg = 0x2545_f491_4f6c_dd1du64;
        let mut below = |n: u32| {
            lcg = lcg
                .wrapping_mul(6364136223846793005)
                .wrapping_add(1442695040888963407);
            ((lcg >> 33) % u64::from(n.max(1))) as u32
        };
        let (mut cut, mut lost, mut compacted, mut partial) = (false, false, false, false);
        for seed in 0..6 {
            let mut spliced = Gpu::tessellating(false);
            let t = spliced.texture();
            let mut whole = Gpu::tessellating(false);
            whole.texture();
            let row = |below: &mut dyn FnMut(u32) -> u32| {
                let icon = below(5) == 0;
                let path = below(6) == 0;
                let label = below(4) != 0;
                Row {
                    icon,
                    path,
                    glyphs: if label {
                        1 + below(8) as usize
                    } else {
                        1 + below(400) as usize
                    },
                    label,
                    tint: below(10) as f32 / 10.0,
                    y: below(90) as f32,
                }
            };
            let mut rows: Vec<Row> = (0..12 + seed).map(|_| row(&mut below)).collect();
            let mut g = Groups {
                tint: 0.4,
                inner: 2,
                wide: 20.0,
            };
            let (stream, _) = rows_stream(t, &rows, g);
            spliced.upload(&stream);
            whole.upload(&stream);
            for frame in 0..150 {
                // Each old row is kept, rewritten or removed; rows land
                // before some.
                let mut next = Vec::new();
                let mut splices: Vec<Splice> = Vec::new();
                let (_, starts) = rows_stream(t, &rows, g);
                let mut at = 7u32;
                // The folded group's second quad, wider or narrower.
                if below(5) == 0 {
                    g.wide = 5.0 + below(35) as f32;
                    splices.push(Splice {
                        at: 3,
                        removed: 1,
                        inserted: 1,
                    });
                }
                let edit =
                    |splices: &mut Vec<Splice>, at: u32, removed: u32, inserted: u32| match splices
                        .last_mut()
                    {
                        Some(s) if s.at + s.inserted == at => {
                            s.removed += removed;
                            s.inserted += inserted;
                        }
                        _ => splices.push(Splice {
                            at,
                            removed,
                            inserted,
                        }),
                    };
                for (i, r) in rows.iter().enumerate() {
                    let old = starts[i + 1] - starts[i];
                    if below(16) == 0 {
                        let n = row(&mut below);
                        let len = row_prims(t, n).len() as u32;
                        edit(&mut splices, at, 0, len);
                        next.push(n);
                        at += len;
                    }
                    match below(12) {
                        0 => edit(&mut splices, at, old, 0),
                        1 | 2 => {
                            let mut n = *r;
                            if n.label || n.icon || n.path {
                                n.glyphs = 1 + below(8) as usize;
                            } else {
                                n = row(&mut below);
                            }
                            let len = row_prims(t, n).len() as u32;
                            edit(&mut splices, at, old, len);
                            next.push(n);
                            at += len;
                        }
                        _ => {
                            next.push(*r);
                            at += old;
                        }
                    }
                }
                rows = next;
                // The later group's children, some landing or leaving.
                if below(4) == 0 {
                    let inner = below(5) as usize;
                    let (stream, _) = rows_stream(t, &rows, Groups { inner, ..g });
                    splices.push(Splice {
                        at: stream.len() as u32 - 2 - inner as u32,
                        removed: g.inner as u32,
                        inserted: inner as u32,
                    });
                    g.inner = inner;
                }
                let (stream, _) = rows_stream(t, &rows, g);
                let holes = spliced.r.holes;
                assert!(
                    spliced.splice(&stream, &splices),
                    "seed {seed} frame {frame}"
                );
                whole.upload(&stream);
                same_scene(&spliced.r, &whole.r);
                if below(3) == 0 {
                    // The later group's first quad, recolored in its pass.
                    g.tint = below(10) as f32 / 10.0;
                    let (tinted, _) = rows_stream(t, &rows, g);
                    let at = tinted.len() as u32 - 3 - g.inner as u32;
                    assert!(spliced.patch(&tinted, &[at]));
                    whole.upload(&tinted);
                    same_state_but_stamps(&spliced.r, &whole.r);
                }
                spliced.r.present.check_placed(&spliced.r.transforms);
                // Splices stage their damage until a frame is presented.
                if below(4) == 0 {
                    assert!(
                        spliced.present() == whole.present(),
                        "seed {seed} frame {frame}: the pixels a whole upload shows"
                    );
                    partial |= matches!(spliced.r.last_damage(), crate::damage::Region::Rects(_));
                }
                cut |= spliced.r.holes > holes && spliced.r.fragments > 0;
                lost |= spliced.r.segments.len() > whole.r.segments.len();
                compacted |= holes > 0 && spliced.r.holes == 0;
            }
        }
        assert!(
            cut && lost && compacted && partial,
            "cut {cut}, lost {lost}, compacted {compacted}, partial {partial}"
        );
    }

    #[test]
    fn a_refused_splice_changes_nothing() {
        let mut gpu = Gpu::new();
        let t = gpu.texture();
        let before = list(t, 0..4, 99);
        let mut after = before.clone();
        after.drain(1..3);
        for mapped in [false, true] {
            let mut refused = if mapped { Gpu::mapped() } else { Gpu::new() };
            let mut whole = Gpu::new();
            refused.upload(&before);
            whole.upload(&before);
            assert!(!refused.splice(&after, &[at(1, 2, 0)]));
            same_scene(&refused.r, &whole.r);
        }
    }

    /// Frame after frame lowered in place, each presented, through the
    /// buffers of the ring in turn: each must draw what a renderer that
    /// uploads the frame whole draws, whatever the frames before it changed.
    #[test]
    fn frames_lowered_in_place_present_what_fresh_frames_draw() {
        let mut gpu = Gpu::new();
        let t = gpu.texture();
        let mut kept = Gpu::mapped();
        let mut shown = list(t, 0..8, 99);
        kept.upload(&shown);
        assert!(maps(&kept.r), "the quads lower in place");
        let fresh = |scene: &[Primitive]| {
            let mut fresh = Gpu::new();
            fresh.upload(scene);
            (fresh.present(), fresh)
        };
        let check = |kept: &mut Gpu, scene: &[Primitive]| {
            let pixels = kept.present();
            let (expected, whole) = fresh(scene);
            same_scene(&kept.r, &whole.r);
            assert!(pixels == expected, "pixel-identical to a fresh frame");
        };
        check(&mut kept, &shown);
        for step in 0..12 {
            // The scroll and the label start from a list of eight short rows.
            let rows = list(t, step..step + 8, 99);
            if step % 4 != 1 && shown != rows {
                kept.upload(&rows);
                check(&mut kept, &rows);
                shown = rows;
            }
            let next = match step % 4 {
                // A scroll: the top row out, a new one in.
                0 => {
                    let next = list(t, step + 1..step + 9, 99);
                    assert!(kept.splice(&next, &[at(3, 2, 0), at(17, 0, 2)]));
                    next
                }
                // One row's quad recolored in place.
                1 => {
                    let mut next = shown.clone();
                    let Primitive::Quad(q) = &mut next[9] else {
                        panic!("row 3's quad");
                    };
                    q.color = rgba(0.07 * step as f32, 1.0);
                    assert!(kept.patch(&next, &[9]));
                    kept.r.refresh_keys();
                    next
                }
                // Row 2's label growing.
                2 => {
                    let next = list(t, step..step + 8, step + 2);
                    assert!(kept.splice(&next, &[at(8, 1, 1)]));
                    next
                }
                // Everything again, whole.
                _ => {
                    let next = list(t, step..step + 6, 99);
                    kept.upload(&next);
                    next
                }
            };
            check(&mut kept, &next);
            shown = next;
        }
        assert!(maps(&kept.r), "still in place");
    }
}
