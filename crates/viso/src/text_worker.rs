//! Off-main text work: paragraph shaping and line breaking, and exact-coverage
//! glyph rasterization, run on a worker thread against face bytes the main
//! thread hands over. A glyph a packaged face baked at its size is decoded from
//! the face's pages instead of rasterized; a build without the `rasterizer`
//! feature has nothing else, and draws a size it did not bake from the nearest
//! one it did.
//!
//! The unit of work is a whole paragraph. The worker keeps each paragraph's
//! retained lines, applies the new text as a range edit, and lays it out with
//! the paragraph's own incremental reflow, so an edit reshapes exactly what a
//! main-thread layout would and a worker boundary never cuts a shaped run.
//! What comes back is the paragraph's complete line set, which the main thread
//! commits atomically in place of the last good one.
//!
//! Color glyphs are painted here too, from the face's own tables or, when its
//! bytes keep none (Apple's emoji strikes), through the live platform font the
//! main thread hands over with the face; so are the glyphs of an outline only
//! the platform draws (Apple's `hvgl`, PingFang's). System fallback resolution
//! stays on the main thread, and so does a platform glyph of a face whose
//! platform font the worker was not given. When a cluster has no face yet, the
//! worker reports it as a need; the main thread resolves it, hands the face
//! over, and lays the paragraph out again.

use std::borrow::Borrow;
use std::collections::VecDeque;
use std::hash::{Hash, Hasher};
use std::sync::Arc;
use std::sync::mpsc::{self, Receiver, Sender, TryRecvError};
use std::thread::{self, JoinHandle, ThreadId};
use std::time::Duration;

use viso_text::fallback::{FallbackPlanKey, FallbackStyle, FontFallback};
use viso_text::inspect::{self, BudgetState, CacheKey, MissLedger};
use viso_text::paragraph::{
    LineLayout, LineScratch, Paragraph, ShapedSegment, ShapedSpan, StyleRun,
};
#[cfg(feature = "rasterizer")]
use viso_text::raster_color::rasterize_color;
use viso_text::system_fonts::ColorGlyph;
use viso_text::text_work::{JobKind, Priority, TextJob, TextWork};
use viso_text::{
    BakedFace, BaseDirection, Coverage, CoverageBitmap, Direction, FontFaceId, FontRevision,
    GlyphId, GlyphImageKind, GlyphKey, LineBreakTailoring, LineLimit, MtsdfGenerator, MtsdfGlyph,
    MtsdfRequest, RunOffset, Segmenter, ShapedGlyph, ShapedRun, Shaper, TextOffset,
};
#[cfg(feature = "rasterizer")]
use viso_text::{HintedSize, rasterize_coverage_smoothed};

use crate::slot_map::SlotMap;
use crate::system_fonts::{PlatformMasks, PlatformWorkerFont};

/// Longest source substring the cross-paragraph span cache keeps. Labels,
/// button titles and short wrapped lines repeat across nodes and rebuilds;
/// long runs are unique to their paragraph, whose retained lines already
/// keep them.
const SPAN_CACHE_TEXT: usize = 64;

/// A face's bytes, collection index and instance, shared with the main
/// thread's owner.
pub(crate) use viso_text::FaceData;

/// One grapheme under one base face and locale: the unit a fallback choice is
/// remembered for.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub(crate) struct ClusterKey {
    pub(crate) base: FontFaceId,
    /// The style a fallback face is chosen to match.
    pub(crate) style: FallbackStyle,
    pub(crate) locale: String,
    pub(crate) cluster: String,
}

/// A style a text of styled spans shapes some of itself in, beside its own.
#[derive(Debug, Clone, Copy, PartialEq)]
pub(crate) struct FaceStyle {
    pub(crate) face: FontFaceId,
    /// The weight, width and slant a fallback face is chosen to match.
    pub(crate) fallback: FallbackStyle,
    /// Its size over the text's.
    pub(crate) scale: f32,
    /// How far its baseline sits above the line's, in the text's em.
    pub(crate) raise: f32,
    /// The box it draws in place of its text, when its span holds one.
    pub(crate) boxed: Option<BoxEm>,
    /// The advance each of its graphemes takes, in the text's em, when its
    /// span holds it to a grid's cells.
    pub(crate) cell: Option<f32>,
}

/// An inline box's extent in the text's em: its advance, and how far it
/// reaches above and below the baseline.
#[derive(Debug, Clone, Copy, PartialEq)]
pub(crate) struct BoxEm {
    pub(crate) width: f32,
    pub(crate) ascent: f32,
    pub(crate) descent: f32,
}

impl BoxEm {
    /// The shape of a text drawn as this box: one glyph drawing nothing,
    /// as wide as the box, over the whole of `text`.
    fn shaped(self, face: FontFaceId, text: &str) -> ShapedSpan {
        ShapedRun {
            face,
            glyphs: vec![ShapedGlyph {
                glyph_id: GlyphId(0),
                cluster: RunOffset(0),
                x_advance: self.width,
                x_offset: 0.0,
                y_offset: 0.0,
                unsafe_to_break: false,
            }],
            width_ems: self.width,
            text_len: text.len() as u32,
            ligature_carets: Vec::new(),
        }
        .into()
    }
}

/// The styles a text of styled spans shapes in beyond its own, style `0`,
/// and where in the text each begins.
#[derive(Debug, Clone, PartialEq)]
pub(crate) struct RichShape {
    /// Style `i + 1` of the text.
    pub(crate) styles: Vec<FaceStyle>,
    pub(crate) runs: Vec<StyleRun>,
}

impl RichShape {
    /// Style `style` of a text whose own style is `own`.
    pub(crate) fn style(rich: Option<&Self>, own: FaceStyle, style: u16) -> FaceStyle {
        match style.checked_sub(1) {
            Some(at) => rich
                .and_then(|rich| rich.styles.get(usize::from(at)))
                .copied()
                .unwrap_or(own),
            None => own,
        }
    }

    /// An identity of the faces and sizes it shapes in, for a paragraph's
    /// style epoch.
    fn epoch(rich: Option<&Self>, base: FontFaceId) -> u64 {
        use std::hash::{Hash, Hasher};
        let Some(rich) = rich else {
            return u64::from(base.0);
        };
        let mut hasher = std::collections::hash_map::DefaultHasher::new();
        base.hash(&mut hasher);
        for style in &rich.styles {
            (
                style.face,
                style.fallback,
                style.scale.to_bits(),
                style.cell.map(f32::to_bits),
            )
                .hash(&mut hasher);
            if let Some(b) = style.boxed {
                (b.width.to_bits(), b.ascent.to_bits(), b.descent.to_bits()).hash(&mut hasher);
            }
        }
        hasher.finish()
    }
}

/// The raster bucket a glyph drawn at `px` device pixels per em, `scale`
/// times over, falls in.
pub(crate) fn bucket(px: f32, scale: f32) -> u16 {
    (px * scale).round().clamp(1.0, f32::from(u16::MAX)) as u16
}

/// The subpixel phases a coverage glyph of `ppem` device pixels steps its
/// pen by: enough that two glyphs' spacing is off by at most 1/64 em — a
/// quarter pixel under 32 px, a half under 64, whole pixels from there — so
/// spacing is as even at every size on every density. Only a build that
/// rasterizes can make a phase its pages did not bake.
pub(crate) fn subpixel_phases(ppem: u16) -> u8 {
    if !cfg!(feature = "rasterizer") {
        return 1;
    }
    match ppem {
        0..32 => viso_text::SUBPIXEL_PHASES,
        32..64 => 2,
        _ => 1,
    }
}

/// Whether coverage drawn at `dpi` device pixels per logical pixel is fitted
/// to the grid, where the platform fits its text (`hinting`): only on a
/// low-density display, where a fitted edge shows. Only a build that
/// rasterizes can fit it.
pub(crate) fn hinted(hinting: bool, dpi: f32) -> bool {
    cfg!(feature = "rasterizer") && hinting && dpi < 2.0
}

/// The faces and sizes the worker fits to the grid, on a platform that fits
/// its own text: Windows and Linux. Elsewhere it holds nothing and fits
/// nothing, so the fitting code links out.
#[cfg(any(
    test,
    target_os = "windows",
    all(
        unix,
        not(any(target_os = "macos", target_os = "ios", target_os = "android"))
    )
))]
#[derive(Debug, Default)]
struct Fitting {
    /// Each face fitted to the grid, `None` for one that reads as no face.
    faces: crate::slot_map::SlotMap<FontFaceId, Option<viso_text::HintedFace>>,
    /// Each face fitted at a size, `None` where it is not fitted there.
    sizes: crate::slot_map::SlotMap<(FontFaceId, u16), Option<HintedSize>>,
}

#[cfg(any(
    test,
    target_os = "windows",
    all(
        unix,
        not(any(target_os = "macos", target_os = "ios", target_os = "android"))
    )
))]
impl Fitting {
    /// The most sizes fitted at once; past it the fitted sizes are dropped
    /// and set up again as they are drawn.
    const SIZES: usize = 64;

    /// `face` fitted at `px` pixels per em, set up the first time it is
    /// asked for; `None` where the face is not fitted at the size.
    #[cfg(feature = "rasterizer")]
    fn size(
        &mut self,
        faces: &crate::slot_map::SlotMap<FontFaceId, FaceData>,
        face: FontFaceId,
        px: u16,
    ) -> Option<&HintedSize> {
        if !self.sizes.contains_key(&(face, px)) {
            if self.sizes.len() >= Self::SIZES {
                self.sizes.clear();
            }
            let data = faces.get(&face)?;
            let hinted = self.faces.entry(face).or_insert_with(|| {
                let bytes: Arc<dyn AsRef<[u8]> + Send + Sync> = Arc::new(data.bytes.clone());
                viso_text::HintedFace::new(bytes, data.index, data.variations.as_slice())
            });
            let size = hinted.as_ref().and_then(|hinted| hinted.at(f32::from(px)));
            self.sizes.insert((face, px), size);
        }
        self.sizes.get(&(face, px))?.as_ref()
    }

    /// Drop what was fitted from `face`.
    fn forget(&mut self, face: FontFaceId) {
        self.faces.remove(&face);
        self.sizes.retain(|&(f, _), _| f != face);
    }
}

#[cfg(not(any(
    test,
    target_os = "windows",
    all(
        unix,
        not(any(target_os = "macos", target_os = "ios", target_os = "android"))
    )
)))]
#[derive(Debug, Default)]
struct Fitting;

#[cfg(not(any(
    test,
    target_os = "windows",
    all(
        unix,
        not(any(target_os = "macos", target_os = "ios", target_os = "android"))
    )
)))]
impl Fitting {
    #[cfg(feature = "rasterizer")]
    fn size(
        &mut self,
        _: &crate::slot_map::SlotMap<FontFaceId, FaceData>,
        _: FontFaceId,
        _: u16,
    ) -> Option<&HintedSize> {
        None
    }

    fn forget(&mut self, _: FontFaceId) {}
}

/// The pen `x` device pixels from a line's whole-pixel start, stepped to
/// `phases` per pixel: the whole pixel it lands on and its phase, in
/// [`viso_text::SUBPIXEL_PHASES`] steps, the coverage is rastered at.
/// The subpixel phases the glyph of the cluster starting at `cluster` in
/// `text` is drawn at: one for an ideograph, a kana or a Hangul syllable,
/// whose upright square cells need no finer pen, else `phases`.
pub(crate) fn cluster_phases(text: &str, cluster: usize, phases: u8) -> u8 {
    // Every such character encodes in at least three bytes, from 0xE3.
    if phases == 1 || text.as_bytes().get(cluster).is_none_or(|&b| b < 0xE3) {
        return phases;
    }
    let square = text.get(cluster..).and_then(|t| t.chars().next()).is_some_and(|c| {
        matches!(
            u32::from(c),
            0x3000..=0x9FFF | 0xAC00..=0xD7AF | 0xF900..=0xFAFF | 0xFF00..=0xFF60 | 0x20000..=0x3FFFF
        )
    });
    if square { 1 } else { phases }
}

/// [`cluster_phases`] for a glyph of its own text; an ellipsis keeps the
/// run's.
pub(crate) fn own_text_phases(own_text: bool, text: &str, cluster: usize, phases: u8) -> u8 {
    if own_text {
        cluster_phases(text, cluster, phases)
    } else {
        phases
    }
}

pub(crate) fn pen_step(x: f32, phases: u8) -> (f32, u8) {
    let n = f32::from(phases);
    let steps = (x * n).round();
    let whole = (steps / n).floor();
    let phase = (steps - whole * n) as u8 * (viso_text::SUBPIXEL_PHASES / phases);
    (whole, phase)
}

/// What a paragraph's glyphs were sent under: the keys its lines' glyphs
/// take, while `sent` keeps every key it took.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct GlyphScan {
    epoch: u64,
    px: u32,
    ink: u8,
    hint: bool,
    halo: u8,
}

/// The inks a paragraph's coverage is smoothed for: its text's and each
/// stretch painted another color's, as `1 +` their
/// [`viso_text::smoothing_ink`] step; `0` throughout when its text is not
/// smoothed.
#[derive(Debug, Clone, Default, PartialEq)]
pub(crate) struct Inks {
    pub(crate) base: u8,
    /// The byte stretches inked otherwise, in order: start, end and ink.
    pub(crate) spans: Option<Arc<[(u32, u32, u8)]>>,
}

impl Inks {
    /// The ink of a glyph whose cluster starts at byte `at`.
    pub(crate) fn at(&self, at: usize) -> u8 {
        let Some(spans) = &self.spans else {
            return self.base;
        };
        let i = spans.partition_point(|&(start, ..)| start as usize <= at);
        match i.checked_sub(1).map(|i| spans[i]) {
            Some((_, end, ink)) if at < end as usize => ink,
            _ => self.base,
        }
    }

    /// The [`GlyphKey::ink`] of ink `ink` at `px_per_em`.
    pub(crate) fn key(ink: u8, px_per_em: u16) -> u8 {
        match ink {
            0 => 0,
            ink => viso_text::smoothed_ink(px_per_em, ink - 1),
        }
    }
}

/// Lay a paragraph out to a width.
#[derive(Debug)]
pub(crate) struct LayoutJob {
    /// The paragraph's slot, packed; results are routed back by it.
    pub(crate) slot: u64,
    /// Orders this paragraph's layouts so the main thread can tell a result
    /// from one it already superseded.
    pub(crate) seq: u64,
    pub(crate) text: Arc<str>,
    /// The wrap width in em, `0.0` for unwrapped text.
    pub(crate) width_em: f32,
    pub(crate) tailoring: LineBreakTailoring,
    pub(crate) base: FontFaceId,
    /// The weight, width and slant a fallback face is chosen to match.
    pub(crate) style: FallbackStyle,
    /// The styles of its spans, when it has any that shape apart.
    pub(crate) rich: Option<Arc<RichShape>>,
    pub(crate) locale: Arc<str>,
    /// How many lines the paragraph shows and how text it cuts off ends.
    pub(crate) limit: LineLimit,
    /// The base direction its paragraphs resolve under.
    pub(crate) direction: BaseDirection,
    /// Lay out from the top, reshaping every run: a cluster the last layout
    /// could not cover has a face now.
    pub(crate) full: bool,
    /// The device pixels per em the lines will draw at. The coverage of
    /// every glyph not yet rasterized at its bucket, at the phase its pen
    /// lands on, comes back with the lines.
    pub(crate) px: f32,
    /// The inks its coverage is smoothed for.
    pub(crate) inks: Inks,
    /// Its coverage is fitted to the pixel grid ([`hinted`]).
    pub(crate) hint: bool,
    /// How far its outline grows its glyphs' coverage ([`GlyphKey::halo`]),
    /// `0` for none: each glyph's outline comes back beside it.
    pub(crate) halo: u8,
    pub(crate) priority: Priority,
}

/// Messages from the main thread, sent in one batch per dispatch.
#[derive(Debug)]
pub(crate) enum ToWorker {
    /// A face's bytes, sent once before any job that uses it, with the pages
    /// the build baked its glyphs into when it is a packaged face that did.
    Face {
        face: FontFaceId,
        data: FaceData,
        baked: Option<BakedFace<'static>>,
    },
    /// The live platform font of a face whose outlines only the platform
    /// draws, for the glyphs the face's bytes draw nothing for.
    PlatformFace {
        face: FontFaceId,
        font: PlatformWorkerFont,
    },
    /// The face was dropped: forget everything keyed by it.
    Forget(FontFaceId),
    /// A face the main thread resolved for a fallback plan, so other clusters
    /// of the same script try it before asking again.
    Route {
        key: FallbackPlanKey,
        face: FontFaceId,
    },
    /// The face a grapheme draws with; the base face when nothing covers it.
    Assign {
        cluster: ClusterKey,
        face: FontFaceId,
    },
    /// The paragraph's node is gone: drop it and cancel its pending jobs.
    DropSlot(u64),
    /// A memory trim: drop the spans no recent layout reused and the record
    /// of what was rasterized.
    ShedCold,
    Layout(LayoutJob),
    /// Rasterize the coverage of these glyphs.
    Raster {
        id: u64,
        keys: Vec<GlyphKey>,
    },
    /// Generate the distance fields of these glyphs, each at its key's
    /// bucket: work that improves what already draws, so it yields to every
    /// glyph a frame is missing.
    Fields {
        id: u64,
        keys: Vec<GlyphKey>,
    },
    /// Read the quadratic curves of these glyphs, for the curve lane.
    Curves {
        id: u64,
        keys: Vec<GlyphKey>,
    },
    /// Paint these color glyphs from their faces' color tables.
    Colors {
        id: u64,
        keys: Vec<GlyphKey>,
    },
    /// Reply [`FromWorker::Flushed`] once every job sent before it ran.
    #[cfg(test)]
    Flush,
}

/// A grapheme no known face covers, for the main thread to resolve.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub(crate) struct Need {
    pub(crate) key: FallbackPlanKey,
    pub(crate) cluster: String,
}

/// A rasterized glyph; `None` when the face has no outline the parser reads.
pub(crate) type Rastered = (GlyphKey, Option<CoverageBitmap>);

/// A glyph's distance field and its RGBA8 texels; `None` when the face has no
/// outline the generator reads.
pub(crate) type Field = (GlyphKey, Option<(MtsdfGlyph, Vec<u8>)>);

/// A glyph's quadratic curves; `None` when the face has no outline the
/// parser reads.
pub(crate) type Curves = (GlyphKey, Option<viso_text::GlyphCurves>);

/// A color glyph painted from its face's color tables; `None` when they
/// paint nothing for it, which leaves it to the platform.
pub(crate) type Colored = (GlyphKey, Option<ColorGlyph>);

/// The narrowest width a paragraph lays out in without overflowing, its
/// widest stretch no line breaks inside, and the width it takes on one line
/// per hard break.
#[derive(Debug, Clone, Copy, Default, PartialEq)]
pub(crate) struct ContentWidths {
    pub(crate) min: f32,
    pub(crate) max: f32,
}

/// The longest paragraph, in bytes, whose lines move to the owner instead of
/// being copied; any paragraph of one line moves too.
const SHORT_PARAGRAPH_BYTES: usize = 256;

/// The glyphs a raster batch takes before it counts as a long job, one the
/// replies already done go out ahead of.
const LONG_RASTER: usize = 16;

#[derive(Debug)]
pub(crate) struct LayoutDone {
    pub(crate) slot: u64,
    pub(crate) seq: u64,
    /// The paragraph's lines as its limit shows them, top to bottom.
    pub(crate) lines: Arc<[LineLayout]>,
    /// The narrowest and widest the paragraph lays out, in em.
    pub(crate) content_em: ContentWidths,
    /// Whether a layout ran; `false` when the retained lines already matched.
    pub(crate) relaid: bool,
    /// Graphemes that drew with the base face for want of a face covering
    /// them.
    pub(crate) needs: Vec<Need>,
    /// Spans this layout handed to the shaper.
    pub(crate) shaped_runs: u64,
    /// Shape invocations this layout made.
    pub(crate) shape_calls: u64,
    /// The thread the layout ran on.
    pub(crate) thread: ThreadId,
    pub(crate) glyphs: Vec<Rastered>,
    pub(crate) spans: SpanStats,
    /// The shaping cache's misses and evictions, when they changed since the
    /// last layout reported them; always `None` without the inspector.
    pub(crate) span_ledger: Option<MissLedger>,
    /// Face parses the worker's coverage sets have cost, ever.
    pub(crate) coverage_parses: u64,
    /// The worker's coverage sets built and dropped, when they changed since
    /// the last layout reported them; always `None` without the inspector.
    pub(crate) coverage_ledger: Option<MissLedger>,
}

#[derive(Debug)]
pub(crate) enum FromWorker {
    Laid(Box<LayoutDone>),
    Rastered(Vec<Rastered>),
    Fields(Vec<Field>),
    Curves(Vec<Curves>),
    Colored(Vec<Colored>),
    /// Jobs a [`ToWorker::DropSlot`] cancelled before they ran; each would
    /// otherwise have replied.
    Cancelled(u32),
    #[cfg(test)]
    Flushed,
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct SpanKey {
    face: FontFaceId,
    /// Fallback faces are chosen to match it.
    style: FallbackStyle,
    direction: Direction,
    /// Fallback faces are chosen per locale, so the same text can shape
    /// differently under two locales.
    locale: String,
    text: String,
}

impl SpanKey {
    fn cache_key(&self) -> CacheKey {
        self.parts().cache_key()
    }
}

/// A [`SpanKey`] as borrowed parts: what a lookup builds instead of the key,
/// so a hit allocates nothing.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
struct SpanKeyRef<'a> {
    face: FontFaceId,
    style: FallbackStyle,
    direction: Direction,
    locale: &'a str,
    text: &'a str,
}

impl SpanKeyRef<'_> {
    fn owned(self) -> SpanKey {
        SpanKey {
            face: self.face,
            style: self.style,
            direction: self.direction,
            locale: self.locale.to_owned(),
            text: self.text.to_owned(),
        }
    }

    fn cache_key(self) -> CacheKey {
        CacheKey::Shaping {
            face: self.face,
            direction: self.direction,
            locale: self.locale.to_owned(),
            text: self.text.to_owned(),
        }
    }
}

/// What a span cache looks its keys up by: an owned key and a borrowed one
/// hash and compare as their parts.
trait SpanKeyParts {
    fn parts(&self) -> SpanKeyRef<'_>;
}

impl SpanKeyParts for SpanKey {
    fn parts(&self) -> SpanKeyRef<'_> {
        SpanKeyRef {
            face: self.face,
            style: self.style,
            direction: self.direction,
            locale: &self.locale,
            text: &self.text,
        }
    }
}

impl SpanKeyParts for SpanKeyRef<'_> {
    fn parts(&self) -> SpanKeyRef<'_> {
        *self
    }
}

impl Hash for dyn SpanKeyParts + '_ {
    fn hash<H: Hasher>(&self, state: &mut H) {
        self.parts().hash(state);
    }
}

impl PartialEq for dyn SpanKeyParts + '_ {
    fn eq(&self, other: &Self) -> bool {
        self.parts() == other.parts()
    }
}

impl Eq for dyn SpanKeyParts + '_ {}

impl Hash for SpanKey {
    fn hash<H: Hasher>(&self, state: &mut H) {
        self.parts().hash(state);
    }
}

impl<'a> Borrow<dyn SpanKeyParts + 'a> for SpanKey {
    fn borrow(&self) -> &(dyn SpanKeyParts + 'a) {
        self
    }
}

/// The shaping cache's counters and resident bytes, as last reported by the
/// worker that owns it.
#[derive(Debug, Clone, Copy, Default, PartialEq)]
pub(crate) struct SpanStats {
    bytes: u64,
    budget_bytes: u64,
    hits: u64,
    misses: u64,
    evictions: u64,
    len: usize,
}

impl SpanStats {
    /// The counters of an empty cache of `budget_bytes`.
    pub(crate) fn empty(budget_bytes: u64) -> Self {
        Self {
            budget_bytes,
            ..Self::default()
        }
    }

    /// Resident bytes across both generations.
    #[cfg(any(test, feature = "hot-reload", feature = "headless"))]
    pub(crate) fn bytes(&self) -> u64 {
        self.bytes
    }

    #[cfg(any(test, feature = "hot-reload", feature = "headless"))]
    pub(crate) fn budget_bytes(&self) -> u64 {
        self.budget_bytes
    }

    pub(crate) fn hits(&self) -> u64 {
        self.hits
    }

    pub(crate) fn misses(&self) -> u64 {
        self.misses
    }

    /// Spans dropped by generation turnover (a face drop is not an eviction).
    pub(crate) fn evictions(&self) -> u64 {
        self.evictions
    }

    #[cfg(any(test, feature = "hot-reload", feature = "headless"))]
    pub(crate) fn len(&self) -> usize {
        self.len
    }
}

/// The global shaping cache: shaped spans shared across paragraphs, so
/// identical short text in different nodes — or in the same node after a
/// rebuild gave it a new identity — shapes once.
///
/// It is budgeted in bytes on its own, apart from the face cache, and kept in
/// two generations: when the live generation reaches half the budget it
/// becomes the previous one and the one before is dropped, so the cache holds
/// at most the budget and a span still in use survives a turnover by moving
/// back into the live generation on its next hit.
#[derive(Debug)]
struct SpanCache {
    live: SlotMap<SpanKey, ShapedSpan>,
    previous: SlotMap<SpanKey, ShapedSpan>,
    live_bytes: u64,
    previous_bytes: u64,
    budget_bytes: u64,
    hits: u64,
    misses: u64,
    evictions: u64,
    ledger: MissLedger,
    /// The ledger recorded something since [`Self::changed_ledger`] last
    /// reported it.
    ledger_changed: bool,
}

impl SpanCache {
    fn with_budget(budget_bytes: u64) -> Self {
        Self {
            live: SlotMap::default(),
            previous: SlotMap::default(),
            live_bytes: 0,
            previous_bytes: 0,
            budget_bytes,
            hits: 0,
            misses: 0,
            evictions: 0,
            ledger: MissLedger::default(),
            ledger_changed: false,
        }
    }

    fn get(&mut self, key: SpanKeyRef<'_>) -> Option<ShapedSpan> {
        let parts: &dyn SpanKeyParts = &key;
        if let Some(span) = self.live.get(parts) {
            self.hits += 1;
            return Some(span.clone());
        }
        let Some((owned, span)) = self.previous.remove_entry(parts) else {
            self.misses += 1;
            if inspect::ENABLED {
                let budget = BudgetState {
                    resident_bytes: self.live_bytes + self.previous_bytes,
                    budget_bytes: Some(self.budget_bytes),
                    entries: self.len() as u64,
                };
                self.ledger.missed(key.cache_key(), budget);
                self.ledger_changed = true;
            }
            return None;
        };
        self.hits += 1;
        self.previous_bytes -= span_bytes(&owned, &span);
        self.insert(owned, span.clone());
        Some(span)
    }

    fn insert(&mut self, key: SpanKey, span: ShapedSpan) {
        let bytes = span_bytes(&key, &span);
        if self.live_bytes + bytes > self.budget_bytes / 2 {
            self.evictions += self.previous.len() as u64;
            if inspect::ENABLED {
                let by = key.cache_key();
                for evicted in self.previous.keys() {
                    self.ledger.evicted(evicted.cache_key(), Some(by.clone()));
                }
                self.ledger_changed = true;
            }
            // The live generation becomes the previous; the dropped one's
            // table, cleared, is the new live one, so it does not grow again.
            let mut dropped = std::mem::take(&mut self.live);
            std::mem::swap(&mut self.previous, &mut dropped);
            dropped.clear();
            self.live = dropped;
            self.previous_bytes = std::mem::replace(&mut self.live_bytes, 0);
        }
        self.live_bytes += bytes;
        if let Some(old) = self.live.insert(key, span) {
            self.live_bytes -= segment_bytes(&old);
        }
    }

    /// Drop every span shaped from `face` or split onto it — the face itself
    /// was dropped. Spans of every other face stay.
    fn forget_face(&mut self, face: FontFaceId) {
        let ledger = &mut self.ledger;
        for (spans, bytes) in [
            (&mut self.live, &mut self.live_bytes),
            (&mut self.previous, &mut self.previous_bytes),
        ] {
            spans.retain(|key, span| {
                let keep = key.face != face && span.segments.iter().all(|s| s.run.face != face);
                if !keep {
                    *bytes -= span_bytes(key, span);
                    if inspect::ENABLED {
                        ledger.evicted(key.cache_key(), Some(CacheKey::Face(face)));
                    }
                }
                keep
            });
        }
        self.ledger_changed |= inspect::ENABLED;
    }

    fn len(&self) -> usize {
        self.live.len() + self.previous.len()
    }

    /// Drop the previous generation, counting each span as an eviction. The
    /// live generation holds what current layouts reshape from, so it stays.
    fn shed_cold(&mut self) {
        self.evictions += self.previous.len() as u64;
        if inspect::ENABLED {
            for key in self.previous.keys() {
                self.ledger.evicted(key.cache_key(), None);
            }
            self.ledger_changed = true;
        }
        self.previous.clear();
        self.previous_bytes = 0;
    }

    fn stats(&self) -> SpanStats {
        SpanStats {
            bytes: self.live_bytes + self.previous_bytes,
            budget_bytes: self.budget_bytes,
            hits: self.hits,
            misses: self.misses,
            evictions: self.evictions,
            len: self.len(),
        }
    }

    /// A copy of the ledger when it changed since this last returned one.
    fn changed_ledger(&mut self) -> Option<MissLedger> {
        if !std::mem::take(&mut self.ledger_changed) {
            return None;
        }
        Some(self.ledger.clone())
    }
}

/// The resident cost charged for one cached span: its key's owned strings, its
/// glyphs and ligature carets, and the fixed size of the entry itself.
fn span_bytes(key: &SpanKey, span: &ShapedSpan) -> u64 {
    let strings = key.text.len() + key.locale.len();
    let entry = std::mem::size_of::<SpanKey>() + std::mem::size_of::<ShapedSpan>();
    (strings + entry) as u64 + segment_bytes(span)
}

/// The heap a span's segments hold, apart from its key.
fn segment_bytes(span: &ShapedSpan) -> u64 {
    let segments: usize = span
        .segments
        .iter()
        .map(|segment| {
            let run = &segment.run;
            let carets: usize = run
                .ligature_carets
                .iter()
                .map(|l| std::mem::size_of_val(l) + std::mem::size_of_val(l.carets.as_slice()))
                .sum();
            std::mem::size_of_val(segment)
                + run.glyphs.len() * std::mem::size_of::<ShapedGlyph>()
                + carets
        })
        .sum();
    segments as u64
}

/// Everything the worker owns: face bytes and coverage, the shaper, the span
/// cache, every paragraph's retained lines, and the queue of pending jobs.
#[derive(Debug)]
pub(crate) struct WorkerState {
    faces: crate::slot_map::SlotMap<FontFaceId, FaceData>,
    /// Whether a span shaped pair by pair from memos skips the span cache:
    /// shaping it again costs less than keeping it. Off in tests of the
    /// cache itself.
    skip_pairwise: bool,
    /// The faces of `faces` whose glyphs the build baked.
    baked: crate::slot_map::SlotMap<FontFaceId, BakedFace<'static>>,
    /// Each face and size drawn from another size's baked glyphs, reported
    /// once: a build without a rasterizer that did not bake a size it draws.
    #[cfg(not(feature = "rasterizer"))]
    resampled: crate::slot_map::SlotSet<(FontFaceId, u16)>,
    coverage: Coverage,
    /// `coverage` built or dropped a set since a layout last reported it.
    coverage_changed: bool,
    /// Face parses as of the last report.
    coverage_reported: u64,
    shaper: Shaper,
    spans: SpanCache,
    /// Each long paragraph, kept so an edit reflows only near it.
    paragraphs: crate::slot_map::SlotMap<u64, Paragraph>,
    /// The paragraph every short one is laid out in, one after another: a
    /// short one lays out anew as cheaply as it reflows, and one paragraph
    /// stays in cache where one per slot would not.
    short: Option<Paragraph>,
    /// The thread the layouts run on.
    thread: Option<ThreadId>,
    /// The vectors each layout works in, lent to the paragraph it lays out.
    scratch: LineScratch,
    routes: crate::slot_map::SlotMap<FallbackPlanKey, Vec<FontFaceId>>,
    assigned: crate::slot_map::SlotMap<ClusterKey, FontFaceId>,
    /// Glyphs whose coverage went back with a layout, so the next layout
    /// sends only new ones. A glyph the main thread later loses is asked for
    /// again explicitly.
    sent: crate::slot_map::SlotSet<GlyphKey>,
    /// Counts the times `sent` lost keys it held.
    sent_epoch: u64,
    /// What each paragraph's last layout sent its glyphs under, while its
    /// text is inked one way: a later layout under the same sends only the
    /// glyphs of the lines it built anew.
    scanned: crate::slot_map::SlotMap<u64, GlyphScan>,
    work: TextWork,
    layouts: crate::slot_map::SlotMap<u64, LayoutJob>,
    rasters: crate::slot_map::SlotMap<u64, Vec<GlyphKey>>,
    fields: crate::slot_map::SlotMap<u64, Vec<GlyphKey>>,
    /// Curve jobs' glyphs, by job id.
    curves: crate::slot_map::SlotMap<u64, Vec<GlyphKey>>,
    /// Color jobs' glyphs, by job id.
    colors: crate::slot_map::SlotMap<u64, Vec<GlyphKey>>,
    /// The platform fonts of faces whose outlines only the platform draws.
    platform: PlatformMasks,
    generator: MtsdfGenerator,
    fitting: Fitting,
    /// Graphemes the current layout could not cover, deduplicated.
    needs: Vec<Need>,
    /// The same, to tell a grapheme already needed at once.
    needed: crate::slot_map::SlotSet<Need>,
    /// The keys a grapheme's face is looked up by, rewritten for each one so
    /// a lookup allocates nothing.
    probe: ClusterKey,
    route_probe: FallbackPlanKey,
    /// The style the current layout's fallback faces are chosen to match.
    style: FallbackStyle,
    /// Spans the current layout handed to the shaper.
    shaped: u64,
    #[cfg(test)]
    flushes: u32,
}

impl WorkerState {
    pub(crate) fn new(span_budget_bytes: u64) -> Self {
        Self {
            faces: Default::default(),
            skip_pairwise: !cfg!(test),
            baked: Default::default(),
            #[cfg(not(feature = "rasterizer"))]
            resampled: Default::default(),
            coverage: Coverage::new(),
            coverage_changed: false,
            coverage_reported: 0,
            shaper: Shaper::new(),
            spans: SpanCache::with_budget(span_budget_bytes),
            paragraphs: Default::default(),
            short: None,
            thread: None,
            scratch: LineScratch::default(),
            routes: Default::default(),
            assigned: Default::default(),
            sent: Default::default(),
            sent_epoch: 0,
            scanned: Default::default(),
            work: TextWork::default(),
            layouts: Default::default(),
            rasters: Default::default(),
            fields: Default::default(),
            curves: Default::default(),
            colors: Default::default(),
            platform: Default::default(),
            generator: MtsdfGenerator::default(),
            fitting: Default::default(),
            needs: Vec::new(),
            needed: Default::default(),
            probe: ClusterKey {
                base: FontFaceId(0),
                style: FallbackStyle::default(),
                locale: String::new(),
                cluster: String::new(),
            },
            route_probe: FallbackPlanKey {
                base: FontFaceId(0),
                script: FontFallback::run_script(""),
                locale: String::new(),
                style: FallbackStyle::default(),
                source_revision: 0,
            },
            style: FallbackStyle::default(),
            shaped: 0,
            #[cfg(test)]
            flushes: 0,
        }
    }

    /// Apply control messages at once and queue jobs by priority.
    fn accept(&mut self, batch: Vec<ToWorker>, out: &mut Outbox) {
        for message in batch {
            match message {
                ToWorker::Face { face, data, baked } => {
                    self.faces.insert(face, data);
                    // Fitted from the bytes it had.
                    self.fitting.forget(face);
                    match baked {
                        Some(baked) => self.baked.insert(face, baked),
                        None => self.baked.remove(&face),
                    };
                }
                ToWorker::PlatformFace { face, font } => self.platform.insert(face, font),
                ToWorker::Forget(face) => self.forget_face(face),
                ToWorker::Route { key, face } => {
                    let faces = self.routes.entry(key).or_default();
                    if !faces.contains(&face) {
                        faces.push(face);
                    }
                }
                ToWorker::Assign { cluster, face } => {
                    self.assigned.insert(cluster, face);
                }
                ToWorker::DropSlot(slot) => {
                    self.paragraphs.remove(&slot);
                    self.scanned.remove(&slot);
                    if self.layouts.remove(&slot).is_some() {
                        out.push(FromWorker::Cancelled(1));
                    }
                }
                ToWorker::ShedCold => {
                    self.spans.shed_cold();
                    self.sent.clear();
                    self.sent_epoch += 1;
                }
                ToWorker::Layout(mut job) => {
                    self.work.submit(TextJob {
                        priority: job.priority,
                        kind: JobKind::Paragraph {
                            paragraph: job.slot,
                        },
                    });
                    // A newer layout of a paragraph still queued replaces it:
                    // the first of the two queued jobs runs the newer one and
                    // the second finds nothing, so the older never replies.
                    // The newer lays out from the top if either asked to: the
                    // older's runs a face now covers are reshaped by no other.
                    if let Some(older) = self.layouts.remove(&job.slot) {
                        job.full |= older.full;
                        out.push(FromWorker::Cancelled(1));
                    }
                    self.layouts.insert(job.slot, job);
                }
                ToWorker::Raster { id, keys } => {
                    self.work.submit(TextJob {
                        priority: Priority::CriticalVisible,
                        kind: JobKind::Rasterize { glyph: id },
                    });
                    self.rasters.insert(id, keys);
                }
                ToWorker::Fields { id, keys } => {
                    self.work.submit(TextJob {
                        priority: Priority::InteractiveEdit,
                        kind: JobKind::Rasterize { glyph: id },
                    });
                    self.fields.insert(id, keys);
                }
                ToWorker::Curves { id, keys } => {
                    self.work.submit(TextJob {
                        priority: Priority::InteractiveEdit,
                        kind: JobKind::Rasterize { glyph: id },
                    });
                    self.curves.insert(id, keys);
                }
                ToWorker::Colors { id, keys } => {
                    self.work.submit(TextJob {
                        priority: Priority::CriticalVisible,
                        kind: JobKind::Rasterize { glyph: id },
                    });
                    self.colors.insert(id, keys);
                }
                #[cfg(test)]
                ToWorker::Flush => self.flushes += 1,
            }
        }
    }

    /// Run the most urgent pending job; `false` when nothing is pending.
    fn run_next(&mut self, out: &mut Outbox) -> bool {
        let Some(job) = self.work.take_next() else {
            #[cfg(test)]
            for _ in 0..std::mem::take(&mut self.flushes) {
                out.push(FromWorker::Flushed);
            }
            return false;
        };
        // A long job holds the worker: the replies already done go out
        // first, rather than waiting behind it while the frame waits on them.
        let reply = match job.kind {
            JobKind::Paragraph { paragraph } => match self.layouts.remove(&paragraph) {
                Some(job) => {
                    if job.text.len() > SHORT_PARAGRAPH_BYTES {
                        out.flush();
                    }
                    FromWorker::Laid(Box::new(self.layout(job)))
                }
                // Cancelled by its slot's drop.
                None => return true,
            },
            JobKind::Rasterize { glyph: id } => match self.fields.remove(&id) {
                Some(keys) => {
                    out.flush();
                    FromWorker::Fields(keys.into_iter().map(|key| self.field(key)).collect())
                }
                None => match self.curves.remove(&id) {
                    Some(keys) => {
                        out.flush();
                        FromWorker::Curves(
                            keys.into_iter().map(|key| self.curves_of(key)).collect(),
                        )
                    }
                    None => match self.colors.remove(&id) {
                        Some(keys) => {
                            out.flush();
                            FromWorker::Colored(
                                keys.into_iter().map(|key| self.color_of(key)).collect(),
                            )
                        }
                        None => {
                            let keys = self.rasters.remove(&id).unwrap_or_default();
                            if keys.len() > LONG_RASTER {
                                out.flush();
                            }
                            FromWorker::Rastered(
                                keys.into_iter().map(|key| self.raster(key)).collect(),
                            )
                        }
                    },
                },
            },
            JobKind::PrewarmChar { .. } => return true,
        };
        out.push(reply);
        true
    }

    /// Lay `job`'s paragraph out: its retained lines take the new text as one
    /// range edit, so only the neighbourhood of the edit reflows.
    pub(crate) fn layout(&mut self, job: LayoutJob) -> LayoutDone {
        let rich = job.rich.as_deref();
        let epoch = RichShape::epoch(rich, job.base);
        let short = job.text.len() <= SHORT_PARAGRAPH_BYTES;
        let kept = self.paragraphs.remove(&job.slot);
        let mut paragraph = match (short, kept) {
            (true, _) => match self.short.take() {
                Some(mut paragraph) => {
                    paragraph.set_text_in_place(&job.text);
                    paragraph.set_style_epoch(epoch);
                    paragraph.set_base(job.direction);
                    paragraph
                }
                None => Paragraph::new(&*job.text, job.direction, epoch),
            },
            (false, Some(mut paragraph)) => {
                if job.full {
                    paragraph.set_text(&*job.text);
                } else {
                    apply_text(&mut paragraph, &job.text);
                }
                paragraph.set_style_epoch(epoch);
                paragraph.set_base(job.direction);
                paragraph
            }
            (false, None) => Paragraph::new(&*job.text, job.direction, epoch),
        };
        let calls = paragraph.shape_call_count();
        paragraph.set_tailoring(job.tailoring);
        paragraph.set_styles(rich.map_or(&[][..], |rich| &rich.runs[..]));
        self.needs.clear();
        self.needed.clear();
        self.shaped = 0;
        paragraph.swap_scratch(&mut self.scratch);
        let own = FaceStyle {
            face: job.base,
            fallback: job.style,
            scale: 1.0,
            raise: 0.0,
            boxed: None,
            cell: None,
        };
        let locale = &*job.locale;
        let mut shape = |text: &str, direction: Direction, style: u16| {
            let style = RichShape::style(rich, own, style);
            if let Some(boxed) = style.boxed {
                return boxed.shaped(style.face, text);
            }
            self.style = style.fallback;
            let mut span = self.shape_span(style.face, locale, text, direction);
            if style.scale != 1.0 {
                span.scale(style.scale);
            }
            if let Some(width) = style.cell {
                span.hold_clusters(width);
            }
            span
        };
        let relaid = paragraph.layout(job.width_em, &mut shape);
        let content_em = ContentWidths {
            min: paragraph.min_content_width(),
            max: paragraph.max_content_width(),
        };
        let limited = paragraph.limited(job.limit, &mut shape);
        paragraph.swap_scratch(&mut self.scratch);
        // Under what the glyphs were sent before, only the lines built anew
        // hold glyphs not sent yet.
        let scan = job.inks.spans.is_none().then_some(GlyphScan {
            epoch: self.sent_epoch,
            px: job.px.to_bits(),
            ink: job.inks.base,
            hint: job.hint,
            halo: job.halo,
        });
        // The short paragraph is lent to every short slot, its kept lines
        // another's, so it sends every glyph.
        let scan = scan.filter(|_| !short && limited.is_none());
        let fresh_rows = match scan {
            Some(scan) if self.scanned.remove(&job.slot) == Some(scan) => Some(if relaid {
                paragraph.relaid_lines()
            } else {
                0..0
            }),
            _ => {
                self.scanned.remove(&job.slot);
                None
            }
        };
        // A short paragraph lays out anew as cheaply as it reflows, so its
        // lines go to the owner rather than a copy of them.
        let lines: Arc<[LineLayout]> = match limited {
            Some(limited) => limited.into(),
            None if short || paragraph.lines().len() <= 1 => paragraph.drain_lines().collect(),
            None => paragraph.lines().into(),
        };
        let mut glyphs = Vec::new();
        // A layout that still needs a face is laid out again once it has one;
        // its placeholder glyphs never draw.
        let runs = if self.needs.is_empty() {
            let rows = fresh_rows.unwrap_or(0..lines.len());
            &lines[rows.start.min(lines.len())..rows.end.min(lines.len())]
        } else {
            &[]
        };
        for run in runs.iter().flat_map(|line| &line.runs) {
            let style = RichShape::style(rich, own, run.style);
            if style.boxed.is_some() {
                continue;
            }
            let scale = style.scale;
            let px = bucket(job.px, scale);
            let phases = subpixel_phases(px);
            let mut pen = run.visual_inline_range.0;
            // A run's glyphs mostly share an ink: its key is found once.
            let mut ink = (u8::MAX, 0);
            for glyph in &run.glyphs {
                // The pen as the lines are placed: from a line start on a
                // whole device pixel.
                let x = (pen + glyph.x_offset) * job.px;
                pen += glyph.x_advance;
                // Color glyphs rasterize on the main thread as they draw; an
                // ellipsis, a run of no text of its own, never is one.
                let cluster = glyph.cluster.from_run(run.logical_range.0).0;
                let own_text = run.logical_range.0 < run.logical_range.1;
                if own_text && starts_emoji(&job.text, cluster) {
                    continue;
                }
                // An ellipsis is inked like the text it follows.
                let painted = if own_text {
                    cluster
                } else {
                    run.logical_range.0.0.saturating_sub(1)
                };
                let raw = job.inks.at(painted);
                if raw != ink.0 {
                    ink = (raw, Inks::key(raw, px));
                }
                let key = GlyphKey {
                    face: run.face,
                    glyph: glyph.glyph_id,
                    bucket: px,
                    kind: GlyphImageKind::MaskA8,
                    phase: pen_step(x, own_text_phases(own_text, &job.text, cluster, phases)).1,
                    ink: ink.1,
                    hint: job.hint,
                    halo: 0,
                };
                let fresh = self.sent.insert(key);
                let halo = GlyphKey {
                    ink: 0,
                    halo: job.halo,
                    ..key
                };
                let outlined = job.halo > 0 && self.sent.insert(halo);
                if fresh {
                    let rastered = self.raster(key);
                    // An unsmoothed glyph's outline grows from its coverage.
                    if outlined && key.ink == 0 {
                        let grown = (rastered.1.as_ref())
                            .map(|glyph| viso_text::grow_coverage(glyph, halo.halo_radius()));
                        glyphs.push(rastered);
                        glyphs.push((halo, grown));
                        continue;
                    }
                    glyphs.push(rastered);
                }
                if outlined {
                    glyphs.push(self.raster(halo));
                }
            }
        }
        if let Some(scan) = scan
            && self.needs.is_empty()
        {
            self.scanned.insert(job.slot, scan);
        }
        let done = LayoutDone {
            slot: job.slot,
            seq: job.seq,
            lines,
            content_em,
            relaid,
            needs: std::mem::take(&mut self.needs),
            shaped_runs: self.shaped,
            shape_calls: paragraph.shape_call_count() - calls,
            thread: *self.thread.get_or_insert_with(|| thread::current().id()),
            glyphs,
            spans: self.spans.stats(),
            span_ledger: self.spans.changed_ledger(),
            coverage_parses: self.coverage.face_parses(),
            coverage_ledger: self.changed_coverage_ledger(),
        };
        if short {
            self.short = Some(paragraph);
        } else {
            self.paragraphs.insert(job.slot, paragraph);
        }
        done
    }

    /// A copy of the coverage ledger when a set was built or dropped since
    /// this last returned one.
    fn changed_coverage_ledger(&mut self) -> Option<MissLedger> {
        let parses = self.coverage.face_parses();
        let changed =
            std::mem::take(&mut self.coverage_changed) || parses != self.coverage_reported;
        self.coverage_reported = parses;
        (inspect::ENABLED && changed).then(|| self.coverage.ledger().clone())
    }

    /// The coverage of `key`: decoded from the face's baked pages when it
    /// baked the size, otherwise rasterized from the outline, or drawn by the
    /// platform when the face's bytes draw nothing for it; an outline's grown
    /// from the glyph's.
    fn raster(&mut self, key: GlyphKey) -> Rastered {
        if key.halo > 0 {
            let (_, glyph) = self.raster(GlyphKey { halo: 0, ..key });
            let grown = glyph.map(|glyph| viso_text::grow_coverage(&glyph, key.halo_radius()));
            return (key, grown);
        }
        // Pages bake the bare glyph on whole pixels only.
        let bare = key.phase == 0 && key.ink == 0 && !key.hint;
        let baked = (self.baked.get(&key.face)).filter(|_| bare);
        if let Some(bitmap) = baked.and_then(|baked| baked.coverage(key.glyph.0, key.bucket)) {
            return (key, Some(bitmap));
        }
        let drawn = self.unbaked(key);
        if drawn.as_ref().is_some_and(|bitmap| !bitmap.is_empty()) {
            return (key, drawn);
        }
        let platform = (self.platform).rasterize(key.face, key.glyph, key.bucket, key.ink);
        (key, platform.or(drawn))
    }

    /// The color glyph `key` painted from its face's color tables, or by the
    /// platform when the face's bytes keep none (Apple's emoji strikes).
    #[cfg(feature = "rasterizer")]
    fn color_of(&mut self, key: GlyphKey) -> Colored {
        let painted = self.faces.get(&key.face).and_then(|face| {
            rasterize_color(&face.bytes, face.index, key.glyph, key.bucket)
                .filter(|glyph| glyph.width > 0 && glyph.height > 0)
        });
        let painted = painted.or_else(|| self.platform_color(key));
        (key, painted)
    }

    /// No rasterizer paints a face's color tables: a color glyph is the
    /// platform's.
    #[cfg(not(feature = "rasterizer"))]
    fn color_of(&mut self, key: GlyphKey) -> Colored {
        (key, self.platform_color(key))
    }

    /// The color glyph `key` painted by the face's platform font.
    fn platform_color(&mut self, key: GlyphKey) -> Option<ColorGlyph> {
        (self.platform.paint(key.face, key.glyph, key.bucket))
            .filter(|glyph| glyph.width > 0 && glyph.height > 0)
    }

    /// The quadratic curves of `key`'s glyph.
    fn curves_of(&mut self, key: GlyphKey) -> Curves {
        let Some(face) = self.faces.get(&key.face) else {
            return (key, None);
        };
        let curves = viso_text::glyph_curves(&face.bytes, face.index, face.variations, key.glyph);
        (key, curves)
    }

    /// The distance field of `key`, generated from the outline at its bucket.
    fn field(&mut self, key: GlyphKey) -> Field {
        let Some(face) = self.faces.get(&key.face) else {
            return (key, None);
        };
        let mut texels = Vec::new();
        let glyph = self.generator.generate(
            MtsdfRequest {
                sfnt: &face.bytes,
                index: face.index,
                variations: face.variations,
                face: key.face,
                glyph: key.glyph,
                revision: FontRevision(0),
                px_per_em: f32::from(key.bucket),
            },
            &mut texels,
        );
        (key, glyph.map(|glyph| (glyph, texels)))
    }

    #[cfg(feature = "rasterizer")]
    fn unbaked(&mut self, key: GlyphKey) -> Option<CoverageBitmap> {
        let px = f32::from(key.bucket);
        let x_offset = f32::from(key.phase) / f32::from(viso_text::SUBPIXEL_PHASES);
        let radius = viso_text::smoothing_radius(px, key.ink);
        // A size the face asks not to fit, or a glyph fitting fails on,
        // draws bare.
        if key.hint
            && let Some(bitmap) = (self.fitting.size(&self.faces, key.face, key.bucket))
                .and_then(|size| size.rasterize(key.glyph.0, x_offset, radius))
        {
            return Some(bitmap);
        }
        let face = self.faces.get(&key.face)?;
        rasterize_coverage_smoothed(
            &face.bytes,
            face.index,
            face.variations.as_slice(),
            key.glyph.0,
            px,
            x_offset,
            radius,
        )
    }

    /// With no rasterizer linked, a size the face did not bake draws scaled
    /// from the nearest one it did, and says so once per face and size.
    #[cfg(not(feature = "rasterizer"))]
    fn unbaked(&mut self, key: GlyphKey) -> Option<CoverageBitmap> {
        let baked = self.baked.get(&key.face)?;
        let from = baked.nearest_size(key.bucket)?;
        if self.resampled.insert((key.face, key.bucket)) {
            let sizes: Vec<String> = baked.sizes().map(|size| size.to_string()).collect();
            eprintln!(
                "viso: text at {} px draws scaled from the glyphs baked at {from} px: this build \
                 links no rasterizer and bakes {} px; add {} to the target's `fonts.bake`",
                key.bucket,
                sizes.join(", "),
                key.bucket,
            );
        }
        baked.resampled(key.glyph.0, key.bucket)
    }

    /// Drop exactly what is keyed by `face`; every other face keeps its state.
    fn forget_face(&mut self, face: FontFaceId) {
        self.faces.remove(&face);
        self.platform.forget(face);
        self.baked.remove(&face);
        self.fitting.forget(face);
        self.coverage.forget(face);
        self.coverage_changed = true;
        self.spans.forget_face(face);
        self.sent.retain(|key| key.face != face);
        self.sent_epoch += 1;
        self.assigned.retain(|_, &mut f| f != face);
        self.routes.retain(|key, faces| {
            faces.retain(|&f| f != face);
            key.base != face && !faces.is_empty()
        });
    }

    /// Shape one direction run of `text` from `base`, splitting it into
    /// fallback faces per grapheme where `base` does not cover it. A span with
    /// a grapheme no known face covers is not cached: it reshapes once the
    /// main thread resolved a face for it.
    fn shape_span(
        &mut self,
        base: FontFaceId,
        locale: &str,
        text: &str,
        direction: Direction,
    ) -> ShapedSpan {
        // A span shaped pair by pair from memos is cheaper to shape again
        // than to keep.
        let pairwise = self.skip_pairwise
            && direction == Direction::LeftToRight
            && self.faces.get(&base).is_some_and(|data| {
                self.shaper
                    .shapes_pairwise(base, &data.bytes, data.index, &data.variations, text)
            });
        let key = (!pairwise && text.len() <= SPAN_CACHE_TEXT).then_some(SpanKeyRef {
            face: base,
            style: self.style,
            direction,
            locale,
            text,
        });
        if let Some(span) = key.and_then(|key| self.spans.get(key)) {
            return span;
        }
        self.shaped += 1;
        let (span, covered) = match self.shape_face(base, text, direction) {
            None => (ShapedSpan::default(), true),
            Some(run) if !run.has_coverage_miss() => (ShapedSpan::from(run), true),
            Some(_) => self.shape_clusters(base, locale, text, direction),
        };
        if covered && let Some(key) = key {
            self.spans.insert(key.owned(), span.clone());
        }
        span
    }

    /// Shape `text` grapheme by grapheme onto the first face that covers each,
    /// and whether every grapheme found one.
    fn shape_clusters(
        &mut self,
        base: FontFaceId,
        locale: &str,
        text: &str,
        direction: Direction,
    ) -> (ShapedSpan, bool) {
        let boundaries: Vec<usize> = Segmenter::new(text)
            .grapheme_boundaries()
            .map(|offset| offset.0)
            .collect();
        let mut covered = true;
        let mut groups: Vec<(FontFaceId, usize, usize)> = Vec::new();
        for pair in boundaries.windows(2) {
            let cluster = &text[pair[0]..pair[1]];
            let face = match self.cluster_face(base, locale, cluster) {
                Some(face) => face,
                None => {
                    covered = false;
                    base
                }
            };
            if let Some(last) = groups.last_mut()
                && last.0 == face
            {
                last.2 = pair[1];
            } else {
                groups.push((face, pair[0], pair[1]));
            }
        }
        let mut segments = Vec::with_capacity(groups.len());
        for (face, start, end) in groups {
            if let Some(run) = self.shape_face(face, &text[start..end], direction) {
                segments.push(ShapedSegment {
                    start: start as u32,
                    run,
                });
            }
        }
        (
            ShapedSpan {
                segments: segments.into(),
            },
            covered,
        )
    }

    /// The face `cluster` draws with: the base face when it covers it, the
    /// face the main thread assigned it, or a routed fallback face of its
    /// script that covers it. `None` records a need.
    fn cluster_face(
        &mut self,
        base: FontFaceId,
        locale: &str,
        cluster: &str,
    ) -> Option<FontFaceId> {
        if self.face_covers(base, cluster) {
            return Some(base);
        }
        let probe = &mut self.probe;
        probe.base = base;
        probe.style = self.style;
        probe.locale.clear();
        probe.locale.push_str(locale);
        probe.cluster.clear();
        probe.cluster.push_str(cluster);
        if let Some(&face) = self.assigned.get(&self.probe) {
            return Some(face);
        }
        let route = &mut self.route_probe;
        route.base = base;
        route.script = FontFallback::run_script(cluster);
        route.locale.clear();
        route.locale.push_str(locale);
        route.style = self.style;
        route.source_revision = 0;
        if let Some(routed) = self.routes.get(&self.route_probe) {
            for &face in routed {
                if let Some(data) = self.faces.get(&face)
                    && self
                        .coverage
                        .face_covers(face, &data.bytes, data.index, cluster)
                {
                    return Some(face);
                }
            }
        }
        let need = Need {
            key: self.route_probe.clone(),
            cluster: cluster.to_owned(),
        };
        if !self.needed.contains(&need) {
            self.needed.insert(need.clone());
            self.needs.push(need);
        }
        None
    }

    fn face_covers(&mut self, face: FontFaceId, text: &str) -> bool {
        let Some(data) = self.faces.get(&face) else {
            return false;
        };
        self.coverage
            .face_covers(face, &data.bytes, data.index, text)
    }

    fn shape_face(
        &mut self,
        face: FontFaceId,
        text: &str,
        direction: Direction,
    ) -> Option<ShapedRun> {
        let data = self.faces.get(&face)?;
        self.shaper.shape_run(
            face,
            &data.bytes,
            data.index,
            &data.variations,
            text,
            direction,
        )
    }

    #[cfg(test)]
    pub(crate) fn span_stats(&self) -> SpanStats {
        self.spans.stats()
    }

    #[cfg(all(test, feature = "inspector"))]
    pub(crate) fn span_ledger(&self) -> &MissLedger {
        &self.spans.ledger
    }

    #[cfg(test)]
    pub(crate) fn add_face(&mut self, face: FontFaceId, data: FaceData) {
        self.faces.insert(face, data);
    }

    #[cfg(test)]
    pub(crate) fn add_baked_face(
        &mut self,
        face: FontFaceId,
        data: FaceData,
        baked: BakedFace<'static>,
    ) {
        self.faces.insert(face, data);
        self.baked.insert(face, baked);
    }

    #[cfg(test)]
    pub(crate) fn coverage_of(&mut self, key: GlyphKey) -> Option<CoverageBitmap> {
        self.raster(key).1
    }

    #[cfg(test)]
    pub(crate) fn drop_face(&mut self, face: FontFaceId) {
        self.forget_face(face);
    }

    #[cfg(test)]
    pub(crate) fn skip_pairwise(&mut self, skip: bool) {
        self.skip_pairwise = skip;
    }

    #[cfg(test)]
    pub(crate) fn shape_text(&mut self, base: FontFaceId, text: &str) -> ShapedSpan {
        self.shape_span(base, "", text, Direction::LeftToRight)
    }
}

pub(crate) fn is_emoji(ch: char) -> bool {
    matches!(
        ch as u32,
        0x1F000..=0x1FAFF | 0x2600..=0x27BF | 0xFE0F | 0x200D
            // Emoji drawn as emoji by default outside those blocks: ⌚⌛,
            // ⏩–⏬, ⏰, ⏳, ◽◾, ⬛⬜, ⭐, ⭕.
            | 0x231A..=0x231B
            | 0x23E9..=0x23EC
            | 0x23F0
            | 0x23F3
            | 0x25FD..=0x25FE
            | 0x2B1B..=0x2B1C
            | 0x2B50
            | 0x2B55
    )
}

/// Whether the cluster that starts at `cluster` in `text` is emoji: its
/// character is, or a character drawn as text by default is asked to draw
/// as emoji, by the variation selector after it (`©️`, `↔️`, `▶️`) or as a
/// keycap (`1⃣`).
pub(crate) fn starts_emoji(text: &str, cluster: usize) -> bool {
    // An ASCII character is emoji only asked to be, by U+FE0F or U+20E3
    // after it, whose UTF-8 starts 0xEF and 0xE2.
    let bytes = text.as_bytes();
    if bytes.get(cluster).is_some_and(u8::is_ascii)
        && !matches!(bytes.get(cluster + 1), Some(0xE2 | 0xEF))
    {
        return false;
    }
    let mut chars = text.get(cluster..).unwrap_or_default().chars();
    chars.next().is_some_and(|first| {
        is_emoji(first) || matches!(chars.next(), Some('\u{FE0F}' | '\u{20E3}'))
    })
}

/// Turn `paragraph`'s text into `text` as one range replacement: the span
/// between their common prefix and common suffix, both cut back to char
/// boundaries of either string.
fn apply_text(paragraph: &mut Paragraph, text: &str) {
    let old = paragraph.text();
    if old == text {
        return;
    }
    let mut prefix = old
        .bytes()
        .zip(text.bytes())
        .take_while(|(a, b)| a == b)
        .count();
    while !(old.is_char_boundary(prefix) && text.is_char_boundary(prefix)) {
        prefix -= 1;
    }
    let room = (old.len() - prefix).min(text.len() - prefix);
    let mut suffix = old
        .bytes()
        .rev()
        .zip(text.bytes().rev())
        .take(room)
        .take_while(|(a, b)| a == b)
        .count();
    while !(old.is_char_boundary(old.len() - suffix) && text.is_char_boundary(text.len() - suffix))
    {
        suffix -= 1;
    }
    let removed = (TextOffset(prefix), TextOffset(old.len() - suffix));
    paragraph.edit(removed, &text[prefix..text.len() - suffix]);
}

/// The worker as the main thread holds it: a thread fed batches of messages,
/// or — where no thread can be spawned — the same state run inline on send.
pub(crate) struct TextWorker {
    to: Option<Sender<Vec<ToWorker>>>,
    from: Receiver<Vec<FromWorker>>,
    /// Replies of a batch already taken off the channel, oldest first.
    received: VecDeque<FromWorker>,
    thread: Option<JoinHandle<()>>,
    inline: Option<(Box<WorkerState>, Outbox)>,
}

impl std::fmt::Debug for TextWorker {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("TextWorker")
            .field("threaded", &self.thread.is_some())
            .finish_non_exhaustive()
    }
}

impl TextWorker {
    /// Start the worker thread with a span cache of `span_budget_bytes`. A
    /// build with no worker threads (`threaded` false: the embedded-cpu
    /// profile) or a target that cannot spawn them runs the same state inline
    /// instead, on the main thread in idle slices ([`run_inline`](Self::run_inline));
    /// a headless build runs it inline to completion, so every layout lands on
    /// the frame that asked for it.
    pub(crate) fn spawn(span_budget_bytes: u64, threaded: bool) -> Self {
        let (to, inbox) = mpsc::channel::<Vec<ToWorker>>();
        let (outbox, from) = mpsc::channel();
        let spawned = if cfg!(feature = "headless") || !threaded {
            None
        } else {
            let outbox = outbox.clone();
            thread::Builder::new()
                .name("viso-text".into())
                .spawn(move || {
                    run(
                        WorkerState::new(span_budget_bytes),
                        &inbox,
                        Outbox::new(outbox),
                    )
                })
                .ok()
        };
        match spawned {
            Some(thread) => Self {
                to: Some(to),
                from,
                received: VecDeque::new(),
                thread: Some(thread),
                inline: None,
            },
            None => Self {
                to: None,
                from,
                received: VecDeque::new(),
                thread: None,
                inline: Some((
                    Box::new(WorkerState::new(span_budget_bytes)),
                    Outbox::new(outbox),
                )),
            },
        }
    }

    /// Hand a batch to the worker. Inline, a headless build runs it to
    /// completion here; otherwise it waits for [`run_inline`](Self::run_inline).
    pub(crate) fn send(&mut self, batch: Vec<ToWorker>) {
        if let Some(to) = &self.to {
            let _ = to.send(batch);
        } else if let Some((state, out)) = &mut self.inline {
            state.accept(batch, out);
            if cfg!(feature = "headless") {
                while state.run_next(out) {}
            }
            out.flush();
        }
    }

    /// Whether the jobs run on this thread, in [`run_inline`](Self::run_inline).
    pub(crate) fn is_inline(&self) -> bool {
        self.inline.is_some()
    }

    /// Inline, runs the jobs waiting until `slice` is spent — at least one,
    /// so a backlog always drains; the results are the threaded path's.
    pub(crate) fn run_inline(&mut self, slice: Duration) {
        let Some((state, out)) = &mut self.inline else {
            return;
        };
        let start = viso_platform::Instant::now();
        while state.run_next(out) {
            if start.elapsed() >= slice {
                break;
            }
        }
        out.flush();
    }

    /// The next reply, if one is ready; never blocks. `Err(Disconnected)`
    /// means the worker is gone.
    pub(crate) fn try_recv(&mut self) -> Result<FromWorker, TryRecvError> {
        if let Some(reply) = self.received.pop_front() {
            return Ok(reply);
        }
        self.received.extend(self.from.try_recv()?);
        self.received.pop_front().ok_or(TryRecvError::Empty)
    }

    /// Block for the next reply until `deadline`; `None` past it, or with
    /// the worker gone.
    pub(crate) fn recv_until(&mut self, deadline: viso_platform::Instant) -> Option<FromWorker> {
        while self.received.is_empty() {
            let left = deadline.saturating_duration_since(viso_platform::Instant::now());
            let batch = if left.is_zero() {
                self.from.try_recv().ok()
            } else {
                self.from.recv_timeout(left).ok()
            };
            self.received.extend(batch?);
        }
        self.received.pop_front()
    }

    /// Block for the next reply.
    #[cfg(test)]
    pub(crate) fn recv(&mut self) -> Option<FromWorker> {
        self.run_inline(Duration::MAX);
        while self.received.is_empty() {
            self.received.extend(self.from.recv().ok()?);
        }
        self.received.pop_front()
    }
}

impl Drop for TextWorker {
    fn drop(&mut self) {
        self.to = None;
        if let Some(thread) = self.thread.take() {
            let _ = thread.join();
        }
    }
}

/// Replies the worker has made and not yet sent: they go to the main thread
/// a batch at a time, so a frame of many small layouts wakes it a few times
/// rather than once per layout.
pub(crate) struct Outbox {
    to: Sender<Vec<FromWorker>>,
    pending: Vec<FromWorker>,
    /// When the oldest pending reply was made.
    since: viso_platform::Instant,
}

impl Outbox {
    /// Replies a batch holds before it goes, however busy the worker is.
    const BATCH: usize = 64;
    /// How long the oldest reply waits for a batch to fill.
    const WAIT: Duration = Duration::from_micros(500);
    /// Replies between two looks at the clock.
    const CLOCK_EVERY: usize = 4;

    fn new(to: Sender<Vec<FromWorker>>) -> Self {
        Self {
            to,
            pending: Vec::new(),
            since: viso_platform::Instant::now(),
        }
    }

    fn push(&mut self, reply: FromWorker) {
        if self.pending.is_empty() {
            self.since = viso_platform::Instant::now();
        }
        self.pending.push(reply);
    }

    /// Send the pending replies when the batch is full or its oldest reply
    /// has waited long enough, as told every few replies: a reply is a
    /// little work, and reading the clock after each was a tenth of it.
    fn flush_due(&mut self) {
        let len = self.pending.len();
        if len >= Self::BATCH
            || (len % Self::CLOCK_EVERY == 1 && self.since.elapsed() >= Self::WAIT)
        {
            self.flush();
        }
    }

    /// Send every pending reply.
    fn flush(&mut self) {
        if !self.pending.is_empty() {
            let _ = self.to.send(std::mem::take(&mut self.pending));
        }
    }
}

/// The worker loop: take every batch already sent, run one job, and repeat;
/// send what replies are pending and sleep on the channel only when nothing
/// is. Ends when the main thread drops its sender.
fn run(mut state: WorkerState, inbox: &Receiver<Vec<ToWorker>>, mut out: Outbox) {
    loop {
        loop {
            match inbox.try_recv() {
                Ok(batch) => state.accept(batch, &mut out),
                Err(TryRecvError::Empty) => break,
                Err(TryRecvError::Disconnected) => return,
            }
        }
        if state.run_next(&mut out) {
            out.flush_due();
            continue;
        }
        out.flush();
        match inbox.recv() {
            Ok(batch) => state.accept(batch, &mut out),
            Err(_) => return,
        }
    }
}
