//! Damage-driven present: what a frame redraws, and how it is shown.
//!
//! After an upload the renderer lists what its surface pass draws
//! ([`SurfaceDraw`]): one entry per paint-order slot landing on the surface,
//! keyed by its retained entry, the context it was lowered under, and what it
//! samples — the content of its offscreen pass, the content under its backdrop
//! capture, the clock a program reads. At submit each entry is placed where it
//! draws now (its root's shift, its moving clips) and the list is diffed
//! against the one last presented ([`crate::damage`]).
//!
//! - No damage: the frame is not begun, encoded or presented.
//! - Damage, and a drawable that holds an earlier frame
//!   ([`GpuBackend::frame_age`]): the surface pass keeps the drawable's pixels,
//!   clears the damaged rects and redraws only inside them — every surface draw
//!   scissored to each rect in turn — over the union of the damage of the
//!   frames the drawable missed.
//! - Otherwise (a drawable of unknown contents, damage over most of the
//!   surface, a new size or clear color): the frame is redrawn whole.
//!
//! A drawable that never keeps a frame (`Caps::keeps_frames` false) is
//! stood in for by a working target the renderer keeps: a frame damaged in
//! part redraws what changed there and its last pass copies it into the
//! drawable; a frame damaged whole draws straight into the drawable, the
//! copy saved, and the working target holds nothing presented until a frame
//! damaged in part redraws it whole.
//!
//! Either way the present names the damage
//! ([`GpuBackend::present_with_damage`]), so a compositor that can update part
//! of the screen updates only that.

use viso_gpu::backend::{DrawCommand, Geometry};
use viso_gpu::{BufferDesc, BufferId, BufferUsage, Frame, GpuBackend, TextureId};
use viso_math::Affine2;

use super::{
    ANALYTIC_CAPSULE_STRIDE, ANALYTIC_ELLIPSE_STRIDE, ANALYTIC_RRECT_STRIDE, BackdropCapture,
    GLYPH_STRIDE, IMAGE_STRIDE, MaterialRecord, OffscreenPass, PassTarget, QUAD_STRIDE, Renderer,
    SHADOW_STRIDE, Segment, SegmentKind, clip_to_scissor, view_uniforms,
};
use crate::damage::{Drawn, History, Key, MAX_RECTS, Merger, Region, diff};
use crate::mask_pages::MaskPages;
use crate::primitive::{GlyphInstance, ImageInstance, QuadInstance, Rect, ShadowInstance};
use crate::program::ProgramTable;
use crate::scene::key::pod_bytes;
use crate::scene::store::StoreRef;
use crate::scene::{PaintEntry, Scene};
use crate::transform::{NO_SLOT, Space, Transforms};

/// How far damage reaches past the bounds that caused it: the antialiased
/// fringe every built-in shades just outside a shape's edge.
const FRINGE: f32 = 1.0;

/// The fewest instances a surface draw holds before a partial redraw cuts it
/// to the run of them a damaged rect reaches: below it the scan saves less
/// than it costs.
const CULL_MIN: u32 = 64;

/// The fewest instances a surface draw holds before a whole frame, too, cuts
/// it to the run of them the surface shows: a scatter of a hundred thousand
/// points zoomed in, a map's markers. Measured on Metal (M4, 2560×1600), a
/// retained batch of 3 pt quads 1% of them on screen: 100 000 cost 1.07 ms
/// of GPU a frame against 0.26 ms for the thousand shown.
const VIEW_CULL_MIN: u32 = 4096;

/// How many shaded pixels one instance a frame draws counts as when a frame
/// is weighed for the kept frame ([`Renderer::kept_frame_pays`]): its
/// vertices and their binning. Measured on Metal (M4): 32 000 instances cost
/// a frame about what 3.3 surfaces of 2560×1600 pixels shaded do.
const INSTANCE_PIXELS: f32 = 64.0;

/// A surface draw a partial redraw can cut to the run of its instances that
/// reach a damaged rect, so the vertices of the rest are never shaded.
#[derive(Debug, Clone, Copy)]
pub(super) struct Cull {
    family: CullFamily,
    /// The draw's first instance in its family's array, and how many.
    start: u32,
    count: u32,
    /// From the surface to where the instances are painted: the inverse of
    /// the draw's place, `None` where it is unmoved.
    unplace: Option<Affine2>,
}

/// Instances one box of [`CullBoxes`] covers.
const BLOCK: usize = 64;

/// Each cullable family's instance array boxed [`BLOCK`] instances at a
/// time, so a partial redraw finds the run of a draw's instances that reach
/// a damaged rect from the boxes, reading only the instances of the boxes
/// at the run's ends. A box is made when a partial redraw first needs it,
/// and forgotten when a frame lowers any of its instances again.
#[derive(Debug, Default)]
pub(super) struct CullBoxes {
    boxes: [Vec<Option<Rect>>; CullFamily::COUNT],
}

impl CullBoxes {
    /// A frame lowered every family whole.
    pub(super) fn forget_all(&mut self) {
        for b in &mut self.boxes {
            b.clear();
        }
    }

    /// A frame lowered `len` instances of `family` from `start` again.
    pub(super) fn forget(&mut self, family: CullFamily, start: usize, len: usize) {
        let b = &mut self.boxes[family as usize];
        let (first, end) = (start / BLOCK, (start + len).div_ceil(BLOCK));
        for slot in b.iter_mut().take(end).skip(first) {
            *slot = None;
        }
    }

    /// A frame lowered `family`'s instances from `at` on again.
    pub(super) fn forget_from(&mut self, family: CullFamily, at: usize) {
        self.boxes[family as usize].truncate(at / BLOCK);
    }
}

/// The instance arrays whose instances say where they draw.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum CullFamily {
    Quad,
    RRect,
    Ellipse,
    Capsule,
    Shadow,
    Image,
    Glyph,
}

impl CullFamily {
    const COUNT: usize = 7;

    fn of(kind: SegmentKind) -> Option<CullFamily> {
        Some(match kind {
            SegmentKind::Quad => CullFamily::Quad,
            SegmentKind::AnalyticRRect => CullFamily::RRect,
            SegmentKind::AnalyticEllipse => CullFamily::Ellipse,
            SegmentKind::AnalyticCapsule => CullFamily::Capsule,
            SegmentKind::AnalyticShadow => CullFamily::Shadow,
            SegmentKind::Image { .. } => CullFamily::Image,
            SegmentKind::GlyphRun { .. }
            | SegmentKind::MtsdfRun { .. }
            | SegmentKind::CurveRun { .. } => CullFamily::Glyph,
            _ => return None,
        })
    }

    fn stride(self) -> usize {
        match self {
            CullFamily::Quad => QUAD_STRIDE,
            CullFamily::RRect => ANALYTIC_RRECT_STRIDE,
            CullFamily::Ellipse => ANALYTIC_ELLIPSE_STRIDE,
            CullFamily::Capsule => ANALYTIC_CAPSULE_STRIDE,
            CullFamily::Shadow => SHADOW_STRIDE,
            CullFamily::Image => IMAGE_STRIDE,
            CullFamily::Glyph => GLYPH_STRIDE,
        }
    }
}

/// The run of `items[range]` that reaches `area`, from the first whose box
/// meets it to the last, as its start and length in `items`: found from
/// `boxes`, the box of each [`BLOCK`] of `items` (`None` where unmade),
/// reading the items of only the blocks that meet `area`.
fn run_of<T>(
    items: &[T],
    range: core::ops::Range<usize>,
    boxes: &[Option<Rect>],
    area: Rect,
    bounds: impl Fn(&T) -> Rect,
) -> Option<(usize, usize)> {
    let items = items.get(..range.end)?;
    let hit = |t: &T| bounds(t).intersects(area);
    let blocks = range.start / BLOCK..range.end.div_ceil(BLOCK);
    let meets = |b: usize| {
        boxes
            .get(b)
            .copied()
            .flatten()
            .is_none_or(|r| r.intersects(area))
    };
    let span = |b: usize| (b * BLOCK).max(range.start)..((b + 1) * BLOCK).min(range.end);
    let first = blocks
        .clone()
        .filter(|&b| meets(b))
        .find_map(|b| span(b).find(|&i| hit(&items[i])))?;
    let last = blocks
        .rev()
        .filter(|&b| meets(b))
        .find_map(|b| span(b).rev().find(|&i| hit(&items[i])))?;
    Some((first, last + 1 - first))
}

/// Whether surface entry `entry`, paint-order slot `i` of `scene`, draws
/// into a backdrop capture of `roi` with its root placed as `transforms` has
/// it now: what it covers (its paint bounds, else its retained extent and
/// how far it reaches past it) meets the region, or it knows neither.
pub(super) fn reaches_capture(
    scene: &Scene,
    transforms: &Transforms,
    entry: &PaintEntry,
    i: usize,
    roi: Rect,
) -> bool {
    let bounds = entry.bounds.paint;
    let covers = match scene.key(i).1 {
        _ if bounds.has_area() => bounds,
        Some(extent) => extent.inflate(scene.reach(i)),
        None => return true,
    };
    let place = transforms.place(entry.context.space.slot);
    let covers = match place.is_identity() {
        true => covers,
        false => covers.transform_bounds(&place),
    };
    covers.intersects(roi)
}

/// Whether surface entry `entry` may draw into a capture of `roi` before
/// the next upload: it [`reaches_capture`] now, or moves with a root that
/// may carry it under.
pub(super) fn may_reach_capture(
    scene: &Scene,
    transforms: &Transforms,
    entry: &PaintEntry,
    i: usize,
    roi: Rect,
) -> bool {
    entry.context.space.slot != NO_SLOT || reaches_capture(scene, transforms, entry, i, roi)
}

/// The box of `items[block]`'s instances, by `bounds`.
fn box_of<T>(items: &[T], block: usize, bounds: impl Fn(&T) -> Rect) -> Option<Rect> {
    let span = block * BLOCK..((block + 1) * BLOCK).min(items.len());
    items.get(span)?.iter().map(bounds).reduce(Rect::union)
}

fn boxed(pos: [f32; 2], size: [f32; 2]) -> Rect {
    Rect::new(pos[0], pos[1], size[0], size[1])
}

fn quad_box(q: &QuadInstance) -> Rect {
    boxed(q.rect_pos, q.rect_size)
}

/// Where a shadow draws: cast past its rect by its offset, its spread and
/// its blur's three deviations; an inner one stays inside it.
fn shadow_box(s: &ShadowInstance) -> Rect {
    let rect = boxed(s.rect_pos, s.rect_size);
    let cast = Rect::new(rect.x + s.offset[0], rect.y + s.offset[1], rect.w, rect.h);
    rect.union(cast).inflate(3.0 * s.sigma + s.spread.abs())
}

/// What one surface-pass entry of the last upload draws, before its root
/// moves.
#[derive(Debug, Clone, Copy)]
pub(super) struct SurfaceDraw {
    key: u64,
    /// The pixels it can touch, as painted.
    paint: Rect,
    /// Its clip as painted.
    clip: Option<Rect>,
    space: Space,
    /// How far its vertices extrude past `paint` in screen points, wherever
    /// its root goes.
    reach: f32,
}

/// A texture the renderer rewrites in place, which the entries sampling it
/// cannot see in their own bytes: a slot can be refilled with new content at
/// the same place.
#[derive(Debug, Clone, Copy)]
pub(super) enum Atlas {
    GradientLut,
    MaskPage,
}

/// Counters of damage-driven present.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct DamageStats {
    /// Submits with nothing to redraw, so never begun.
    pub skipped_frames: u64,
    /// Frames redrawn in part.
    pub partial_frames: u64,
    /// Frames redrawn whole: damage over most of the surface, a drawable of
    /// unknown contents, a new size or clear color.
    pub full_frame_fallbacks: u64,
    /// Pixels the last submitted frame redrew.
    pub damage_px: u64,
    /// Rects the last submitted frame redrew; `0` for a whole frame.
    pub damage_rects: u32,
    /// Backdrop captures encoded from the texture they were last drawn
    /// into, what lies behind them unchanged: neither drawn nor blurred.
    pub captures_kept: u64,
    /// Offscreen layers encoded from the target they were last drawn into,
    /// their content unchanged: neither drawn, blurred nor filtered.
    pub layers_kept: u64,
}

/// What a presenter keys a frame by, for comparing two: entry keys and
/// surface draws, draws' keys and paint rects, passes' content, first entries
/// and composites.
#[cfg(test)]
pub(super) type Snapshot = (Vec<u64>, Vec<u32>, Vec<(u64, Rect)>, [Vec<u64>; 3]);

/// The damage state between uploads and presents.
#[derive(Debug)]
pub(super) struct Presenter {
    /// The boxes a partial redraw cuts draws to their instances by.
    pub(super) cull_boxes: CullBoxes,
    draws: Vec<SurfaceDraw>,
    /// Each paint-order entry's surface draw, or [`NONE`] for one drawn into
    /// an offscreen pass.
    draw_of: Vec<u32>,
    /// Each offscreen pass's content: the sum of its entries' keys, each mixed
    /// with its place in the pass, so one entry's change updates it in place
    /// and entries moving together leave it be.
    pass_sums: Vec<u64>,
    /// Each offscreen pass's first entry, which places in it count from.
    pass_firsts: Vec<u32>,
    /// Each offscreen pass's composite entry.
    composite_of: Vec<u32>,
    /// Each backdrop capture's content key, once a composite reads it.
    capture_keys: Vec<Option<u64>>,
    /// Every paint-order entry's key, this upload.
    keys: Vec<u64>,
    /// What this frame draws, where it draws it now.
    drawn: Vec<Drawn>,
    /// What the last presented frame drew.
    presented: Vec<Drawn>,
    /// Each surface draw's entry in `presented`, or [`NONE`] where it drew
    /// nothing; valid while `placed` is.
    drawn_of: Vec<u32>,
    /// The transform epoch `presented` was placed at from this upload's
    /// draws, or `None` once either changed.
    placed: Option<u64>,
    /// New keys of `presented` entries a patch rewrote since it was shown.
    restaged: Vec<(u32, u64)>,
    /// What splices changed since the last presented frame: the rects their
    /// removed draws covered and their inserted ones cover. `presented`
    /// already lists the inserted ones in place of the removed.
    staged: Vec<Rect>,
    /// The inserted draws a splice places, and each one's entry in
    /// `presented`, reused.
    placing: Vec<Drawn>,
    placed_of: Vec<u32>,
    history: History,
    /// The next frame is redrawn whole.
    full: bool,
    /// The viewport and clear color the last frame was presented with.
    viewport: [f32; 2],
    clear: [f32; 4],
    /// What the last submit redrew.
    region: Region,
    partial: bool,
    clear_buffer: Option<BufferId>,
    pub(super) stats: DamageStats,
    /// How many times each [`Atlas`] was written: part of the key of every
    /// entry sampling it, so a write damages them.
    atlas_writes: [u64; 2],
    /// How many times each texture of the caller's was written where it lies
    /// ([`Renderer::texture_rewritten`]), the same way.
    texture_writes: Vec<(TextureId, u64)>,
}

impl Default for Presenter {
    fn default() -> Presenter {
        Presenter {
            cull_boxes: CullBoxes::default(),
            draws: Vec::new(),
            draw_of: Vec::new(),
            pass_sums: Vec::new(),
            pass_firsts: Vec::new(),
            composite_of: Vec::new(),
            capture_keys: Vec::new(),
            keys: Vec::new(),
            drawn: Vec::new(),
            presented: Vec::new(),
            drawn_of: Vec::new(),
            placed: None,
            restaged: Vec::new(),
            staged: Vec::new(),
            placing: Vec::new(),
            placed_of: Vec::new(),
            history: History::default(),
            full: true,
            viewport: [0.0, 0.0],
            clear: [0.0; 4],
            region: Region::Empty,
            partial: true,
            clear_buffer: None,
            stats: DamageStats::default(),
            atlas_writes: [0; 2],
            texture_writes: Vec::new(),
        }
    }
}

impl Presenter {
    /// Stage a splice that replaced the `removed` surface draws from `first`
    /// with the `added` ones now there against the last presented frame:
    /// what the removed covered and the inserted cover is damage, and the
    /// inserted take the removed's place in `presented`.
    fn stage(&mut self, transforms: &Transforms, first: usize, removed: usize, added: usize) {
        let surface = Rect::new(0.0, 0.0, self.viewport[0], self.viewport[1]);
        let at = self.drawn_of[first..]
            .iter()
            .copied()
            .find(|&d| d != NONE)
            .map_or(self.presented.len(), |d| d as usize);
        let mut gone = 0;
        for &d in &self.drawn_of[first..first + removed] {
            if d != NONE {
                self.staged.push(self.presented[d as usize].rect);
                gone += 1;
            }
        }
        self.placing.clear();
        self.placed_of.clear();
        for d in &self.draws[first..first + added] {
            match place_draw(transforms, d, surface) {
                Some(drawn) => {
                    self.staged.push(drawn.rect);
                    self.placed_of.push((at + self.placing.len()) as u32);
                    self.placing.push(drawn);
                }
                None => self.placed_of.push(NONE),
            }
        }
        let delta = self.placing.len() as i64 - gone as i64;
        self.presented
            .splice(at..at + gone, self.placing.iter().copied());
        self.drawn_of
            .splice(first..first + removed, self.placed_of.iter().copied());
        if delta != 0 {
            for d in &mut self.drawn_of[first + added..] {
                if *d != NONE {
                    *d = (i64::from(*d) + delta) as u32;
                }
            }
        }
        let (at, end) = (at as u32, (at + gone) as u32);
        self.restaged.retain_mut(|(i, _)| {
            if *i >= end {
                *i = (i64::from(*i) + delta) as u32;
                true
            } else {
                *i < at
            }
        });
        if self.staged.len() > STAGED {
            self.staged.clear();
            self.full = true;
        }
    }

    /// Stage surface draw `d`, rewritten over a new box, against the last
    /// presented frame: the rect it was shown at and the one it draws now
    /// are damage, and it takes its new place in `presented`. A draw that
    /// comes into view or leaves it moves the shown list, so the next frame
    /// places every draw again.
    fn moved(&mut self, transforms: &Transforms, d: usize) {
        if self.placed.is_none() || self.full {
            return;
        }
        let surface = Rect::new(0.0, 0.0, self.viewport[0], self.viewport[1]);
        match (
            self.drawn_of[d],
            place_draw(transforms, &self.draws[d], surface),
        ) {
            (NONE, None) => {}
            (at, Some(drawn)) if at != NONE => {
                let shown = &mut self.presented[at as usize];
                self.staged.push(shown.rect);
                self.staged.push(drawn.rect);
                *shown = drawn;
            }
            _ => {
                self.placed = None;
                self.restaged.clear();
            }
        }
        if self.staged.len() > STAGED {
            self.staged.clear();
            self.full = true;
        }
    }

    /// Requires the last presented frame, while placed, to list exactly
    /// where each surface draw draws now, `drawn_of` leading to it.
    #[cfg(test)]
    #[track_caller]
    pub(super) fn check_placed(&self, transforms: &Transforms) {
        if self.placed.is_none() {
            return;
        }
        let surface = Rect::new(0.0, 0.0, self.viewport[0], self.viewport[1]);
        let mut placed = Vec::new();
        assert_eq!(self.drawn_of.len(), self.draws.len());
        for (d, &at) in self.draws.iter().zip(&self.drawn_of) {
            match place_draw(transforms, d, surface) {
                Some(drawn) => {
                    assert_eq!(at as usize, placed.len(), "where the draw was shown");
                    placed.push(drawn);
                }
                None => assert_eq!(at, NONE),
            }
        }
        let keyed = |v: &[Drawn]| v.iter().map(|d| d.rect).collect::<Vec<_>>();
        assert_eq!(keyed(&self.presented), keyed(&placed), "the shown rects");
    }

    /// Texture `texture` is gone: its writes are no longer counted.
    pub(super) fn forget_texture(&mut self, texture: TextureId) {
        self.texture_writes.retain(|(t, _)| *t != texture);
    }

    pub(super) fn atlas_written(&mut self, atlas: Atlas) {
        self.atlas_writes[atlas as usize] += 1;
    }

    /// Every entry's key and surface draw, every surface draw's key and
    /// paint rect, and each offscreen pass's content, first entry and
    /// composite.
    #[cfg(test)]
    pub(super) fn snapshot(&self) -> Snapshot {
        let draws = self.draws.iter().map(|d| (d.key, d.paint)).collect();
        let wide = |v: &[u32]| v.iter().map(|&x| u64::from(x)).collect();
        let passes = [
            self.pass_sums.clone(),
            wide(&self.pass_firsts),
            wide(&self.composite_of),
        ];
        (self.keys.clone(), self.draw_of.clone(), draws, passes)
    }
}

/// No entry.
const NONE: u32 = u32::MAX;

/// An image shown plainly and on top ([`Renderer::topmost_image`]).
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct TopImage {
    /// The part of its texture that shows, in normalized coordinates.
    pub uv: Rect,
    /// Where that part shows on the surface, in points.
    pub rect: Rect,
}

/// How many rects splices stage before the next frame is redrawn whole.
const STAGED: usize = 256;

/// The most re-keyed draws held for the next present before it redraws
/// whole instead.
const RESTAGED: usize = 4096;

/// Where surface draw `d` draws now, within `surface`, or `None` where it
/// draws nothing.
fn place_draw(transforms: &Transforms, d: &SurfaceDraw, surface: Rect) -> Option<Drawn> {
    let place = transforms.place(d.space.slot);
    let mut rect = if place.is_identity() {
        d.paint
    } else {
        d.paint.transform_bounds(&place)
    };
    if d.reach > 0.0 {
        rect = Rect::new(
            rect.x - d.reach,
            rect.y - d.reach,
            rect.w + 2.0 * d.reach,
            rect.h + 2.0 * d.reach,
        );
    }
    if let Some(clip) = transforms.clip(d.space, d.clip) {
        rect = rect.intersect(clip);
    }
    let rect = rect.intersect(surface);
    rect.has_area().then(|| Drawn {
        key: placed_key(d.key, place),
        rect,
    })
}

/// What the entry keyed `key`, `place` entries into its offscreen pass, adds
/// to the pass's content.
fn pass_term(key: u64, place: u32) -> u64 {
    Key::new(key).word(u64::from(place)).finish()
}

/// The key of a surface draw keyed `key` whose root went to `place`.
fn placed_key(key: u64, place: Affine2) -> u64 {
    if place.is_identity() {
        key
    } else {
        Key::new(key)
            .f32s(&[place.a, place.b, place.c, place.d, place.e, place.f])
            .finish()
    }
}

impl Renderer {
    /// Lists what the uploaded frame's surface pass draws (see the module
    /// docs). Runs at the end of every upload.
    pub(super) fn collect_surface_draws(&mut self) {
        let (keying, p) = self.keying();
        p.draws.clear();
        p.keys.clear();
        p.draw_of.clear();
        p.pass_sums.clear();
        p.pass_sums.resize(keying.offscreen_passes.len(), 0);
        p.pass_firsts.clear();
        p.pass_firsts.resize(keying.offscreen_passes.len(), NONE);
        p.composite_of.clear();
        p.composite_of.resize(keying.offscreen_passes.len(), NONE);
        p.capture_keys.clear();
        p.capture_keys.resize(keying.backdrop_captures.len(), None);
        p.placed = None;
        p.restaged.clear();
        for (i, entry) in keying.scene.paint_order.iter().enumerate() {
            let key = keying.draw_key(p, i);
            p.keys.push(key);
            if let StoreRef::Composite { pass, .. } = entry.store
                && let Some(slot) = p.composite_of.get_mut(pass as usize)
            {
                *slot = i as u32;
            }
            if let Some(pass) = entry.context.offscreen {
                let pass = pass as usize;
                if let Some(sum) = p.pass_sums.get_mut(pass) {
                    let first = &mut p.pass_firsts[pass];
                    if *first == NONE {
                        *first = i as u32;
                    }
                    *sum = sum.wrapping_add(pass_term(key, i as u32 - *first));
                }
                p.draw_of.push(NONE);
                continue;
            }
            p.draw_of.push(p.draws.len() as u32);
            p.draws.push(keying.surface_draw(i, key));
        }
    }

    /// Bring the surface draws to a splice that replaced the `removed`
    /// paint-order entries from `at`, leaves drawn into offscreen pass `pass`
    /// or for `None` the surface pass, with the `added` ones now there: those
    /// are keyed, and drawn when on the surface, every other draw keeps its
    /// key, and the entries after them move. A pass's content sums its
    /// entries again and re-keys its composite.
    pub(super) fn splice_surface_draws(
        &mut self,
        at: usize,
        removed: usize,
        added: usize,
        pass: Option<u32>,
    ) {
        let (keying, p) = self.keying();
        let shift = added as i64 - removed as i64;
        p.keys
            .splice(at..at + removed, std::iter::repeat_n(0, added));
        for i in at..at + added {
            p.keys[i] = keying.draw_key(p, i);
        }
        if pass.is_none() {
            let first = p.draw_of[at..]
                .iter()
                .copied()
                .find(|&d| d != NONE)
                .map_or(p.draws.len(), |d| d as usize);
            let keys = &p.keys;
            p.draws.splice(
                first..first + removed,
                (at..at + added).map(|i| keying.surface_draw(i, keys[i])),
            );
            p.draw_of
                .splice(at..at + removed, (first..first + added).map(|d| d as u32));
            if p.placed.is_some() {
                p.stage(keying.transforms, first, removed, added);
            } else {
                p.restaged.clear();
            }
            if shift != 0 {
                for d in &mut p.draw_of[at + added..] {
                    if *d != NONE {
                        *d = (i64::from(*d) + shift) as u32;
                    }
                }
            }
        } else {
            p.draw_of
                .splice(at..at + removed, std::iter::repeat_n(NONE, added));
        }
        if shift != 0 {
            let end = (at + removed) as i64;
            let moved = |i: &mut u32| {
                if *i != NONE && i64::from(*i) >= end {
                    *i = (i64::from(*i) + shift) as u32;
                }
            };
            p.pass_firsts.iter_mut().for_each(moved);
            p.composite_of.iter_mut().for_each(moved);
        }
        let Some(pass) = pass.map(|pass| pass as usize) else {
            return;
        };
        let composite = p.composite_of[pass];
        let from = match p.pass_firsts[pass] {
            NONE => at,
            first => at.min(first as usize),
        };
        let to = match composite {
            NONE => p.keys.len(),
            c => c as usize,
        };
        let order = &keying.scene.paint_order;
        let mut first = NONE;
        let mut sum = 0u64;
        for i in from..to {
            if order[i].context.offscreen == Some(pass as u32) {
                if first == NONE {
                    first = i as u32;
                }
                sum = sum.wrapping_add(pass_term(p.keys[i], i as u32 - first));
            }
        }
        p.pass_firsts[pass] = first;
        p.pass_sums[pass] = sum;
        if composite != NONE {
            self.rekey(composite as usize);
        }
    }

    /// Key the entries a large patch left stale ([`Renderer::patch`]): their
    /// scene keys, draw keys and surface draws. What was last presented was
    /// never placed from them, so the next frame is redrawn whole.
    pub(super) fn refresh_keys(&mut self) {
        let Some((lo, hi)) = self.stale_keys.take() else {
            return;
        };
        let (lo, hi) = (lo as usize, hi as usize);
        for i in lo..hi {
            self.scene.rekey_entry(i);
        }
        let (keying, p) = self.keying_now();
        for i in lo..hi {
            let key = keying.draw_key(p, i);
            p.keys[i] = key;
            if let Some(&d) = p.draw_of.get(i)
                && d != NONE
            {
                p.draws[d as usize] = keying.surface_draw(i, key);
            }
        }
        p.full = true;
        p.placed = None;
        p.restaged.clear();
    }

    /// The presenter, and what its keys read of the rest of the renderer,
    /// every key current.
    fn keying(&mut self) -> (Keying<'_>, &mut Presenter) {
        self.refresh_keys();
        self.keying_now()
    }

    /// [`keying`](Self::keying), as the keys stand.
    fn keying_now(&mut self) -> (Keying<'_>, &mut Presenter) {
        let keying = Keying {
            scene: &self.scene,
            offscreen_passes: &self.offscreen_passes,
            backdrop_captures: &self.backdrop_captures,
            material_records: &self.material_records,
            mask_pages: &self.mask_pages,
            programs: &self.programs,
            transforms: &self.transforms,
        };
        (keying, &mut self.present)
    }

    /// Re-key paint-order entry `index` after a patch rewrote it, and every
    /// composite its change reaches up to the surface draw. When the last
    /// presented frame was placed as things stand, the surface draw's new key
    /// is staged against it, so the next frame's damage is the rewritten draws
    /// alone. A surface draw a backdrop captures re-keys the composites
    /// reading that capture in turn.
    pub(super) fn rekey(&mut self, index: usize) {
        let (keying, p) = self.keying();
        let mut i = index;
        let surfaced = loop {
            let old = p.keys[i];
            let new = keying.draw_key(p, i);
            if new == old {
                break None;
            }
            p.keys[i] = new;
            if let Some(pass) = keying.scene.paint_order[i].context.offscreen {
                let pass = pass as usize;
                let place = i as u32 - p.pass_firsts[pass];
                let sum = &mut p.pass_sums[pass];
                *sum = sum
                    .wrapping_sub(pass_term(old, place))
                    .wrapping_add(pass_term(new, place));
                match p.composite_of[pass] {
                    NONE => break None,
                    composite => i = composite as usize,
                }
                continue;
            }
            let d = p.draw_of[i] as usize;
            let draw = keying.surface_draw(i, new);
            if draw.paint != p.draws[d].paint {
                p.draws[d] = draw;
                p.moved(keying.transforms, d);
                break Some(i);
            }
            p.draws[d].key = new;
            if p.placed.is_some() && !p.full {
                match p.drawn_of[d] {
                    NONE => {}
                    at => {
                        let place = keying.transforms.place(p.draws[d].space.slot);
                        p.restaged.push((at, placed_key(new, place)));
                        // Frames that present nothing (a hidden window) keep
                        // re-keying: past a bound the next one shown is whole.
                        if p.restaged.len() > RESTAGED {
                            p.restaged.clear();
                            p.full = true;
                        }
                    }
                }
            }
            break Some(i);
        };
        if let Some(i) = surfaced {
            self.recapture(i);
        }
    }

    /// Re-key every backdrop capture, and the composites reading it, after
    /// the roots moved: what lies behind a capture is found where the roots
    /// are now.
    pub(super) fn recapture_moved(&mut self) {
        self.refresh_keys();
        for capture in 0..self.backdrop_captures.len() {
            if self
                .present
                .capture_keys
                .get(capture)
                .copied()
                .flatten()
                .is_none()
            {
                continue;
            }
            self.present.capture_keys[capture] = None;
            self.rekey_composites(capture);
        }
    }

    /// Re-key the composites reading backdrop capture `capture`, an ink
    /// layer's among them.
    fn rekey_composites(&mut self, capture: usize) {
        for j in self.backdrop_captures[capture].under..self.scene.paint_order.len() {
            let reads = match self.scene.paint_order[j].store {
                StoreRef::BackdropComposite { capture: c, .. }
                | StoreRef::MaterialComposite { capture: c, .. } => c as usize == capture,
                StoreRef::Composite { pass, .. } => self
                    .offscreen_passes
                    .get(pass as usize)
                    .is_some_and(|p| p.ink.is_some() && p.blend.is_some_and(|b| b.1 == capture)),
                _ => false,
            };
            if reads {
                self.rekey(j);
            }
        }
    }

    /// Re-key the composites of every capture surface entry `i` lies
    /// behind and reaches.
    fn recapture(&mut self, i: usize) {
        for capture in 0..self.backdrop_captures.len() {
            let cap = &self.backdrop_captures[capture];
            let entry = &self.scene.paint_order[i];
            let behind =
                i < cap.under && reaches_capture(&self.scene, &self.transforms, entry, i, cap.roi);
            let keyed = self.present.capture_keys.get(capture).copied().flatten();
            if !behind || keyed.is_none() {
                continue;
            }
            self.present.capture_keys[capture] = None;
            self.rekey_composites(capture);
        }
    }
}

/// What draw keys read of the renderer.
struct Keying<'a> {
    scene: &'a Scene,
    offscreen_passes: &'a [OffscreenPass],
    backdrop_captures: &'a [BackdropCapture],
    material_records: &'a [MaterialRecord],
    mask_pages: &'a MaskPages,
    programs: &'a ProgramTable,
    transforms: &'a Transforms,
}

impl Keying<'_> {
    /// The surface draw of paint-order entry `i`, keyed `key`.
    fn surface_draw(&self, i: usize, key: u64) -> SurfaceDraw {
        let entry = &self.scene.paint_order[i];
        let (_, extent) = self.scene.key(i);
        let bounds = entry.bounds.paint;
        let paint = match extent {
            Some(extent) if !bounds.has_area() => extent,
            _ => bounds,
        };
        SurfaceDraw {
            key,
            paint,
            clip: entry.context.clip,
            space: entry.context.space,
            reach: self.scene.reach(i),
        }
    }

    /// The key of paint-order entry `i`: its retained content, the context it
    /// was lowered under, and whatever it samples.
    fn draw_key(&self, p: &mut Presenter, i: usize) -> u64 {
        let entry = &self.scene.paint_order[i];
        let (content, _) = self.scene.key(i);
        let ctx = entry.context;
        let mut key = Key::new(content)
            .f32s(&ctx.origin)
            .word(u64::from(ctx.space.slot) << 32 | u64::from(ctx.space.chain));
        key = match ctx.clip {
            Some(clip) => key.rect(clip),
            None => key.word(u64::MAX),
        };
        match entry.store {
            StoreRef::Composite { pass, .. } => {
                if let (Some(sum), Some(pass)) = (
                    p.pass_sums.get(pass as usize),
                    self.offscreen_passes.get(pass as usize),
                ) {
                    key = key.word(pass.key).word(*sum);
                    // Ink reads the whole of what lies behind it, and the
                    // look of the glass that lies there.
                    if let (Some(ink), Some((_, capture))) = (pass.ink, pass.blend) {
                        key = key.word(self.capture_key(p, capture));
                        if let Some(glass) = ink
                            .glass
                            .and_then(|g| self.material_records.get(g as usize))
                        {
                            key = glass.key(key);
                        }
                    }
                }
            }
            StoreRef::BackdropComposite { capture, .. } => {
                key = key.word(self.capture_key(p, capture as usize));
            }
            StoreRef::MaterialComposite { capture, material } => {
                key = key.word(self.capture_key(p, capture as usize));
                if let Some(m) = self.material_records.get(material as usize) {
                    key = key.rect(m.rect).f32s(&m.radius).f32s(&[m.noise, m.opacity]);
                    for row in &m.op.matrix.rows {
                        key = key.f32s(row);
                    }
                    key = key.f32s(&[m.op.gamma]);
                }
            }
            StoreRef::Gradient(_) => {
                key = key.word(p.atlas_writes[Atlas::GradientLut as usize]);
            }
            StoreRef::Image(id) => {
                if let Some(image) = self.scene.images.get(id)
                    && let Some(&(_, writes)) =
                        p.texture_writes.iter().find(|(t, _)| *t == image.texture)
                {
                    key = key.word(writes);
                }
            }
            StoreRef::GlyphRun(run)
                if self
                    .scene
                    .glyph_runs
                    .run(run)
                    .is_some_and(|e| self.mask_pages.contains(e.atlas)) =>
            {
                key = key.word(p.atlas_writes[Atlas::MaskPage as usize]);
            }
            StoreRef::Shader(id) => {
                // The slot's program can be replaced under the same entry,
                // and a program that reads the clock follows it.
                if let Some(e) = self.scene.shaders.get(id) {
                    if let Some((pipeline, _)) = self.programs.get(e.program) {
                        let raw: viso_gpu::slots::RawId = pipeline.into();
                        key = key.word(u64::from(raw.index) << 32 | u64::from(raw.generation));
                    }
                    if let Some(time) = self.programs.clock(e.program) {
                        key = key.f32s(&[time]);
                    }
                }
            }
            _ => {}
        }
        key.finish()
    }

    /// The content key of backdrop capture `capture`: every surface entry
    /// under it whose pixels reach its region.
    fn capture_key(&self, p: &mut Presenter, capture: usize) -> u64 {
        if let Some(Some(key)) = p.capture_keys.get(capture) {
            return *key;
        }
        let Some(cap) = self.backdrop_captures.get(capture) else {
            return 0;
        };
        let mut key = Key::new(capture as u64).rect(cap.roi);
        let displaced = self.transforms.displaced();
        for (i, (entry, &k)) in self.scene.paint_order[..cap.under]
            .iter()
            .zip(&p.keys)
            .enumerate()
        {
            if entry.context.offscreen.is_some()
                || !reaches_capture(self.scene, self.transforms, entry, i, cap.roi)
            {
                continue;
            }
            key = key.word(k);
            // What it draws there moves with its root.
            if displaced {
                let m = self.transforms.place(entry.context.space.slot);
                key = key.f32s(&[m.a, m.b, m.c, m.d, m.e, m.f]);
            }
        }
        let key = key.finish();
        if let Some(slot) = p.capture_keys.get_mut(capture) {
            *slot = Some(key);
        }
        key
    }
}

impl Renderer {
    /// What this frame must redraw, given what was last presented: the
    /// surface pass placed where it draws now, diffed against the last
    /// presented frame's. Leaves the placed list in `present.drawn`.
    fn frame_region(&mut self, clear: [f32; 4], viewport: [f32; 2]) -> Region {
        // A frame a large patch rewrote is redrawn whole; the keys it left
        // stale are brought up to date once the patches stop.
        if self.stale_keys.is_some() {
            if std::mem::take(&mut self.lazy_frame) {
                let p = &mut self.present;
                p.placed = None;
                p.restaged.clear();
                p.staged.clear();
                return Region::Full;
            }
            self.refresh_keys();
        }
        let p = &mut self.present;
        let surface = Rect::new(0.0, 0.0, viewport[0], viewport[1]);
        let same = p.partial && !p.full && p.viewport == viewport && p.clear == clear;
        if same && p.placed == Some(self.transforms.epoch()) {
            let mut merger = Merger::new(FRINGE, surface);
            p.staged.iter().for_each(|&r| merger.add(r));
            for &(at, key) in &p.restaged {
                let shown = p.presented[at as usize];
                if shown.key != key {
                    merger.add(shown.rect);
                }
            }
            return merger.finish();
        }
        p.placed = None;
        p.restaged.clear();
        p.drawn.clear();
        p.drawn_of.clear();
        for d in &p.draws {
            match place_draw(&self.transforms, d, surface) {
                Some(drawn) => {
                    p.drawn_of.push(p.drawn.len() as u32);
                    p.drawn.push(drawn);
                }
                None => p.drawn_of.push(NONE),
            }
        }
        if !same {
            return Region::Full;
        }
        let mut merger = Merger::new(FRINGE, surface);
        p.staged.iter().for_each(|&r| merger.add(r));
        diff(&p.presented, &p.drawn, |r| merger.add(r));
        merger.finish()
    }

    /// What backdrop capture `capture` draws: what lies behind it and how
    /// it is blurred.
    pub(super) fn capture_content(&mut self, capture: usize) -> u64 {
        let scale = self.scale;
        let (keying, p) = self.keying();
        let sigma = keying.backdrop_captures[capture].sigma;
        Key::new(keying.capture_key(p, capture))
            .f32s(&[sigma, scale])
            .finish()
    }

    /// What offscreen layer `pass` draws: its entries, where the roots
    /// inside it are placed from its own, and what else its pixels take.
    pub(super) fn layer_content(&mut self, pass: usize) -> u64 {
        let (keying, p) = self.keying();
        let Some(layer) = keying.offscreen_passes.get(pass) else {
            return 0;
        };
        let mut key = Key::new(layer.content).word(p.pass_sums.get(pass).copied().unwrap_or(0));
        let first = p.pass_firsts.get(pass).copied().unwrap_or(NONE);
        let end = p.composite_of.get(pass).copied().unwrap_or(NONE);
        if keying.transforms.displaced() && first != NONE && end != NONE {
            let base = keying.transforms.place(layer.slot).inverse();
            for entry in &keying.scene.paint_order[first as usize..end as usize] {
                let slot = entry.context.space.slot;
                if slot != layer.slot {
                    let m = keying.transforms.place(slot).then(&base);
                    key = key.f32s(&[m.a, m.b, m.c, m.d, m.e, m.f]);
                }
            }
        }
        key.finish()
    }

    /// The clock moved on, so every draw of a program reading it is drawn
    /// again with the next frame.
    pub(super) fn clock_moved(&mut self) {
        let keyed = self.scene.paint_order.len().min(self.present.keys.len());
        for i in 0..keyed {
            let StoreRef::Shader(id) = self.scene.paint_order[i].store else {
                continue;
            };
            let reads = self.scene.shaders.get(id);
            if reads.is_some_and(|e| self.programs.clock(e.program).is_some()) {
                self.rekey(i);
            }
        }
    }

    /// Texture `texture`, the caller's, was written where it lies — a video's
    /// next picture, an animation's next frame — so what samples it is drawn
    /// again with the next frame.
    pub fn texture_rewritten(&mut self, texture: TextureId) {
        let writes = &mut self.present.texture_writes;
        match writes.iter_mut().find(|(t, _)| *t == texture) {
            Some((_, n)) => *n += 1,
            None => writes.push((texture, 1)),
        }
        let sampling: Vec<usize> = self
            .scene
            .paint_order
            .iter()
            .enumerate()
            .filter(|(_, e)| match e.store {
                StoreRef::Image(id) => self
                    .scene
                    .images
                    .get(id)
                    .is_some_and(|i| i.texture == texture),
                _ => false,
            })
            .map(|(i, _)| i)
            .collect();
        for i in sampling {
            if i < self.present.keys.len() {
                self.rekey(i);
            }
        }
    }

    /// Where the image drawn from `texture` shows on a `viewport`-sized
    /// surface, when it shows plainly and on top: drawn once, straight into
    /// the surface, untinted, unmasked, unturned and unmirrored, and touched
    /// by nothing drawn after it. As the uploaded frame stands, placed where
    /// its root is now; `None` otherwise, or where none of it shows.
    pub fn topmost_image(&self, texture: TextureId, viewport: [f32; 2]) -> Option<TopImage> {
        // What draws after it is not known where it is.
        if self.stale_keys.is_some() {
            return None;
        }
        let scene = &self.scene;
        let mut found = None;
        for (i, entry) in scene.paint_order.iter().enumerate() {
            let StoreRef::Image(id) = entry.store else {
                continue;
            };
            if scene.images.get(id).is_none_or(|e| e.texture != texture) {
                continue;
            }
            if found.is_some() || entry.context.offscreen.is_some() {
                return None;
            }
            found = Some((i, id));
        }
        let (i, id) = found?;
        let image = &scene.images.get(id)?.instance;
        let entry = &scene.paint_order[i];
        if image.color != [1.0; 4]
            || image.mask_radius != [0.0; 4]
            || image.turn != [1.0, 0.0]
            || image.uv_size[0] <= 0.0
            || image.uv_size[1] <= 0.0
        {
            return None;
        }
        let space = entry.context.space;
        let place = self.transforms.place(space.slot);
        if place.b != 0.0 || place.c != 0.0 || place.a <= 0.0 || place.d <= 0.0 {
            return None;
        }
        let drawn = Rect::new(
            image.rect_pos[0],
            image.rect_pos[1],
            image.rect_size[0],
            image.rect_size[1],
        )
        .transform_bounds(&place);
        let surface = Rect::new(0.0, 0.0, viewport[0], viewport[1]);
        let mut shown = drawn.intersect(surface);
        if let Some(clip) = self.transforms.clip(space, entry.context.clip) {
            shown = shown.intersect(clip);
        }
        if !shown.has_area() || !drawn.has_area() {
            return None;
        }
        let p = &self.present;
        let d = *p.draw_of.get(i)?;
        if d == NONE {
            return None;
        }
        for later in &p.draws[d as usize + 1..] {
            if place_draw(&self.transforms, later, surface)
                .is_some_and(|l| l.rect.intersects(shown))
            {
                return None;
            }
        }
        let (kx, ky) = (image.uv_size[0] / drawn.w, image.uv_size[1] / drawn.h);
        Some(TopImage {
            uv: Rect::new(
                image.uv_pos[0] + (shown.x - drawn.x) * kx,
                image.uv_pos[1] + (shown.y - drawn.y) * ky,
                shown.w * kx,
                shown.h * ky,
            ),
            rect: shown,
        })
    }

    /// Whether to keep each frame's unchanged pixels and redraw only what
    /// changed (the default), or redraw and present every submitted frame
    /// whole.
    pub fn set_partial_redraw(&mut self, on: bool) {
        self.present.partial = on;
        self.present.full = true;
    }

    /// Redraw the next frame whole: the surface's pixels changed behind the
    /// renderer's back — a texture an image draws was rewritten in place, the
    /// surface was recreated or its device lost.
    pub fn damage_all(&mut self) {
        self.present.full = true;
    }

    /// What the last submit redrew: nothing (it was skipped), the whole
    /// surface, or these rects, in viewport units.
    pub fn last_damage(&self) -> &Region {
        &self.present.region
    }

    /// The damage-driven present counters.
    pub fn damage_stats(&self) -> DamageStats {
        self.present.stats
    }

    /// Let what bound the pooled textures the pool let go of take them along:
    /// a layer program's bind groups and the blend bindings that name them.
    pub(super) fn release_retired_targets<B: GpuBackend>(&mut self, backend: &mut B) {
        for texture in self.transient.take_retired() {
            self.programs.release_texture(backend, texture);
            self.blend_bindings.retain(|bb| {
                if bb.source != texture && bb.destination != texture {
                    return true;
                }
                backend.destroy_bind_group(bb.bind_group);
                false
            });
        }
    }

    /// Encode the staged draws against `surface` and present them — or, when
    /// nothing on the surface changed since the last presented frame, do
    /// nothing at all. `clear` is the background color (premultiplied RGBA);
    /// `viewport` is the surface size `[width, height]` the draws are laid out
    /// in.
    ///
    /// This frame's translucent layers each become an offscreen pass, emitted
    /// before the surface pass so their textures are ready when it composites
    /// them.
    pub fn submit<B: GpuBackend>(
        &mut self,
        backend: &mut B,
        surface: viso_gpu::SurfaceId,
        clear: [f32; 4],
        viewport: [f32; 2],
    ) {
        self.transient.age(backend);
        self.release_retired_targets(backend);
        let region = self.frame_region(clear, viewport);
        if region.is_empty() {
            let epoch = self.transforms.epoch();
            let p = &mut self.present;
            // Nothing differs from what is shown, so what is shown is placed
            // as things stand.
            p.restaged.clear();
            p.staged.clear();
            p.placed = Some(epoch);
            p.stats.skipped_frames += 1;
            p.stats.damage_px = 0;
            p.stats.damage_rects = 0;
            p.region = Region::Empty;
            // What the frame wrote without changing what shows still goes.
            backend.flush();
            return;
        }
        // The drawable can be momentarily unavailable (surface out of date after a
        // resize/DPI change, or the drawable pool is exhausted). That is transient:
        // skip this frame; the next one diffs against the same presented frame, so
        // it redraws what this one would have.
        let Some(frame) = backend.begin_frame(surface) else {
            backend.flush();
            return;
        };
        let bounds = Rect::new(0.0, 0.0, viewport[0], viewport[1]);
        let copies = self.output.as_ref().is_some_and(|o| !o.encodes());
        self.keep_frame =
            copies && !matches!(region, Region::Full) && self.kept_frame_pays(viewport);
        let redraw = match region {
            Region::Full => Region::Full,
            // A drawable that keeps nothing holds no earlier frame to draw
            // over: a frame not kept is drawn whole into it.
            _ if copies && !self.keep_frame => Region::Full,
            _ => self.present.history.redraw(
                &region,
                self.frame_age(backend, frame, viewport),
                bounds,
            ),
        };
        if matches!(redraw, Region::Rects(_)) {
            self.box_cull_draws();
        }
        let stats = &mut self.present.stats;
        stats.damage_px = redraw.area(bounds) as u64;
        match &redraw {
            Region::Rects(rects) => {
                stats.partial_frames += 1;
                stats.damage_rects = rects.len() as u32;
                let fill = self.background_fill(viewport).unwrap_or(clear);
                self.write_clears(backend, rects, fill);
            }
            _ => {
                stats.full_frame_fallbacks += 1;
                stats.damage_rects = 0;
            }
        }
        self.encode(
            backend,
            viso_gpu::backend::RenderTarget::Surface(frame),
            clear,
            viewport,
            &redraw,
            None,
        );
        if copies && let Some(output) = &mut self.output {
            if !self.keep_frame {
                output.forget();
            }
            output.presented(backend, self.keep_frame);
        }
        self.keep_frame = false;
        let mut damage = [(0, 0, 0, 0); MAX_RECTS];
        let shown = match &region {
            Region::Rects(rects) => {
                for (out, r) in damage.iter_mut().zip(rects.iter()) {
                    *out = clip_to_scissor(*r, viewport, self.scale);
                }
                rects.len()
            }
            _ => 0,
        };
        backend.present_with_damage(frame, &damage[..shown]);
        let epoch = self.transforms.epoch();
        let p = &mut self.present;
        p.history.push(region);
        p.staged.clear();
        if p.placed.is_some() {
            for &(at, key) in &p.restaged {
                p.presented[at as usize].key = key;
            }
            p.restaged.clear();
        } else {
            std::mem::swap(&mut p.presented, &mut p.drawn);
            p.placed = Some(epoch);
        }
        p.full = false;
        p.viewport = viewport;
        p.clear = clear;
        p.region = redraw;
    }

    /// How many presents ago what the surface pass draws over was presented:
    /// the drawable's age, or the working target's for a surface that cannot
    /// encode, whose last pass writes the drawable whole.
    fn frame_age<B: GpuBackend>(&self, backend: &B, frame: Frame, viewport: [f32; 2]) -> u32 {
        match &self.output {
            Some(output) => output.age(super::physical_size(viewport, self.scale)),
            None => backend.frame_age(frame),
        }
    }

    /// Writes one clear quad per damaged rect, each the rect grown past its
    /// scissor so the scissored pixels are all fully covered.
    fn write_clears<B: GpuBackend>(&mut self, backend: &mut B, rects: &[Rect], clear: [f32; 4]) {
        let buffer = *self.present.clear_buffer.get_or_insert_with(|| {
            backend.create_buffer(&BufferDesc {
                size: MAX_RECTS * QUAD_STRIDE,
                usage: BufferUsage::INSTANCE | BufferUsage::CPU_WRITE,
                label: "damage-clear",
            })
        });
        // The quad shades a straight color and premultiplies it.
        let a = clear[3];
        let color = if a > 0.0 {
            [clear[0] / a, clear[1] / a, clear[2] / a, a]
        } else {
            [0.0; 4]
        };
        let mut quads = [QuadInstance {
            rect_pos: [0.0; 2],
            rect_size: [0.0; 2],
            color,
            radius: 0.0,
            border_width: 0.0,
            border_color: [0.0; 4],
        }; MAX_RECTS];
        for (quad, r) in quads.iter_mut().zip(rects) {
            let r = r.inflate(4.0);
            quad.rect_pos = [r.x, r.y];
            quad.rect_size = [r.w, r.h];
        }
        backend.write_buffer(buffer, 0, pod_bytes(&quads[..rects.len()]));
    }

    /// Whether a frame damaged in part is cheaper redrawn into the kept frame
    /// and copied in than drawn whole into the drawable: the copy reads and
    /// writes every pixel once more, which pays once drawing the frame whole
    /// shades at least half the surface's pixels over its clear, an instance
    /// counted as [`INSTANCE_PIXELS`] of them. Measured on Metal (M4,
    /// 2560×1600, GPU time a frame): an empty frame 0.47 ms whole, 0.69 ms
    /// through the kept frame; 20 000 quads under 2 000 labels 3.02 ms whole,
    /// 1.55 ms through it.
    pub(super) fn kept_frame_pays(&self, viewport: [f32; 2]) -> bool {
        let px = self.scale * self.scale;
        let surface = viewport[0] * viewport[1] * px;
        let mut work = 0.0;
        for seg in self.draws.iter().filter(|s| s.target == PassTarget::Main) {
            let area = seg
                .cover
                .map_or(surface, |c| c.w.max(0.0) * c.h.max(0.0) * px);
            work += area.min(surface) + seg.count as f32 * INSTANCE_PIXELS;
            if work >= 0.5 * surface + surface {
                return true;
            }
        }
        // The background quad is the clear, shaded by no one.
        if self.background_fill(viewport).is_some() {
            work -= surface;
        }
        work >= 0.5 * surface
    }

    /// How a partial redraw can cut the draw of `seg`, its first `skipped`
    /// instances left out: where its family's instances say where they draw
    /// and it holds enough of them to be worth the scan.
    pub(super) fn cull_for(&self, seg: &Segment, skipped: u32) -> Option<Cull> {
        let family = CullFamily::of(seg.kind)?;
        let count = seg.count.checked_sub(skipped)?;
        if count < CULL_MIN {
            return None;
        }
        let place = self.transforms.place(seg.space.slot);
        Some(Cull {
            family,
            start: seg.start + skipped,
            count,
            unplace: (!place.is_identity()).then(|| place.inverse()),
        })
    }

    /// The run of `cull`'s instances that reach `area`, a damaged rect on the
    /// surface: the offset of its first from the draw's first, and how many.
    /// `None` when none does.
    fn cull_run(&self, cull: &Cull, area: Rect) -> Option<(u32, u32)> {
        let area = match &cull.unplace {
            Some(m) => area.transform_bounds(m),
            None => area,
        };
        let range = cull.start as usize..(cull.start + cull.count) as usize;
        let boxes = &self.present.cull_boxes.boxes[cull.family as usize];
        macro_rules! run {
            ($scratch:ident, $bounds:expr) => {
                run_of(&self.$scratch, range, boxes, area, $bounds)
            };
        }
        let (first, count) = match cull.family {
            CullFamily::Quad => run!(quad_scratch, quad_box),
            CullFamily::RRect => run!(analytic_rrect_scratch, |q| boxed(q.rect_pos, q.rect_size)),
            CullFamily::Ellipse => {
                run!(analytic_ellipse_scratch, |q| boxed(q.rect_pos, q.rect_size))
            }
            CullFamily::Capsule => {
                run!(analytic_capsule_scratch, |q| boxed(q.rect_pos, q.rect_size))
            }
            CullFamily::Shadow => run!(analytic_shadow_scratch, shadow_box),
            CullFamily::Image => run!(image_scratch, ImageInstance::bounds),
            CullFamily::Glyph => run!(glyph_scratch, GlyphInstance::bounds),
        }?;
        Some(((first - cull.start as usize) as u32, count as u32))
    }

    /// Box the draws a whole frame cuts to the surface, those of many
    /// instances, where there are any.
    pub(super) fn box_view_draws(&mut self) {
        if self
            .draws
            .iter()
            .any(|s| s.target == PassTarget::Main && s.count >= VIEW_CULL_MIN)
        {
            self.box_cull_draws();
        }
    }

    /// Whether a whole frame cuts the draw of `cull` to the surface: it
    /// holds enough instances for the boxes to save vertex work.
    pub(super) fn cuts_to_view(cull: &Cull) -> bool {
        cull.count >= VIEW_CULL_MIN
    }

    /// Cut `command`, the draw of `cull`, to the run of its instances the
    /// surface of `viewport` shows; `false` when none does.
    pub(super) fn cut_to_view(
        &self,
        command: &mut DrawCommand,
        cull: &Cull,
        viewport: [f32; 2],
    ) -> bool {
        self.cut_to(command, cull, Rect::new(0.0, 0.0, viewport[0], viewport[1]))
    }

    /// Cut `command`, the draw of `cull`, to the run of its instances that
    /// reach `area` on the surface; `false` when none does.
    pub(super) fn cut_to(&self, command: &mut DrawCommand, cull: &Cull, area: Rect) -> bool {
        // Two pixels of slack: the fringe a shape shades past its box.
        let slack = 2.0 / self.scale.max(1e-6);
        let Some((first, count)) = self.cull_run(cull, area.inflate(slack)) else {
            return false;
        };
        command.instance_offset += first as usize * cull.family.stride();
        command.geometry = Geometry::Generated { count };
        true
    }

    /// Box the blocks of every surface draw a partial redraw may cut, those
    /// not boxed since their instances were last lowered.
    pub(super) fn box_cull_draws(&mut self) {
        let mut boxes = core::mem::take(&mut self.present.cull_boxes);
        for seg in self.draws.iter().filter(|s| s.target == PassTarget::Main) {
            let Some(cull) = self.cull_for(seg, 0) else {
                continue;
            };
            let family = &mut boxes.boxes[cull.family as usize];
            let (start, end) = (cull.start as usize, (cull.start + cull.count) as usize);
            for block in start / BLOCK..end.div_ceil(BLOCK) {
                if family.len() <= block {
                    family.resize(block + 1, None);
                }
                // A box kept across frames must still be its block's: a
                // lowering that rewrote the block and kept it is a bug.
                if family[block].is_some() && !cfg!(debug_assertions) {
                    continue;
                }
                macro_rules! make {
                    ($scratch:ident, $bounds:expr) => {
                        box_of(&self.$scratch, block, $bounds)
                    };
                }
                let made = match cull.family {
                    CullFamily::Quad => make!(quad_scratch, quad_box),
                    CullFamily::RRect => {
                        make!(analytic_rrect_scratch, |q| boxed(q.rect_pos, q.rect_size))
                    }
                    CullFamily::Ellipse => {
                        make!(analytic_ellipse_scratch, |q| boxed(q.rect_pos, q.rect_size))
                    }
                    CullFamily::Capsule => {
                        make!(analytic_capsule_scratch, |q| boxed(q.rect_pos, q.rect_size))
                    }
                    CullFamily::Shadow => make!(analytic_shadow_scratch, shadow_box),
                    CullFamily::Image => make!(image_scratch, ImageInstance::bounds),
                    CullFamily::Glyph => make!(glyph_scratch, GlyphInstance::bounds),
                };
                match family[block] {
                    Some(kept) => {
                        debug_assert_eq!(Some(kept), made, "{:?} block {block}", cull.family)
                    }
                    None => family[block] = made,
                }
            }
        }
        self.present.cull_boxes = boxes;
    }

    /// The surface pass of a partial redraw: each damaged rect cleared, then
    /// every surface draw scissored to it, a draw of many instances cut to
    /// the run of them that reach it.
    pub(super) fn push_partial_surface(
        &self,
        commands: &mut Vec<DrawCommand>,
        rects: &[Rect],
        viewport: [f32; 2],
        surface: &[(DrawCommand, Option<Rect>, Option<Cull>)],
    ) {
        let Some(buffer) = self.present.clear_buffer else {
            return;
        };
        // A pixel of slack round a draw's reach, for its edge's antialiasing.
        let slack = 1.0 / self.scale.max(1e-6);
        for (i, r) in rects.iter().enumerate() {
            let cut = clip_to_scissor(*r, viewport, self.scale);
            if cut.2 == 0 || cut.3 == 0 {
                continue;
            }
            commands.push(DrawCommand {
                pipeline: self.clear_pipeline,
                bind_group: None,
                geometry: Geometry::Generated { count: 1 },
                instance_buffer: buffer,
                instance_offset: i * QUAD_STRIDE,
                uniforms: view_uniforms(
                    viewport,
                    super::surface_density(viewport, self.scale),
                    Affine2::IDENTITY,
                    [None; 2],
                ),
                scissor: Some(cut),
            });
            for (c, reach, cull) in surface {
                // A draw that reaches no pixel of this rect is not drawn into it.
                if reach.is_some_and(|reach| !reach.inflate(slack).intersects(*r)) {
                    continue;
                }
                let scissor = match c.scissor {
                    Some(s) => intersect_scissor(s, cut),
                    None => Some(cut),
                };
                let Some(scissor) = scissor else {
                    continue;
                };
                let mut command = DrawCommand {
                    scissor: Some(scissor),
                    ..*c
                };
                if let Some(cull) = cull {
                    // Two pixels of slack: the fringe a shape shades past its
                    // box.
                    let Some((first, count)) = self.cull_run(cull, r.inflate(2.0 * slack)) else {
                        continue;
                    };
                    command.instance_offset += first as usize * cull.family.stride();
                    command.geometry = Geometry::Generated { count };
                }
                commands.push(command);
            }
        }
    }
}

fn intersect_scissor(
    a: (u32, u32, u32, u32),
    b: (u32, u32, u32, u32),
) -> Option<(u32, u32, u32, u32)> {
    let x0 = a.0.max(b.0);
    let y0 = a.1.max(b.1);
    let x1 = (a.0 + a.2).min(b.0 + b.2);
    let y1 = (a.1 + a.3).min(b.1 + b.3);
    (x1 > x0 && y1 > y0).then(|| (x0, y0, x1 - x0, y1 - y0))
}
