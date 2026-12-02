//! SVG as the renderer draws it: a document parsed by `viso-svg` into its
//! normalized tree, lowered to the same retained [`Primitive`] stream every
//! other source produces.
//!
//! Lowering is thin: each tree `Path` becomes one [`Path`], with its
//! accumulated transform *baked into the coordinates* (an SVG transform is a
//! parse-time one-shot, never a per-frame matrix) and into the stroke
//! width/dashes (by the transform's mean scale), its solid fill/stroke paint
//! converted to straight-linear [`Rgba`], a linear or radial gradient paint
//! to the path's [`PathPaint`] (its spread as the extend, interpolated in
//! sRGB), and its stroke cap/join/miter mapped onto [`Stroke`].
//!
//! A translucent group whose parts cannot overlap (a lone fill or stroke,
//! or parts whose boxes are apart) takes its opacity into their paints;
//! otherwise it draws as one offscreen layer at that opacity, as does a
//! group with a blend mode or `isolation`. A radial gradient draws as a
//! circle about its end circle's center, its focal point and any stretch
//! left out.
//!
//! Clipping is done on the geometry: a clip path's children union into a
//! region (each by its clip rule), nested clips intersect it, and every path
//! under it is cut to it ([`boolean`](crate::path::boolean)), its stroke as
//! the outline the stroke covers. A mask is a soft one: the group draws
//! isolated, cut to the mask's rect, and its content composites in by the
//! mask content's luminance (drawn over black, its color turned to alpha) or
//! alpha. A pattern paint tiles its content over the shape, each tile cut to
//! the tile and the shape. An even-odd fill is turned into loops that fill
//! alike under the renderer's rule.
//!
//! A filter's graph is evaluated into the copies of its source it draws:
//! each a layer over the filter region, its content the group's (recolored
//! for `SourceAlpha` or a flood composited `in` it, shifted by offsets),
//! blurred, recolored by a color matrix or a linear component transfer and
//! blended, beside flood rects; blur, offset, flood, merge, blend, color
//! matrix, drop shadow and `over`/`in` composites lower this way, staying
//! sharp at any scale. Any other graph is evaluated on the CPU
//! (`filter_raster`): its content is rasterized at [`FILTER_SCALE`] pixels a
//! document pixel (coarser where the region would pass
//! [`FILTER_MAX_PIXELS`]), the graph run over those pixels, and the result
//! drawn as one image over the filter region, its raster among the scene's.
//!
//! An image is decoded once into the scene's rasters ([`SvgScene::images`])
//! and drawn as an image primitive among the paths, whose texture's index
//! names its raster until the asset table hands it a texture: placed by its
//! transform's scale and turn (a skewed one fills the box it would cover),
//! cut to its clip region's box, faded and shifted with its group. Text is
//! skipped.

use viso_math::{Point as MPoint, Rect};

use crate::asset::{
    AssetBytes, AssetError, AssetFormat, AssetKind, DecodedAsset, RasterImage, decode_raster_asset,
};

pub use viso_svg::{Resources, SvgError, tree};

/// A parsed SVG document lowered to a retained primitive scene.
///
/// `prims` is in document paint order (a group's children after the group's
/// earlier siblings), ready to hand to the renderer or cache as Render IR.
/// `size` is the document's intrinsic size in its user-space units (the resolved
/// `width`/`height`, i.e. the `viewBox` mapped through any outer dimensions),
/// the natural layout box for the asset.
#[derive(Debug, Clone, PartialEq)]
pub struct SvgScene {
    /// The lowered primitives, in paint order. An image's texture index
    /// names its raster in `images`.
    pub prims: Vec<Primitive>,
    /// The images its image primitives draw, decoded.
    pub images: Vec<Arc<RasterImage>>,
    /// Intrinsic document size `(width, height)` in user-space units.
    pub size: (f32, f32),
}

impl SvgScene {
    /// Axis-aligned bounding box of all drawable content, in the same
    /// physical-pixel space as [`size`](Self::size), or `None` when the scene
    /// has no lowered paths (an empty document, or the gradient/pattern-only
    /// paints this round skips).
    ///
    /// Distinct from `size`, which is the *document* box: this is a box
    /// over every path's baked anchor and Bézier control points. Including the
    /// control points makes it a conservative bound — the control hull contains
    /// the curve, so a bulging curve is never under-reported. The fold runs
    /// through [`viso_math::point_bounds`] over one contiguous point array, the
    /// SIMD-accelerated min/max reduction; the strided post-stroke
    /// `geo_bounds` fold in the renderer stays scalar and points contiguous
    /// callers such as this one here.
    pub fn content_bounds(&self) -> Option<Rect> {
        let mut pts: Vec<MPoint> = Vec::new();
        for prim in &self.prims {
            if let Primitive::Path(path) = prim {
                for cmd in &path.cmds {
                    match *cmd {
                        PathCmd::MoveTo(p) | PathCmd::LineTo(p) => {
                            pts.push(MPoint::new(p.x, p.y));
                        }
                        PathCmd::QuadTo(c, p) => {
                            pts.push(MPoint::new(c.x, c.y));
                            pts.push(MPoint::new(p.x, p.y));
                        }
                        PathCmd::CubicTo(c0, c1, p) => {
                            pts.push(MPoint::new(c0.x, c0.y));
                            pts.push(MPoint::new(c1.x, c1.y));
                            pts.push(MPoint::new(p.x, p.y));
                        }
                        PathCmd::Close => {}
                    }
                }
            }
        }
        if pts.is_empty() {
            return None;
        }
        Some(viso_math::point_bounds(&pts))
    }
}

impl SvgScene {
    /// The scene as a vector asset: its paths and its document size, which
    /// [`VectorScene::place`](crate::asset::VectorScene::place) stretches
    /// into a node's box.
    pub fn into_vector(self) -> crate::asset::VectorScene {
        crate::asset::VectorScene::of_primitives(self.prims, [self.size.0, self.size.1])
            .with_rasters(self.images)
    }
}

/// Decodes an asset by the format its bytes are in: a PNG or JPEG to a
/// raster, an SVG to a vector scene, and an image the build converted to a
/// raster whose texels it borrows from `bytes`.
///
/// # Errors
///
/// Bytes in no asset format, or that their decoder refuses.
pub fn decode_asset(bytes: &AssetBytes) -> Result<DecodedAsset, AssetError> {
    if viso_image::texture::is_texture(bytes) {
        return decode_raster_asset(bytes).map(DecodedAsset::Raster);
    }
    let format = AssetFormat::sniff(bytes).ok_or(AssetError::Format)?;
    match format.kind() {
        AssetKind::Raster => decode_raster_asset(bytes).map(DecodedAsset::Raster),
        AssetKind::Vector => parse_svg(bytes)
            .map(|scene| DecodedAsset::Vector(scene.into_vector()))
            .map_err(|error| AssetError::Decode(error.to_string())),
        AssetKind::Video | AssetKind::Model | AssetKind::Audio | AssetKind::Look => {
            Err(AssetError::Kind(format))
        }
    }
}

/// Parse SVG `bytes` and lower them to a retained [`SvgScene`].
///
/// A synchronous CPU pass: parse with [`viso_svg::parse`], then walk the tree
/// depth-first in paint order, emitting one [`Primitive::Path`] per solid
/// filled/stroked path. Curves are kept as `Path` curve commands (the
/// tessellator flattens them); the accumulated transform is baked into every
/// coordinate. Paths with no solid paint we can represent are skipped.
pub fn parse_svg(bytes: &[u8]) -> Result<SvgScene, SvgError> {
    Ok(SvgAnimation::parse(bytes)?.scene_at(0.0))
}

/// [`parse_svg`], the document's external resources (an `<image href>`, a
/// `<use>` of another file) read through the host's `resources`.
///
/// # Errors
///
/// Bytes that are not a valid SVG document.
pub fn parse_svg_with(
    bytes: &[u8],
    resources: &dyn viso_svg::Resources,
) -> Result<SvgScene, SvgError> {
    Ok(SvgAnimation::parse_with(bytes, resources)?.scene_at(0.0))
}

/// A parsed SVG document whose SMIL animations play: parsed once, lowered
/// at any time ([`scene_at`](Self::scene_at)) with every animation sampled
/// there, so a frame clock drives it without parsing again.
#[derive(Debug, Clone)]
pub struct SvgAnimation {
    tree: tree::Tree,
    /// When its last animation ends, if one does; infinite when one runs on.
    end: Option<f32>,
    /// Its images, decoded the first time a scene draws them.
    decoded: Arc<std::sync::Mutex<Decoded>>,
}

/// What a document's lowerings keep between them: its images decoded, by
/// the bytes they were decoded from, and the filters last evaluated on the
/// CPU.
#[derive(Debug, Default)]
struct Decoded {
    images: Vec<DecodedImage>,
    filtered: Vec<Evaluated>,
    /// The noise lattices its filters read, by seed.
    lattices: Vec<(i32, Arc<RasterImage>)>,
    /// The transfer tables its filters read.
    tables: Vec<Arc<RasterImage>>,
}

/// An image's bytes and what they decode to, if anything.
type DecodedImage = (Arc<Vec<u8>>, Option<Arc<RasterImage>>);

/// A filter evaluated on the CPU, kept for a lowering that filters the same
/// content the same way (a still part of an animated document).
#[derive(Debug)]
struct Evaluated {
    filter: Arc<svg::Filter>,
    ts: svg::Affine2,
    view: Rect,
    content: Vec<Primitive>,
    /// The rasters `content`'s images draw, by index.
    rasters: Vec<Arc<RasterImage>>,
    /// What it drew and where; `None` for nothing.
    result: Option<(Arc<RasterImage>, Rect)>,
}

/// The most raster bytes the evaluated filters keep.
const KEPT_FILTER_BYTES: u64 = 64 << 20;

impl Decoded {
    fn keep(&mut self, evaluated: Evaluated) {
        self.filtered.push(evaluated);
        let bytes = |e: &Evaluated| e.result.as_ref().map_or(0, |(r, _)| r.texture_bytes());
        while self.filtered.len() > 1
            && self.filtered.iter().map(bytes).sum::<u64>() > KEPT_FILTER_BYTES
        {
            self.filtered.remove(0);
        }
    }

    /// The image `kind`'s bytes decode to, once; `None` where they do not.
    fn get(&mut self, kind: &svg::ImageKind) -> Option<Arc<RasterImage>> {
        let bytes = match kind {
            svg::ImageKind::Png(b)
            | svg::ImageKind::Jpeg(b)
            | svg::ImageKind::Gif(b)
            | svg::ImageKind::Webp(b) => b,
        };
        // Each drawing of an image decodes its URL into bytes of its own.
        if let Some((_, image)) = self
            .images
            .iter()
            .find(|(b, _)| Arc::ptr_eq(b, bytes) || b == bytes)
        {
            return image.clone();
        }
        let image = crate::asset::decode_raster(bytes).ok().map(Arc::new);
        self.images.push((Arc::clone(bytes), image.clone()));
        image
    }
}

impl SvgAnimation {
    /// Parse SVG `bytes`, keeping their animations.
    ///
    /// # Errors
    ///
    /// Bytes that are not a valid SVG document.
    pub fn parse(bytes: &[u8]) -> Result<SvgAnimation, SvgError> {
        Ok(SvgAnimation::of(viso_svg::parse(bytes)?))
    }

    /// [`parse`](Self::parse), the document's external resources read
    /// through the host's `resources`.
    ///
    /// # Errors
    ///
    /// Bytes that are not a valid SVG document.
    pub fn parse_with(
        bytes: &[u8],
        resources: &dyn viso_svg::Resources,
    ) -> Result<SvgAnimation, SvgError> {
        Ok(SvgAnimation::of(viso_svg::parse_with(bytes, resources)?))
    }

    /// `tree`, its animations kept.
    fn of(tree: tree::Tree) -> SvgAnimation {
        let mut end: Option<f32> = None;
        visit_groups(&tree.root, &mut |g| {
            for a in &g.animations {
                let e = a.end();
                end = Some(end.map_or(e, |x: f32| x.max(e)));
            }
        });
        SvgAnimation {
            tree,
            end,
            decoded: Arc::default(),
        }
    }

    /// Whether it animates at all.
    pub fn is_animated(&self) -> bool {
        self.end.is_some()
    }

    /// When it stops changing, in seconds: `None` for a still document,
    /// infinite for one that loops or holds an animation on indefinitely.
    pub fn duration(&self) -> Option<f32> {
        self.end
    }

    /// Its intrinsic size.
    pub fn size(&self) -> (f32, f32) {
        self.tree.size
    }

    /// The document as it shows `seconds` into its timeline.
    pub fn scene_at(&self, seconds: f32) -> SvgScene {
        let mut decoded = self.decoded.lock().unwrap_or_else(|e| e.into_inner());
        let (prims, images) = lower_tree_at(&self.tree, seconds, &mut decoded);
        SvgScene {
            prims,
            images,
            size: self.tree.size,
        }
    }
}

fn visit_groups(g: &svg::Group, f: &mut dyn FnMut(&svg::Group)) {
    f(g);
    for c in &g.children {
        if let svg::Node::Group(inner) = c {
            visit_groups(inner, f);
        }
    }
}

use std::sync::Arc;

use crate::blend::Blend;
use crate::color_effect::{ColorEffect, ColorMatrix, Lookup};
use crate::layer_filter::{Displace, LayerFilter, Turbulence};
use crate::path::{BoolOp, FillRule, OffsetJoin, boolean, stroke_outline};
use crate::primitive::{
    DashPattern, GradientPaint, GradientStop, ImageDraw, LayerClip, LineCap, LineJoin, Path,
    PathCmd, PathPaint, Point, Primitive, Rgba, Stroke, StrokeAlign,
};
use viso_gpu::{AddressMode, FilterMode, SamplerDesc, TextureId};
use viso_math::{ExtendMode, InterpolationSpace, Srgb};

use viso_svg::tree as svg;

mod filter_raster;
mod text;

pub use text::{SvgFace, TextResources};
pub use viso_svg::{FontQuery, ShapedGlyph, ShapedText};

/// Lower every representable path of `tree` as it shows at `time`
/// seconds, in paint order.
fn lower_tree_at(
    tree: &svg::Tree,
    time: f32,
    decoded: &mut Decoded,
) -> (Vec<Primitive>, Vec<Arc<RasterImage>>) {
    let mut prims = Vec::new();
    let mut images = Images {
        decoded,
        used: Vec::new(),
    };
    let mut cx = Walk {
        time,
        view: Rect::new(0.0, 0.0, tree.size.0, tree.size.1),
        out: &mut prims,
        images: &mut images,
    };
    walk_group(&tree.root, &svg::Affine2::IDENTITY, 1.0, None, &mut cx);
    (prims, images.used)
}

/// The images a lowering draws: decoded once, each numbered the first time
/// it is drawn.
struct Images<'a> {
    decoded: &'a mut Decoded,
    used: Vec<Arc<RasterImage>>,
}

impl Images<'_> {
    fn index(&mut self, kind: &svg::ImageKind) -> Option<u32> {
        let image = self.decoded.get(kind)?;
        let at = match self.used.iter().position(|u| Arc::ptr_eq(u, &image)) {
            Some(at) => at,
            None => {
                self.used.push(image);
                self.used.len() - 1
            }
        };
        Some(at as u32)
    }

    /// `image`, numbered as a raster of its own.
    fn push(&mut self, image: Arc<RasterImage>) -> u32 {
        self.used.push(image);
        (self.used.len() - 1) as u32
    }

    /// `image`'s number, numbering it the first time.
    fn numbered(&mut self, image: Arc<RasterImage>) -> u32 {
        match self.used.iter().position(|u| Arc::ptr_eq(u, &image)) {
            Some(at) => at as u32,
            None => self.push(image),
        }
    }

    /// The number of the lattice of `seed`, made once a document.
    fn lattice(&mut self, seed: i32) -> u32 {
        let image = match self.decoded.lattices.iter().find(|(s, _)| *s == seed) {
            Some((_, image)) => Arc::clone(image),
            None => {
                let image = Arc::new(crate::layer_filter::noise_lattice(seed));
                self.decoded.lattices.push((seed, Arc::clone(&image)));
                image
            }
        };
        self.numbered(image)
    }

    /// The number of the table of `funcs`, made once a document.
    fn table(&mut self, funcs: &[svg::TransferFunc; 4]) -> u32 {
        let table = crate::layer_filter::lookup_table(|c, v| filter_raster::transfer(&funcs[c], v));
        let image = match self
            .decoded
            .tables
            .iter()
            .find(|t| t.texels[..] == table.texels[..])
        {
            Some(image) => Arc::clone(image),
            None => {
                let image = Arc::new(table);
                self.decoded.tables.push(Arc::clone(&image));
                image
            }
        };
        self.numbered(image)
    }
}

/// What a walk carries: the time it samples animations at, the document's
/// box, where its primitives go and the images they draw.
struct Walk<'a, 'd> {
    time: f32,
    view: Rect,
    out: &'a mut Vec<Primitive>,
    images: &'a mut Images<'d>,
}

/// `path` as `animations` show it at `time`.
fn animated_path(path: &svg::Path, animations: &[Arc<svg::Animation>], time: f32) -> svg::Path {
    let mut p = path.clone();
    for a in animations {
        match a.target {
            svg::AnimTarget::FillOpacity => {
                if let (Some(f), Some(v)) = (&mut p.fill, a.number(time)) {
                    f.opacity = v.clamp(0.0, 1.0);
                }
            }
            svg::AnimTarget::StrokeOpacity => {
                if let (Some(s), Some(v)) = (&mut p.stroke, a.number(time)) {
                    s.opacity = v.clamp(0.0, 1.0);
                }
            }
            svg::AnimTarget::StrokeWidth => {
                if let (Some(s), Some(v)) = (&mut p.stroke, a.number(time)) {
                    s.width = v.max(0.0);
                }
            }
            svg::AnimTarget::Fill => {
                if let (Some(f), Some(c)) = (&mut p.fill, a.color(time)) {
                    f.paint = svg::Paint::Color(c);
                }
            }
            svg::AnimTarget::Stroke => {
                if let (Some(s), Some(c)) = (&mut p.stroke, a.color(time)) {
                    s.paint = svg::Paint::Color(c);
                }
            }
            svg::AnimTarget::Data => {
                if let Some(d) = a.path(time) {
                    p.data = d;
                }
            }
            svg::AnimTarget::Opacity | svg::AnimTarget::Transform(_) => {}
        }
    }
    p
}

/// How finely clipped geometry is flattened, in document pixels.
const CUT_TOLERANCE: f32 = 0.1;

/// The most pattern tiles one shape is painted with.
const MAX_TILES: usize = 4096;

/// A clip region in document space: loops that fill alike under either
/// rule.
type Region = Vec<PathCmd>;

/// Whether `region` holds everything `cmds` reaches, `reach` past their
/// points: `region` one convex loop of straight edges with the box around
/// the points (curves keep inside their control points) inside it.
fn holds(region: &Region, cmds: &[PathCmd], reach: f32) -> bool {
    let (mut lo, mut hi) = ([f32::MAX; 2], [f32::MIN; 2]);
    let mut grow = |p: &Point| {
        lo = [lo[0].min(p.x), lo[1].min(p.y)];
        hi = [hi[0].max(p.x), hi[1].max(p.y)];
    };
    for cmd in cmds {
        match cmd {
            PathCmd::MoveTo(p) | PathCmd::LineTo(p) => grow(p),
            PathCmd::QuadTo(c, p) => {
                grow(c);
                grow(p);
            }
            PathCmd::CubicTo(c1, c2, p) => {
                grow(c1);
                grow(c2);
                grow(p);
            }
            PathCmd::Close => {}
        }
    }
    if !(lo[0] <= hi[0] && lo[1] <= hi[1] && reach.is_finite()) {
        return false;
    }
    let (lo, hi) = (
        [lo[0] - reach, lo[1] - reach],
        [hi[0] + reach, hi[1] + reach],
    );
    let mut points = Vec::with_capacity(region.len());
    for (i, cmd) in region.iter().enumerate() {
        match *cmd {
            PathCmd::MoveTo(p) if i == 0 => points.push(p),
            PathCmd::LineTo(p) if i > 0 => points.push(p),
            PathCmd::Close if i + 1 == region.len() => {}
            _ => return false,
        }
    }
    if points.len() > 1 && points.first() == points.last() {
        points.pop();
    }
    let n = points.len();
    if n < 3 {
        return false;
    }
    let area: f32 = (0..n)
        .map(|i| {
            let (a, b) = (points[i], points[(i + 1) % n]);
            a.x * b.y - b.x * a.y
        })
        .sum();
    if area == 0.0 || !area.is_finite() {
        return false;
    }
    let side = area.signum();
    let corners = [
        (lo[0], lo[1]),
        (hi[0], lo[1]),
        (hi[0], hi[1]),
        (lo[0], hi[1]),
    ];
    (0..n).all(|i| {
        let (a, b, c) = (points[i], points[(i + 1) % n], points[(i + 2) % n]);
        let (ex, ey) = (b.x - a.x, b.y - a.y);
        // Convex: every turn the same way (or none).
        let turn = ex * (c.y - b.y) - ey * (c.x - b.x);
        turn * side >= 0.0
            && corners
                .iter()
                .all(|&(x, y)| (ex * (y - a.y) - ey * (x - a.x)) * side >= 0.0)
    })
}

fn intersect(a: &Region, b: &Region) -> Region {
    boolean(
        a,
        FillRule::NonZero,
        b,
        FillRule::NonZero,
        BoolOp::Intersect,
        CUT_TOLERANCE,
    )
}

fn rule(r: svg::FillRule) -> FillRule {
    match r {
        svg::FillRule::NonZero => FillRule::NonZero,
        svg::FillRule::EvenOdd => FillRule::EvenOdd,
    }
}

/// The region a clip path keeps, under `ts`: its children's fills unioned,
/// cut by its own clip path; `None` for one that keeps nothing.
fn clip_region(clip: &svg::ClipPath, ts: &svg::Affine2) -> Region {
    let ts = ts.pre_concat(&clip.transform);
    let region = clip_fills(&clip.root, &ts);
    match &clip.clip_path {
        Some(inner) => intersect(&region, &clip_region(inner, &ts)),
        None => region,
    }
}

/// The fills of a clip path's `group` under `parent`, unioned; a child group
/// with a clip path of its own keeps only what that clip path keeps of it.
fn clip_fills(group: &svg::Group, parent: &svg::Affine2) -> Region {
    let ts = parent.pre_concat(&group.transform);
    let mut region: Region = Vec::new();
    for node in &group.children {
        let (part, r) = match node {
            svg::Node::Group(g) => {
                let mut part = clip_fills(g, &ts);
                if let Some(cp) = &g.clip_path {
                    part = intersect(&part, &clip_region(cp, &ts.pre_concat(&g.transform)));
                }
                (part, svg::FillRule::NonZero)
            }
            svg::Node::Path(p) => (
                lower_geometry(&p.data, &ts),
                p.fill.as_ref().map_or(svg::FillRule::NonZero, |f| f.rule),
            ),
            svg::Node::Image(_) => continue,
        };
        region = boolean(
            &region,
            FillRule::NonZero,
            &part,
            rule(r),
            BoolOp::Union,
            CUT_TOLERANCE,
        );
    }
    region
}

/// The rectangle `x y w h` under `ts`.
fn lower_rect(x: f32, y: f32, w: f32, h: f32, ts: &svg::Affine2) -> Region {
    let at = |px: f32, py: f32| {
        let q = ts.transform_point(svg::Vec2::new(px, py));
        Point::new(q.x, q.y)
    };
    vec![
        PathCmd::MoveTo(at(x, y)),
        PathCmd::LineTo(at(x + w, y)),
        PathCmd::LineTo(at(x + w, y + h)),
        PathCmd::LineTo(at(x, y + h)),
        PathCmd::Close,
    ]
}

/// Depth-first walk of a tree group, appending lowered primitives in paint
/// order. `parent` is the accumulated transform, `opacity` the accumulated
/// group opacity and `clip` the region kept above this group.
fn walk_group(
    group: &svg::Group,
    parent: &svg::Affine2,
    opacity: f32,
    clip: Option<&Region>,
    cx: &mut Walk<'_, '_>,
) {
    let (mut transform, mut own) = (group.transform, group.opacity);
    for a in &group.animations {
        match a.target {
            svg::AnimTarget::Transform(_) => {
                if let Some(m) = a.transform(cx.time) {
                    transform = if a.additive {
                        transform.pre_concat(&m)
                    } else {
                        m
                    };
                }
            }
            svg::AnimTarget::Opacity => {
                if let Some(v) = a.number(cx.time) {
                    own = v.clamp(0.0, 1.0);
                }
            }
            _ => {}
        }
    }
    let ts = parent.pre_concat(&transform);
    let fade = opacity * own;
    if fade <= 0.0 {
        return;
    }
    let mut kept: Option<Region> = clip.cloned();
    if let Some(cp) = &group.clip_path {
        let region = clip_region(cp, &ts);
        kept = Some(match kept {
            Some(k) => intersect(&k, &region),
            None => region,
        });
    }
    if let Some(mask) = &group.mask {
        let r = mask.rect;
        let rect = lower_rect(r.x, r.y, r.w, r.h, &ts);
        kept = Some(match kept {
            Some(k) => intersect(&k, &rect),
            None => rect,
        });
    }
    // Clipped to nothing: nothing under it draws.
    if kept.as_ref().is_some_and(Vec::is_empty) {
        return;
    }
    let clip = kept.as_ref();
    let paints = group.animations.iter().any(|a| {
        !matches!(
            a.target,
            svg::AnimTarget::Opacity | svg::AnimTarget::Transform(_)
        )
    });
    // Its children as a run of their own, so the group's effects wrap it.
    let mut content = Vec::new();
    {
        let mut sub = Walk {
            time: cx.time,
            view: cx.view,
            out: &mut content,
            images: &mut *cx.images,
        };
        for node in &group.children {
            match node {
                svg::Node::Group(g) => walk_group(g, &ts, 1.0, clip, &mut sub),
                svg::Node::Path(p) if paints => {
                    let p = animated_path(p, &group.animations, cx.time);
                    lower_path(&p, &ts, 1.0, clip, &mut sub);
                }
                svg::Node::Path(p) => lower_path(p, &ts, 1.0, clip, &mut sub),
                svg::Node::Image(image) => lower_image(image, &ts, clip, &mut sub),
            }
        }
    }
    // A filter draws over its region whatever its content: a flood fills
    // an empty group's.
    if content.is_empty() && group.filters.is_empty() {
        return;
    }
    for filter in &group.filters {
        if let Some(filtered) = filtered(&content, filter, &ts, cx.images)
            .or_else(|| raster_filtered(&content, filter, &ts, cx))
        {
            content = filtered;
        }
    }
    if content.is_empty() {
        return;
    }
    if let Some(mask) = &group.mask {
        content = masked(content, mask, &ts, cx.view, cx.time, cx.images);
        if content.is_empty() {
            return;
        }
    }
    let blend = blend_of(group.blend_mode);
    if fade < 1.0 && blend == Blend::SrcOver && !group.isolate && foldable(&content) {
        for prim in &mut content {
            match prim {
                Primitive::Path(path) => fade_path(path, fade),
                Primitive::Image(draw) => draw.tint.a *= fade,
                _ => {}
            }
        }
    } else if fade < 1.0 || blend != Blend::SrcOver || group.isolate {
        let Some(bounds) = bounds_of(&content) else {
            return;
        };
        content = layered(content, bounds, fade, blend, group.isolate);
    }
    cx.out.extend(content);
}

/// `image` drawn under `ts`, cut to the box of `clip`.
fn lower_image(
    image: &svg::Image,
    ts: &svg::Affine2,
    clip: Option<&Region>,
    cx: &mut Walk<'_, '_>,
) {
    let Some(index) = cx.images.index(&image.kind) else {
        return;
    };
    let r = image.view_rect;
    let at = |x: f32, y: f32| Point::new(ts.a * x + ts.c * y + ts.e, ts.b * x + ts.d * y + ts.f);
    let centre = at(r.x + r.w * 0.5, r.y + r.h * 0.5);
    let (sx, sy) = (ts.a.hypot(ts.b), ts.c.hypot(ts.d));
    if sx * sy <= 0.0 || r.w <= 0.0 || r.h <= 0.0 {
        return;
    }
    // A turn and a scale along each axis keep it a turned rect; a skew draws
    // it in the box it would cover.
    let skewed = (ts.a * ts.c + ts.b * ts.d).abs() > 1e-4 * sx * sy;
    let (w, h, turn) = if skewed {
        let corners = [
            at(r.x, r.y),
            at(r.x + r.w, r.y),
            at(r.x, r.y + r.h),
            at(r.x + r.w, r.y + r.h),
        ];
        let (x0, x1) = corners.iter().fold((f32::MAX, f32::MIN), |(lo, hi), p| {
            (lo.min(p.x), hi.max(p.x))
        });
        let (y0, y1) = corners.iter().fold((f32::MAX, f32::MIN), |(lo, hi), p| {
            (lo.min(p.y), hi.max(p.y))
        });
        (x1 - x0, y1 - y0, 0.0)
    } else {
        (r.w * sx, r.h * sy, ts.b.atan2(ts.a))
    };
    // A mirrored transform reads the image the other way across.
    let uv = if ts.a * ts.d - ts.b * ts.c < 0.0 {
        Rect {
            x: 1.0,
            y: 0.0,
            w: -1.0,
            h: 1.0,
        }
    } else {
        Rect {
            x: 0.0,
            y: 0.0,
            w: 1.0,
            h: 1.0,
        }
    };
    let draw = Primitive::Image(ImageDraw {
        rect: Rect {
            x: centre.x - w * 0.5,
            y: centre.y - h * 0.5,
            w,
            h,
        },
        uv,
        tint: Rgba::new(1.0, 1.0, 1.0, 1.0),
        texture: TextureId::new(index),
        sampler: SamplerDesc {
            filter: if image.pixelated {
                FilterMode::Nearest
            } else {
                FilterMode::Linear
            },
            address: AddressMode::ClampToEdge,
        },
        mask: None,
        turn,
    });
    match clip {
        Some(region) => {
            let Some(clip) = region_box(region) else {
                return;
            };
            cx.out
                .extend(layered(vec![draw], clip, 1.0, Blend::SrcOver, false));
        }
        None => cx.out.push(draw),
    }
}

/// The box an image draws in, turned or not.
fn image_bounds(draw: &ImageDraw) -> Rect {
    let r = draw.rect;
    if draw.turn == 0.0 {
        return r;
    }
    let (sin, cos) = draw.turn.sin_cos();
    let (w, h) = (
        (r.w * cos).abs() + (r.h * sin).abs(),
        (r.w * sin).abs() + (r.h * cos).abs(),
    );
    Rect {
        x: r.x + (r.w - w) * 0.5,
        y: r.y + (r.h - h) * 0.5,
        w,
        h,
    }
}

/// The most parts a translucent group takes its opacity into rather than
/// drawing as a layer.
const MOST_FOLDED: usize = 16;

/// Whether a run's opacity can go into its parts' paints: a few paths, none
/// both filled and stroked, no two whose boxes meet.
fn foldable(content: &[Primitive]) -> bool {
    if content.len() > MOST_FOLDED {
        return false;
    }
    let mut boxes: Vec<Rect> = Vec::with_capacity(content.len());
    for prim in content {
        let b = match prim {
            Primitive::Path(path) => {
                if path.fill.is_some() && path.stroke.is_some() {
                    return false;
                }
                path_bounds(path)
            }
            Primitive::Image(draw) => Some(image_bounds(draw)),
            _ => return false,
        };
        let Some(b) = b else {
            continue;
        };
        if boxes
            .iter()
            .any(|o| o.x < b.x + b.w && b.x < o.x + o.w && o.y < b.y + b.h && b.y < o.y + o.h)
        {
            return false;
        }
        boxes.push(b);
    }
    true
}

/// `path`'s paints at `fade` of their alpha.
fn fade_path(path: &mut Path, fade: f32) {
    if let Some(f) = &mut path.fill {
        f.a *= fade;
    }
    if let Some(s) = &mut path.stroke {
        s.color.a *= fade;
    }
}

/// The box a path's anchors and controls span, grown by its stroke.
fn path_bounds(path: &Path) -> Option<Rect> {
    let (mut lo, mut hi) = ([f32::MAX; 2], [f32::MIN; 2]);
    let mut take = |p: Point| {
        lo = [lo[0].min(p.x), lo[1].min(p.y)];
        hi = [hi[0].max(p.x), hi[1].max(p.y)];
    };
    for cmd in &path.cmds {
        match *cmd {
            PathCmd::MoveTo(p) | PathCmd::LineTo(p) => take(p),
            PathCmd::QuadTo(c, p) => {
                take(c);
                take(p);
            }
            PathCmd::CubicTo(a, b, p) => {
                take(a);
                take(b);
                take(p);
            }
            PathCmd::Close => {}
        }
    }
    if lo[0] > hi[0] {
        return None;
    }
    // A miter reaches past half the width; twice it covers the usual limit.
    let grow = path
        .stroke
        .as_ref()
        .map_or(0.0, |s| s.width * 0.5 * s.miter_limit.clamp(1.0, 4.0));
    Some(Rect {
        x: lo[0] - grow,
        y: lo[1] - grow,
        w: hi[0] - lo[0] + 2.0 * grow,
        h: hi[1] - lo[1] + 2.0 * grow,
    })
}

/// The box a run draws within: its paths' and its layers' clips.
fn bounds_of(content: &[Primitive]) -> Option<Rect> {
    let mut out: Option<Rect> = None;
    let mut depth = 0u32;
    for prim in content {
        let b = match prim {
            Primitive::Layer(l) => {
                depth += 1;
                if depth > 1 {
                    continue;
                }
                Some(l.clip)
            }
            Primitive::LayerEnd => {
                depth = depth.saturating_sub(1);
                continue;
            }
            Primitive::Path(path) if depth == 0 => path_bounds(path),
            Primitive::Image(draw) if depth == 0 => Some(image_bounds(draw)),
            _ => continue,
        };
        if let Some(b) = b {
            out = Some(match out {
                Some(o) => {
                    let (x, y) = (o.x.min(b.x), o.y.min(b.y));
                    Rect {
                        x,
                        y,
                        w: (o.x + o.w).max(b.x + b.w) - x,
                        h: (o.y + o.h).max(b.y + b.h) - y,
                    }
                }
                None => b,
            });
        }
    }
    out
}

/// The box `region` (a lowered rect) spans.
fn region_box(region: &Region) -> Option<Rect> {
    bounds_of(&[filled(region.clone(), Rgba::new(0.0, 0.0, 0.0, 1.0), None)])
}

/// `content` in a layer over `clip`: composited at `opacity` by `blend`,
/// drawn offscreen alone where `isolate`.
fn layered(
    content: Vec<Primitive>,
    clip: Rect,
    opacity: f32,
    blend: Blend,
    isolate: bool,
) -> Vec<Primitive> {
    let mut out = Vec::with_capacity(content.len() + 4);
    out.push(Primitive::Layer(LayerClip {
        clip,
        opacity,
        blur_sigma: 0.0,
        backdrop_sigma: 0.0,
    }));
    if blend != Blend::SrcOver {
        out.push(Primitive::Blend(blend));
    }
    if isolate {
        out.push(Primitive::Isolate);
    }
    out.extend(content);
    out.push(Primitive::LayerEnd);
    out
}

/// The renderer's blend for a tree blend mode.
fn blend_of(mode: svg::BlendMode) -> Blend {
    use svg::BlendMode as M;
    match mode {
        M::Normal => Blend::SrcOver,
        M::Multiply => Blend::Multiply,
        M::Screen => Blend::Screen,
        M::Overlay => Blend::Overlay,
        M::Darken => Blend::Darken,
        M::Lighten => Blend::Lighten,
        M::ColorDodge => Blend::ColorDodge,
        M::ColorBurn => Blend::ColorBurn,
        M::HardLight => Blend::HardLight,
        M::SoftLight => Blend::SoftLight,
        M::Difference => Blend::Difference,
        M::Exclusion => Blend::Exclusion,
        M::Hue => Blend::Hue,
        M::Saturation => Blend::Saturation,
        M::Color => Blend::Color,
        M::Luminosity => Blend::Luminosity,
    }
}

/// Luminance as alpha, the color dropped: a luminance mask's content, drawn
/// over black, turned into the coverage it lets through.
const LUMINANCE_TO_ALPHA: ColorMatrix = ColorMatrix {
    rows: [
        [0.0, 0.0, 0.0, 0.0, 0.0],
        [0.0, 0.0, 0.0, 0.0, 0.0],
        [0.0, 0.0, 0.0, 0.0, 0.0],
        [0.2125, 0.7154, 0.0721, 0.0, 0.0],
    ],
};

/// `content` under `mask` (under `ts`): drawn isolated over the mask's
/// rect, its mask content composited `in` it as coverage; nothing for a
/// mask that draws nothing.
fn masked(
    content: Vec<Primitive>,
    mask: &svg::Mask,
    ts: &svg::Affine2,
    view: Rect,
    time: f32,
    images: &mut Images<'_>,
) -> Vec<Primitive> {
    let r = mask.rect;
    let rect = lower_rect(r.x, r.y, r.w, r.h, ts);
    let Some(clip) = region_box(&rect) else {
        return Vec::new();
    };
    let mut coverage = Vec::new();
    walk_group(
        &mask.root,
        ts,
        1.0,
        Some(&rect),
        &mut Walk {
            time,
            view,
            out: &mut coverage,
            images: &mut *images,
        },
    );
    if let Some(inner) = &mask.mask {
        coverage = masked(coverage, inner, ts, view, time, images);
    }
    if coverage.is_empty() {
        return Vec::new();
    }
    let mut out = Vec::with_capacity(content.len() + coverage.len() + 8);
    out.push(Primitive::Layer(LayerClip {
        clip,
        opacity: 1.0,
        blur_sigma: 0.0,
        backdrop_sigma: 0.0,
    }));
    out.push(Primitive::Isolate);
    out.extend(content);
    out.push(Primitive::Layer(LayerClip {
        clip,
        opacity: 1.0,
        blur_sigma: 0.0,
        backdrop_sigma: 0.0,
    }));
    out.push(Primitive::Blend(Blend::DstIn));
    if mask.kind == svg::MaskType::Luminance {
        out.push(Primitive::ColorEffect(Box::new(ColorEffect::ColorMatrix(
            LUMINANCE_TO_ALPHA,
        ))));
        out.push(filled(rect, Rgba::new(0.0, 0.0, 0.0, 1.0), None));
    }
    out.extend(coverage);
    out.push(Primitive::LayerEnd);
    out.push(Primitive::LayerEnd);
    out
}

/// One thing a filter's result draws: its source again, or a flood.
#[derive(Debug, Clone, PartialEq)]
enum FilterDraw {
    /// `source`, every paint `color` (its alpha scaled by the part's) where
    /// recolored, shifted by `offset` (user space), through `stages`, blurred
    /// by `sigma` (user space), recolored by `recolor` in order, composited
    /// by `blend`.
    Copy {
        source: Source,
        color: Option<Rgba>,
        offset: [f32; 2],
        stages: Vec<Stage>,
        sigma: f32,
        recolor: Vec<Recolor>,
        blend: Blend,
    },
    /// `color` over `region` (user space).
    Flood {
        color: Rgba,
        region: viso_svg::tree::Rect,
        blend: Blend,
    },
}

/// What a filter draw paints before its stages.
#[derive(Debug, Clone, Copy, PartialEq)]
enum Source {
    /// The group's content.
    Content,
    /// A white box over a region (user space), for a noise to color.
    Region(viso_svg::tree::Rect),
}

/// Turbulence as a filter asks for it, in user space.
#[derive(Debug, Clone, Copy, PartialEq)]
struct Noise {
    seed: i32,
    frequency: [f32; 2],
    octaves: u32,
    fractal: bool,
    stitch: Option<viso_svg::tree::Rect>,
    /// Its values are sRGB-encoded.
    srgb: bool,
    /// How far what it colors has moved since (user space).
    offset: [f32; 2],
}

/// A filter stage over what a draw paints, before its blur.
#[derive(Debug, Clone, Copy, PartialEq)]
enum Stage {
    Morphology {
        radius: [f32; 2],
        dilate: bool,
    },
    Noise(Noise),
    Displace {
        noise: Noise,
        scale: f32,
        channels: [u8; 2],
        srgb: bool,
    },
}

/// A recolor after a draw's blur.
#[derive(Debug, Clone, PartialEq)]
enum Recolor {
    Matrix(ColorMatrix),
    /// Each channel through its transfer function, on sRGB-encoded color
    /// where `encoded`.
    Table {
        funcs: Box<[svg::TransferFunc; 4]>,
        encoded: bool,
    },
}

impl FilterDraw {
    const SOURCE: FilterDraw = FilterDraw::Copy {
        source: Source::Content,
        color: None,
        offset: [0.0; 2],
        stages: Vec::new(),
        sigma: 0.0,
        recolor: Vec::new(),
        blend: Blend::SrcOver,
    };

    fn blended(mut self, mode: Blend) -> FilterDraw {
        match &mut self {
            FilterDraw::Copy { blend, .. } | FilterDraw::Flood { blend, .. } => *blend = mode,
        }
        self
    }

    /// Recolored by `m`: a color it paints in directly, else its matrix.
    fn through(mut self, m: &ColorMatrix) -> FilterDraw {
        let apply = |c: Rgba| {
            let [r, g, b, a] = m.apply([c.r, c.g, c.b, c.a]);
            Rgba::new(
                r.clamp(0.0, 1.0),
                g.clamp(0.0, 1.0),
                b.clamp(0.0, 1.0),
                a.clamp(0.0, 1.0),
            )
        };
        match &mut self {
            FilterDraw::Copy {
                color: Some(c),
                recolor,
                ..
            } if recolor.is_empty() => *c = apply(*c),
            FilterDraw::Copy { recolor, .. } => match recolor.last_mut() {
                Some(Recolor::Matrix(o)) => *o = o.then(m),
                _ => recolor.push(Recolor::Matrix(*m)),
            },
            FilterDraw::Flood { color, .. } => *color = apply(*color),
        }
        self
    }

    /// Each channel through `funcs`, on sRGB-encoded color where `encoded`:
    /// a color it paints in directly where the transfer keeps alpha, else a
    /// table.
    fn transferred(mut self, funcs: &[svg::TransferFunc; 4], encoded: bool) -> FilterDraw {
        let apply = |c: Rgba, alpha: bool| {
            let channel = |k: usize, v: f32| {
                if encoded {
                    let e = filter_raster::linear_to_srgb_exact(v);
                    filter_raster::srgb_to_linear_exact(filter_raster::transfer(&funcs[k], e))
                } else {
                    filter_raster::transfer(&funcs[k], v)
                }
            };
            Rgba::new(
                channel(0, c.r),
                channel(1, c.g),
                channel(2, c.b),
                if alpha {
                    filter_raster::transfer(&funcs[3], c.a)
                } else {
                    c.a
                },
            )
        };
        let keeps_alpha = funcs[3] == svg::TransferFunc::Identity;
        match &mut self {
            FilterDraw::Copy {
                color: Some(c),
                recolor,
                ..
            } if recolor.is_empty() && keeps_alpha => *c = apply(*c, false),
            FilterDraw::Copy { recolor, .. } => recolor.push(Recolor::Table {
                funcs: Box::new(funcs.clone()),
                encoded,
            }),
            FilterDraw::Flood { color, .. } => *color = apply(*color, true),
        }
        self
    }

    /// Moved by `d` (user space), and the noise of every stage it has run
    /// with it.
    fn moved(mut self, d: [f32; 2]) -> FilterDraw {
        if let FilterDraw::Copy { offset, stages, .. } = &mut self {
            *offset = [offset[0] + d[0], offset[1] + d[1]];
            for stage in stages {
                if let Stage::Noise(n) | Stage::Displace { noise: n, .. } = stage {
                    n.offset = [n.offset[0] + d[0], n.offset[1] + d[1]];
                }
            }
        }
        self
    }
}

/// A filter primitive's color, `color-interpolation-filters` aside.
fn filter_color(c: svg::Color) -> Rgba {
    Srgb::from_u8(c.r, c.g, c.b, c.a).into_linear_straight()
}

/// The draws `filter`'s graph comes to; `None` for one using a primitive
/// or a combination it cannot lower.
fn filter_draws(filter: &svg::Filter) -> Option<Vec<FilterDraw>> {
    let mut results: Vec<(&str, Vec<FilterDraw>)> = Vec::new();
    let mut previous: Option<Vec<FilterDraw>> = None;
    // Whether a primitive's subregion holds the whole filter region: the
    // layers do not clip what a primitive draws to it, so one that cuts it
    // is drawn on the CPU, but for a flood's and a noise's, which draw
    // their own box.
    let r = filter.region;
    let covers = |p: &svg::FilterPrimitive| {
        let q = p.region;
        q.x <= r.x && q.y <= r.y && q.x + q.w >= r.x + r.w && q.y + q.h >= r.y + r.h
    };
    for prim in &filter.primitives {
        let input = |i: &svg::FilterInput| -> Option<Vec<FilterDraw>> {
            Some(match i {
                svg::FilterInput::SourceGraphic => vec![FilterDraw::SOURCE],
                svg::FilterInput::SourceAlpha => vec![FilterDraw::Copy {
                    source: Source::Content,
                    color: Some(Rgba::new(0.0, 0.0, 0.0, 1.0)),
                    offset: [0.0; 2],
                    stages: Vec::new(),
                    sigma: 0.0,
                    recolor: Vec::new(),
                    blend: Blend::SrcOver,
                }],
                svg::FilterInput::Reference(name) => results
                    .iter()
                    .rev()
                    .find(|(n, _)| *n == name.as_str())
                    .map(|(_, d)| d.clone())?,
                svg::FilterInput::Previous => {
                    previous.clone().unwrap_or_else(|| vec![FilterDraw::SOURCE])
                }
                svg::FilterInput::Background => Vec::new(),
            })
        };
        // A draw's shape in one color: its paints recolored, which a stage
        // that only moves or spreads what it covers keeps; a noise colors
        // its box itself, and a table is not a shape's.
        let recolored = |draws: Vec<FilterDraw>, c: Rgba, dx: f32, dy: f32, s: f32| {
            draws
                .into_iter()
                .map(|d| match d {
                    FilterDraw::Copy {
                        source,
                        color,
                        offset,
                        stages,
                        sigma,
                        recolor,
                        blend,
                    } if !stages.iter().any(|t| matches!(t, Stage::Noise(_)))
                        && !recolor.iter().any(|r| matches!(r, Recolor::Table { .. })) =>
                    {
                        Some(FilterDraw::Copy {
                            source,
                            color: Some(Rgba {
                                a: c.a * color.map_or(1.0, |k| k.a),
                                ..c
                            }),
                            offset: [offset[0] + dx, offset[1] + dy],
                            stages,
                            sigma: (sigma * sigma + s * s).sqrt(),
                            recolor: Vec::new(),
                            blend,
                        })
                    }
                    _ => None,
                })
                .collect::<Option<Vec<_>>>()
        };
        let out: Vec<FilterDraw> = match &prim.kind {
            svg::FilterKind::GaussianBlur {
                input: i,
                std_dev_x,
                std_dev_y,
            } => {
                let s = (std_dev_x + std_dev_y) * 0.5;
                input(i)?
                    .into_iter()
                    .map(|mut d| {
                        // A table is not linear: a layer blurs before it
                        // recolors, so a blur cannot follow one.
                        if let FilterDraw::Copy { recolor, .. } = &d
                            && recolor.iter().any(|r| matches!(r, Recolor::Table { .. }))
                        {
                            return None;
                        }
                        if let FilterDraw::Copy { sigma, .. } = &mut d {
                            *sigma = (*sigma * *sigma + s * s).sqrt();
                        }
                        Some(d)
                    })
                    .collect::<Option<Vec<_>>>()?
            }
            svg::FilterKind::Offset { input: i, dx, dy } => {
                input(i)?.into_iter().map(|d| d.moved([*dx, *dy])).collect()
            }
            svg::FilterKind::Flood { color } => vec![FilterDraw::Flood {
                color: filter_color(*color),
                region: prim.region,
                blend: Blend::SrcOver,
            }],
            svg::FilterKind::Merge { inputs } => {
                let mut all = Vec::new();
                for i in inputs {
                    all.extend(input(i)?);
                }
                all
            }
            svg::FilterKind::Blend {
                input1,
                input2,
                mode,
            } => {
                let mut all = input(input2)?;
                all.extend(
                    input(input1)?
                        .into_iter()
                        .map(|d| d.blended(blend_of(*mode))),
                );
                all
            }
            svg::FilterKind::Composite { input1, input2, op } => match op {
                svg::CompositeOp::Over => {
                    let mut all = input(input2)?;
                    all.extend(input(input1)?);
                    all
                }
                // A flood `in` a shape: the shape in the flood's color.
                svg::CompositeOp::In => {
                    let top = input(input1)?;
                    let [FilterDraw::Flood { color: c, .. }] = top.as_slice() else {
                        return None;
                    };
                    recolored(input(input2)?, *c, 0.0, 0.0, 0.0)?
                }
                _ => return None,
            },
            svg::FilterKind::ColorMatrix { input: i, matrix } => {
                let m = ColorMatrix {
                    rows: core::array::from_fn(|r| core::array::from_fn(|c| matrix[r * 5 + c])),
                };
                input(i)?.into_iter().map(|d| d.through(&m)).collect()
            }
            svg::FilterKind::ComponentTransfer { input: i, funcs } => {
                let linear = funcs.iter().all(|f| {
                    matches!(
                        f,
                        svg::TransferFunc::Identity | svg::TransferFunc::Linear { .. }
                    )
                });
                if linear {
                    let mut m = ColorMatrix::IDENTITY;
                    for (k, f) in funcs.iter().enumerate() {
                        if let svg::TransferFunc::Linear { slope, intercept } = *f {
                            m.rows[k][k] = slope;
                            m.rows[k][4] = intercept;
                        }
                    }
                    input(i)?.into_iter().map(|d| d.through(&m)).collect()
                } else {
                    input(i)?
                        .into_iter()
                        .map(|d| d.transferred(funcs, !prim.linear_rgb))
                        .collect()
                }
            }
            svg::FilterKind::Morphology {
                input: i,
                dilate,
                rx,
                ry,
            } => {
                let draws = input(i)?;
                if *rx <= 0.0 || *ry <= 0.0 {
                    draws
                } else {
                    draws
                        .into_iter()
                        .map(|d| match d {
                            FilterDraw::Copy { sigma, recolor, .. }
                                if sigma > 0.0 || !recolor.is_empty() =>
                            {
                                None
                            }
                            FilterDraw::Copy {
                                source,
                                color,
                                offset,
                                mut stages,
                                sigma,
                                recolor,
                                blend,
                            } => {
                                stages.push(Stage::Morphology {
                                    radius: [*rx, *ry],
                                    dilate: *dilate,
                                });
                                Some(FilterDraw::Copy {
                                    source,
                                    color,
                                    offset,
                                    stages,
                                    sigma,
                                    recolor,
                                    blend,
                                })
                            }
                            // A flood's box grows or shrinks by the radius.
                            FilterDraw::Flood {
                                color,
                                region,
                                blend,
                            } => {
                                let (gx, gy) = if *dilate { (*rx, *ry) } else { (-rx, -ry) };
                                let w = region.w + 2.0 * gx;
                                let h = region.h + 2.0 * gy;
                                Some(FilterDraw::Flood {
                                    color: if w > 0.0 && h > 0.0 {
                                        color
                                    } else {
                                        Rgba::new(0.0, 0.0, 0.0, 0.0)
                                    },
                                    region: viso_svg::tree::Rect::new(
                                        region.x - gx,
                                        region.y - gy,
                                        w.max(0.0),
                                        h.max(0.0),
                                    ),
                                    blend,
                                })
                            }
                        })
                        .collect::<Option<Vec<_>>>()?
                }
            }
            svg::FilterKind::Turbulence {
                base_frequency_x,
                base_frequency_y,
                num_octaves,
                seed,
                stitch_tiles,
                fractal_noise,
            } => vec![FilterDraw::Copy {
                source: Source::Region(prim.region),
                stages: vec![Stage::Noise(Noise {
                    seed: *seed,
                    frequency: [*base_frequency_x, *base_frequency_y],
                    octaves: *num_octaves,
                    fractal: *fractal_noise,
                    stitch: stitch_tiles.then_some(prim.region),
                    srgb: !prim.linear_rgb,
                    offset: [0.0; 2],
                })],
                color: None,
                offset: [0.0; 2],
                sigma: 0.0,
                recolor: Vec::new(),
                blend: Blend::SrcOver,
            }],
            svg::FilterKind::DisplacementMap {
                input1,
                input2,
                scale,
                x_channel,
                y_channel,
            } => {
                // Only noise over the whole region moves it: a map drawn on
                // the GPU is a noise read where it lands.
                let map = input(input2)?;
                let [
                    FilterDraw::Copy {
                        source: Source::Region(area),
                        color: None,
                        offset: [0.0, 0.0],
                        stages,
                        sigma,
                        recolor,
                        blend: Blend::SrcOver,
                    },
                ] = map.as_slice()
                else {
                    return None;
                };
                let [Stage::Noise(noise)] = stages.as_slice() else {
                    return None;
                };
                let whole = area.x <= r.x
                    && area.y <= r.y
                    && area.x + area.w >= r.x + r.w
                    && area.y + area.h >= r.y + r.h;
                if *sigma > 0.0 || !recolor.is_empty() || !whole {
                    return None;
                }
                let channel = |c: svg::ColorChannel| match c {
                    svg::ColorChannel::R => 0,
                    svg::ColorChannel::G => 1,
                    svg::ColorChannel::B => 2,
                    svg::ColorChannel::A => 3,
                };
                let stage = Stage::Displace {
                    noise: *noise,
                    scale: *scale,
                    channels: [channel(*x_channel), channel(*y_channel)],
                    srgb: !prim.linear_rgb,
                };
                input(input1)?
                    .into_iter()
                    .map(|d| match d {
                        FilterDraw::Copy {
                            source,
                            color,
                            offset,
                            mut stages,
                            sigma: 0.0,
                            recolor,
                            blend,
                        } if recolor.is_empty() => {
                            stages.push(stage);
                            Some(FilterDraw::Copy {
                                source,
                                color,
                                offset,
                                stages,
                                sigma: 0.0,
                                recolor,
                                blend,
                            })
                        }
                        _ => None,
                    })
                    .collect::<Option<Vec<_>>>()?
            }
            svg::FilterKind::DropShadow {
                input: i,
                dx,
                dy,
                std_dev_x,
                std_dev_y,
                color,
            } => {
                let source = input(i)?;
                let c = filter_color(*color);
                let s = (std_dev_x + std_dev_y) * 0.5;
                let mut all = recolored(source.clone(), c, *dx, *dy, s)?;
                all.extend(source);
                all
            }
            _ => return None,
        };
        if !covers(prim)
            && !matches!(
                prim.kind,
                svg::FilterKind::Flood { .. } | svg::FilterKind::Turbulence { .. }
            )
        {
            return None;
        }
        if !prim.result.is_empty() {
            results.push((prim.result.as_str(), out.clone()));
        }
        previous = Some(out);
    }
    previous
}

/// `content` shifted by `d`: its paths, their gradients and its layers'
/// clips.
fn shifted(content: &[Primitive], d: Point) -> Vec<Primitive> {
    let at = |p: Point| Point::new(p.x + d.x, p.y + d.y);
    content
        .iter()
        .map(|prim| match prim {
            Primitive::Path(path) => {
                let mut path = path.clone();
                for cmd in &mut path.cmds {
                    *cmd = match *cmd {
                        PathCmd::MoveTo(p) => PathCmd::MoveTo(at(p)),
                        PathCmd::LineTo(p) => PathCmd::LineTo(at(p)),
                        PathCmd::QuadTo(c, p) => PathCmd::QuadTo(at(c), at(p)),
                        PathCmd::CubicTo(a, b, p) => PathCmd::CubicTo(at(a), at(b), at(p)),
                        PathCmd::Close => PathCmd::Close,
                    };
                }
                for g in [&mut path.paint.fill, &mut path.paint.stroke]
                    .into_iter()
                    .flatten()
                {
                    let g = Arc::make_mut(g);
                    g.p0 = at(g.p0);
                    if g.kind == crate::primitive::GradientKind::Linear {
                        g.p1 = at(g.p1);
                    }
                }
                Primitive::Path(path)
            }
            Primitive::Layer(l) => Primitive::Layer(LayerClip {
                clip: Rect {
                    x: l.clip.x + d.x,
                    y: l.clip.y + d.y,
                    ..l.clip
                },
                ..*l
            }),
            Primitive::Image(draw) => Primitive::Image(ImageDraw {
                rect: Rect {
                    x: draw.rect.x + d.x,
                    y: draw.rect.y + d.y,
                    ..draw.rect
                },
                ..*draw
            }),
            // A noise moves with what it colors.
            Primitive::LayerFilter(filter) => {
                let mut filter = **filter;
                if let LayerFilter::Turbulence(n)
                | LayerFilter::Displace(Displace { noise: n, .. }) = &mut filter
                {
                    let [a, b, c, k, e, f] = n.to_noise;
                    n.to_noise = [a, b, c, k, e - a * d.x - c * d.y, f - b * d.x - k * d.y];
                }
                Primitive::LayerFilter(Box::new(filter))
            }
            other => other.clone(),
        })
        .collect()
}

/// `content`'s paints all `color`, each at its own alpha too.
fn recolored(content: &mut [Primitive], color: Rgba) {
    for prim in content {
        if let Primitive::Path(path) = prim {
            if let Some(f) = &mut path.fill {
                *f = Rgba {
                    a: color.a * f.a,
                    ..color
                };
            }
            if let Some(s) = &mut path.stroke {
                s.color = Rgba {
                    a: color.a * s.color.a,
                    ..color
                };
            }
            path.paint = PathPaint::default();
        } else if let Primitive::Image(draw) = prim {
            // A tint scales the image's color: one in a single color keeps
            // its alpha, its color only where it is white.
            draw.tint = Rgba {
                a: color.a * draw.tint.a,
                ..color
            };
        }
    }
}

/// `content` through `filter` under `ts`: each of its graph's draws a layer
/// over the filter region, the tables and lattices it reads among `images`;
/// `None` where the graph cannot be lowered.
fn filtered(
    content: &[Primitive],
    filter: &svg::Filter,
    ts: &svg::Affine2,
    images: &mut Images<'_>,
) -> Option<Vec<Primitive>> {
    let draws = filter_draws(filter)?;
    let r = filter.region;
    let region = lower_rect(r.x, r.y, r.w, r.h, ts);
    let clip = region_box(&region)?;
    let scale = ts.mean_scale();
    // User space from the document's, for a noise read where it lands.
    let to_user = ts.invert()?;
    let mut out = Vec::new();
    let mut blends = false;
    for draw in draws {
        let (blend, items, sigma, stages, recolor) = match draw {
            FilterDraw::Copy {
                source,
                color,
                offset,
                stages,
                sigma,
                recolor,
                blend,
            } => {
                let d = ts.transform_vector(svg::Vec2::new(offset[0], offset[1]));
                let base = match source {
                    Source::Content => content.to_vec(),
                    Source::Region(b) => {
                        let area = intersect(&lower_rect(b.x, b.y, b.w, b.h, ts), &region);
                        if area.is_empty() {
                            continue;
                        }
                        vec![filled(area, Rgba::new(1.0, 1.0, 1.0, 1.0), None)]
                    }
                };
                let mut items = if d.x == 0.0 && d.y == 0.0 {
                    base
                } else {
                    shifted(&base, Point::new(d.x, d.y))
                };
                if let Some(c) = color {
                    recolored(&mut items, c);
                }
                (blend, items, sigma * scale, stages, recolor)
            }
            FilterDraw::Flood {
                color,
                region: f,
                blend,
            } => {
                let area = intersect(&lower_rect(f.x, f.y, f.w, f.h, ts), &region);
                if area.is_empty() || color.a <= 0.0 {
                    continue;
                }
                (
                    blend,
                    vec![filled(area, color, None)],
                    0.0,
                    Vec::new(),
                    Vec::new(),
                )
            }
        };
        blends |= blend != Blend::SrcOver;
        out.push(Primitive::Layer(LayerClip {
            clip,
            opacity: 1.0,
            blur_sigma: sigma,
            backdrop_sigma: 0.0,
        }));
        if blend != Blend::SrcOver {
            out.push(Primitive::Blend(blend));
        }
        for stage in stages {
            out.push(Primitive::LayerFilter(Box::new(lowered_stage(
                &stage, ts, &to_user, images,
            ))));
        }
        for r in recolor {
            let effect = match r {
                Recolor::Matrix(m) if m.is_identity() => continue,
                Recolor::Matrix(m) => ColorEffect::ColorMatrix(m),
                Recolor::Table { funcs, encoded } => ColorEffect::Lookup(Lookup {
                    table: TextureId::new(images.table(&funcs)),
                    encoded,
                }),
            };
            out.push(Primitive::ColorEffect(Box::new(effect)));
        }
        out.extend(items);
        out.push(Primitive::LayerEnd);
    }
    // A blend inside the filter mixes with its other draws, not the page.
    Some(if blends {
        layered(out, clip, 1.0, Blend::SrcOver, true)
    } else {
        out
    })
}

/// `stage` as the layer filter that draws it in the document's space, `ts`
/// taking its user space there and `to_user` back.
fn lowered_stage(
    stage: &Stage,
    ts: &svg::Affine2,
    to_user: &svg::Affine2,
    images: &mut Images<'_>,
) -> LayerFilter {
    let mut noise = |n: &Noise| {
        let m = to_user.then(&svg::Affine2::translate(-n.offset[0], -n.offset[1]));
        Turbulence {
            lattice: TextureId::new(images.lattice(n.seed)),
            to_noise: [m.a, m.b, m.c, m.d, m.e, m.f],
            frequency: n.frequency,
            octaves: n.octaves,
            fractal: n.fractal,
            stitch: n.stitch.map(|t| [t.x, t.y, t.w, t.h]),
            srgb: n.srgb,
        }
    };
    match stage {
        Stage::Morphology { radius, dilate } => LayerFilter::Morphology {
            // A radius across and down, as the document measures it.
            radius: [radius[0] * ts.a.hypot(ts.b), radius[1] * ts.c.hypot(ts.d)],
            dilate: *dilate,
        },
        Stage::Noise(n) => LayerFilter::Turbulence(noise(n)),
        Stage::Displace {
            noise: n,
            scale,
            channels,
            srgb,
        } => LayerFilter::Displace(Displace {
            noise: noise(n),
            scale: *scale,
            channels: *channels,
            srgb: *srgb,
        }),
    }
}

/// Raster pixels a document pixel that a filter evaluated on the CPU is
/// drawn at: fine enough to stay sharp when the document is drawn at twice
/// its size.
pub const FILTER_SCALE: f32 = 2.0;

/// The most pixels the canvas of a filter evaluated on the CPU holds; a
/// larger region is evaluated at the finest scale under [`FILTER_SCALE`]
/// that keeps within it.
pub const FILTER_MAX_PIXELS: u32 = 4 << 20;

/// The widest and tallest such a canvas is.
const FILTER_MAX_SIDE: u32 = 8192;

/// Where a filter evaluated on the CPU is rasterized: the canvas's pixel
/// box, at `scale` pixels a document pixel.
#[derive(Debug, Clone, Copy, PartialEq)]
struct Frame {
    x0: f32,
    y0: f32,
    width: u32,
    height: u32,
    scale: f32,
}

impl Frame {
    /// The box it covers in document space.
    fn rect(&self) -> Rect {
        Rect::new(
            self.x0 / self.scale,
            self.y0 / self.scale,
            self.width as f32 / self.scale,
            self.height as f32 / self.scale,
        )
    }

    /// User space under `ts` to canvas pixels.
    fn device(&self, ts: &svg::Affine2) -> svg::Affine2 {
        svg::Affine2::translate(-self.x0, -self.y0)
            .pre_concat(&svg::Affine2::scale(self.scale, self.scale))
            .pre_concat(ts)
    }
}

/// How far, in document pixels, a filter's output can draw from what lies
/// that far away; `None` for one that reaches anywhere (a tile).
fn filter_reach(filter: &svg::Filter, ts: &svg::Affine2) -> Option<f32> {
    use svg::FilterKind as K;
    let (mut user, mut doc) = (0.0f32, 1.0f32);
    for p in &filter.primitives {
        match &p.kind {
            K::GaussianBlur {
                std_dev_x,
                std_dev_y,
                ..
            } => user += 3.0 * std_dev_x.max(*std_dev_y),
            K::Offset { dx, dy, .. } => user += dx.hypot(*dy),
            K::DropShadow {
                dx,
                dy,
                std_dev_x,
                std_dev_y,
                ..
            } => user += dx.hypot(*dy) + 3.0 * std_dev_x.max(*std_dev_y),
            K::Morphology { rx, ry, .. } => user += rx.max(*ry),
            K::DisplacementMap { scale, .. } => user += scale.abs() * 0.5,
            K::ConvolveMatrix {
                order_x, order_y, ..
            } => doc += (*order_x).max(*order_y) as f32,
            K::DiffuseLighting { .. } | K::SpecularLighting { .. } => doc += 1.0,
            K::Tile { .. } => return None,
            _ => {}
        }
    }
    Some(user * ts.max_scale() + doc)
}

/// The canvas `filter` under `ts` is evaluated on: its region's box, cut to
/// what can reach the document's box `view`, at [`FILTER_SCALE`] or as fine
/// as [`FILTER_MAX_PIXELS`] allows; `None` where it covers nothing.
fn filter_frame(filter: &svg::Filter, ts: &svg::Affine2, view: Rect) -> Option<Frame> {
    let region = filter.region.transform_bounds(ts);
    let area = match filter_reach(filter, ts) {
        Some(reach) => region.intersect(view.inflate(reach)),
        None => region,
    };
    if !area.is_finite() || area.w <= 0.0 || area.h <= 0.0 {
        return None;
    }
    let (most, side) = (FILTER_MAX_PIXELS as f32, FILTER_MAX_SIDE as f32);
    let mut scale = FILTER_SCALE
        .min((most / (area.w * area.h)).sqrt())
        .min(side / area.w)
        .min(side / area.h);
    loop {
        let x0 = (area.x * scale).floor();
        let y0 = (area.y * scale).floor();
        let w = ((area.x + area.w) * scale).ceil() - x0;
        let h = ((area.y + area.h) * scale).ceil() - y0;
        if (w * h <= most && w <= side && h <= side) || scale < 1e-6 {
            return Some(Frame {
                x0,
                y0,
                width: (w as u32).max(1),
                height: (h as u32).max(1),
                scale,
            });
        }
        scale *= 0.99;
    }
}

/// Whether a lowered part draws on the CPU raster with nothing outside the
/// scene.
fn rasterizable(prim: &Primitive) -> bool {
    matches!(
        prim,
        Primitive::Path(_)
            | Primitive::Image(_)
            | Primitive::Layer(_)
            | Primitive::LayerEnd
            | Primitive::Blend(_)
            | Primitive::ColorEffect(_)
            | Primitive::Isolate
            | Primitive::Snapshot
            | Primitive::Project(_)
            | Primitive::ClipCorners(_)
            | Primitive::LayerFilter(_)
    )
}

/// Every raster `prim` samples: an image's, a lookup's table, a noise's
/// lattice, each numbered among a lowering's rasters.
fn textures_mut(prim: &mut Primitive) -> Option<&mut TextureId> {
    match prim {
        Primitive::Image(draw) => Some(&mut draw.texture),
        Primitive::ColorEffect(effect) => match &mut **effect {
            ColorEffect::Lookup(lookup) => Some(&mut lookup.table),
            _ => None,
        },
        Primitive::LayerFilter(filter) => match &mut **filter {
            LayerFilter::Turbulence(n) | LayerFilter::Displace(Displace { noise: n, .. }) => {
                Some(&mut n.lattice)
            }
            LayerFilter::Morphology { .. } => None,
        },
        _ => None,
    }
}

/// The raster `prim` samples, if any (see [`textures_mut`]).
fn texture_of(prim: &Primitive) -> Option<TextureId> {
    match prim {
        Primitive::Image(draw) => Some(draw.texture),
        Primitive::ColorEffect(effect) => match **effect {
            ColorEffect::Lookup(lookup) => Some(lookup.table),
            _ => None,
        },
        Primitive::LayerFilter(filter) => match **filter {
            LayerFilter::Turbulence(n) | LayerFilter::Displace(Displace { noise: n, .. }) => {
                Some(n.lattice)
            }
            LayerFilter::Morphology { .. } => None,
        },
        _ => None,
    }
}

/// `content` drawn on `frame`'s canvas over transparent black, its images
/// sampling `rasters`: its pixels, color in sRGB.
fn rasterize(
    content: &[Primitive],
    frame: &Frame,
    rasters: &[Arc<RasterImage>],
) -> Option<filter_raster::Pixmap> {
    use viso_gpu::{CpuRaster, GpuBackend, RawWindowHandle, TextureDesc};
    let (w, h) = (frame.width, frame.height);
    if content.is_empty() {
        return Some(filter_raster::Pixmap::new(w, h));
    }
    let mut gpu = CpuRaster::new();
    let mut prims = shifted(
        content,
        Point::new(-frame.x0 / frame.scale, -frame.y0 / frame.scale),
    );
    let mut textures: Vec<Option<TextureId>> = vec![None; rasters.len()];
    for prim in &mut prims {
        let Some(slot) = textures_mut(prim) else {
            continue;
        };
        let at = slot.index as usize;
        let image = rasters.get(at)?;
        let texture = *textures[at].get_or_insert_with(|| {
            let t = gpu.create_texture(&TextureDesc {
                width: image.width,
                height: image.height,
                format: image.format.srgb().unwrap_or(image.format),
                render_target: false,
                label: "svg filter image",
            });
            gpu.write_texture(t, 0, 0, image.width, image.height, &image.texels);
            t
        });
        *slot = texture;
    }
    let surface = gpu.create_surface(RawWindowHandle::Headless, w, h);
    let format = gpu.surface_format(surface);
    let mut renderer = crate::Renderer::new(&mut gpu, format);
    renderer.set_surface_size([w as f32, h as f32], frame.scale);
    renderer.upload(&mut gpu, &prims);
    renderer.submit(
        &mut gpu,
        surface,
        [0.0; 4],
        [w as f32 / frame.scale, h as f32 / frame.scale],
    );
    let mut rgba = gpu.read_pixels_bgra8(surface);
    for p in rgba.as_chunks_mut::<4>().0 {
        p.swap(0, 2);
    }
    Some(filter_raster::Pixmap::from_straight_rgba8(w, h, &rgba))
}

/// `content` through `filter` under `ts`, evaluated on the CPU: one image
/// over the filter region, or nothing where it draws nothing; `None` for
/// content the CPU raster cannot draw.
fn raster_filtered(
    content: &[Primitive],
    filter: &Arc<svg::Filter>,
    ts: &svg::Affine2,
    cx: &mut Walk<'_, '_>,
) -> Option<Vec<Primitive>> {
    if !content.iter().all(rasterizable) {
        return None;
    }
    if filter.primitives.is_empty() {
        return Some(Vec::new());
    }
    let Some(frame) = filter_frame(filter, ts, cx.view) else {
        return Some(Vec::new());
    };
    let mut drawn: Vec<Arc<RasterImage>> = Vec::new();
    for prim in content {
        if let Some(t) = texture_of(prim) {
            drawn.push(Arc::clone(cx.images.used.get(t.index as usize)?));
        }
    }
    let kept = cx.images.decoded.filtered.iter().find(|e| {
        Arc::ptr_eq(&e.filter, filter)
            && e.ts == *ts
            && e.view == cx.view
            && e.content == content
            && e.rasters.len() == drawn.len()
            && e.rasters.iter().zip(&drawn).all(|(a, b)| Arc::ptr_eq(a, b))
    });
    let result = match kept {
        Some(e) => e.result.clone(),
        None => {
            let source = rasterize(content, &frame, &cx.images.used)?;
            let canvas = filter_raster::Canvas {
                width: frame.width,
                height: frame.height,
                ts: frame.device(ts),
                unit: frame.scale,
            };
            let (time, view) = (cx.time, cx.view);
            let images = &mut *cx.images;
            let out = filter_raster::evaluate(filter, source, &canvas, &mut |root| {
                let mut prims = Vec::new();
                walk_group(
                    root,
                    ts,
                    1.0,
                    None,
                    &mut Walk {
                        time,
                        view,
                        out: &mut prims,
                        images: &mut *images,
                    },
                );
                if !prims.iter().all(rasterizable) {
                    return None;
                }
                rasterize(&prims, &frame, &images.used)
            });
            let result = if out.is_clear() {
                None
            } else {
                RasterImage::from_straight_rgba8(out.width, out.height, &out.to_straight_rgba8())
                    .ok()
                    .map(|r| (Arc::new(r), frame.rect()))
            };
            cx.images.decoded.keep(Evaluated {
                filter: Arc::clone(filter),
                ts: *ts,
                view: cx.view,
                content: content.to_vec(),
                rasters: drawn,
                result: result.clone(),
            });
            result
        }
    };
    let Some((raster, rect)) = result else {
        return Some(Vec::new());
    };
    let index = cx.images.push(raster);
    Some(vec![Primitive::Image(ImageDraw {
        rect,
        uv: Rect::new(0.0, 0.0, 1.0, 1.0),
        tint: Rgba::new(1.0, 1.0, 1.0, 1.0),
        texture: TextureId::new(index),
        sampler: SamplerDesc {
            filter: FilterMode::Linear,
            address: AddressMode::ClampToEdge,
        },
        mask: None,
        turn: 0.0,
    })])
}

/// A filled region painted `color`, or by `paint` in its place.
fn filled(cmds: Vec<PathCmd>, color: Rgba, paint: Option<Arc<GradientPaint>>) -> Primitive {
    Primitive::Path(Box::new(Path {
        cmds,
        fill: Some(color),
        stroke: None,
        shadow: None,
        paint: PathPaint {
            fill: paint,
            stroke: None,
        },
    }))
}

/// Lower a single tree path, cut to `clip`, into `out`: one
/// [`Primitive::Path`] when it needs no cutting, else its fill and its
/// stroke's outline each as filled regions; a pattern paint as its tiles.
fn lower_path(
    path: &svg::Path,
    ts: &svg::Affine2,
    opacity: f32,
    clip: Option<&Region>,
    cx: &mut Walk<'_, '_>,
) {
    let cmds = lower_geometry(&path.data, ts);
    if cmds.is_empty() {
        return;
    }
    // A clip that holds all the path covers cuts nothing: drawn uncut, it
    // draws the same, without cutting its fill and its stroke's outline.
    let reach = path.stroke.as_ref().map_or(0.0, |st| {
        let width = if st.non_scaling {
            st.width
        } else {
            st.width * ts.mean_scale()
        };
        let miter = match st.join {
            svg::LineJoin::Miter | svg::LineJoin::MiterClip => st.miter_limit.max(1.0),
            _ => 1.0,
        };
        0.5 * width * miter.max(core::f32::consts::SQRT_2)
    });
    let clip = clip.filter(|c| !holds(c, &cmds, reach));
    let pattern = |p: &svg::Paint| matches!(p, svg::Paint::Pattern(_));
    let fill_pattern = path.fill.as_ref().is_some_and(|f| pattern(&f.paint));
    let stroke_pattern = path.stroke.as_ref().is_some_and(|s| pattern(&s.paint));
    let even_odd = path
        .fill
        .as_ref()
        .is_some_and(|f| f.rule == svg::FillRule::EvenOdd);
    let fill = path
        .fill
        .as_ref()
        .and_then(|f| lower_paint(&f.paint, ts, f.opacity * opacity));
    let stroke = path.stroke.as_ref().and_then(|s| {
        let (color, paint) = lower_paint(&s.paint, ts, s.opacity * opacity)?;
        Some((solid_stroke(s, ts, color), paint))
    });
    // A stroke is as wide as its own space says: one a skew or an uneven
    // scale reshapes is outlined there and the outline carried out.
    let skewed = path
        .stroke
        .as_ref()
        .is_some_and(|s| !s.non_scaling && !conformal(ts));
    if clip.is_none() && !even_odd && !fill_pattern && !stroke_pattern && !skewed {
        if fill.is_none() && stroke.is_none() {
            return;
        }
        let (fill, fill_paint) = fill.unzip();
        let (stroke, stroke_paint) = stroke.unzip();
        cx.out.push(Primitive::Path(Box::new(Path {
            cmds,
            fill,
            stroke,
            shadow: None,
            paint: PathPaint {
                fill: fill_paint.flatten(),
                stroke: stroke_paint.flatten(),
            },
        })));
        return;
    }
    // The fill's area, as loops the renderer fills alike, cut to the clip.
    if let Some(f) = &path.fill {
        let area = || {
            let area = boolean(
                &cmds,
                rule(f.rule),
                &[],
                FillRule::NonZero,
                BoolOp::Union,
                CUT_TOLERANCE,
            );
            match clip {
                Some(c) => intersect(&area, c),
                None => area,
            }
        };
        if let svg::Paint::Pattern(pat) = &f.paint {
            tile(pat, ts, &area(), f.opacity * opacity, cx);
        } else if let Some((color, paint)) = fill {
            let area = area();
            if !area.is_empty() {
                cx.out.push(filled(area, color, paint));
            }
        }
    }
    if let Some(st) = &path.stroke {
        let cut = clip.is_some() || stroke_pattern || skewed;
        match stroke {
            Some((stroke, paint)) if !cut => cx.out.push(Primitive::Path(Box::new(Path {
                cmds,
                fill: None,
                stroke: Some(stroke),
                shadow: None,
                paint: PathPaint {
                    fill: None,
                    stroke: paint,
                },
            }))),
            stroke => {
                let (cap, join) = (map_cap(st.cap), offset_join(st.join, st.miter_limit));
                let outline = if skewed {
                    let tolerance = CUT_TOLERANCE / ts.max_scale().max(1e-6);
                    let local = lower_geometry(&path.data, &svg::Affine2::IDENTITY);
                    let dash = st
                        .dasharray
                        .as_ref()
                        .map(|d| DashPattern::new(d, st.dashoffset));
                    let local = dashed(&local, dash.as_ref(), tolerance, cap != LineCap::Butt);
                    let outline = stroke_outline(&local, st.width, cap, join, tolerance);
                    map_cmds(&outline, ts)
                } else {
                    let width = match &stroke {
                        Some((s, _)) => s.width,
                        None if st.non_scaling => st.width,
                        None => st.width * ts.mean_scale(),
                    };
                    let dash = stroke.as_ref().and_then(|(s, _)| s.dash);
                    let cmds = dashed(&cmds, dash.as_ref(), CUT_TOLERANCE, cap != LineCap::Butt);
                    stroke_outline(&cmds, width, cap, join, CUT_TOLERANCE)
                };
                let outline = match clip {
                    Some(c) => intersect(&outline, c),
                    None => outline,
                };
                if let svg::Paint::Pattern(pat) = &st.paint {
                    tile(pat, ts, &outline, st.opacity * opacity, cx);
                } else if let Some((stroke, paint)) = stroke
                    && !outline.is_empty()
                {
                    cx.out.push(filled(outline, stroke.color, paint));
                }
            }
        }
    }
}

/// Whether `ts` keeps shapes: a rotation and one scale, maybe mirrored,
/// under which a stroke's width scales alike in every direction.
fn conformal(ts: &svg::Affine2) -> bool {
    let (x, y) = (ts.a * ts.a + ts.b * ts.b, ts.c * ts.c + ts.d * ts.d);
    let dot = ts.a * ts.c + ts.b * ts.d;
    let tol = 1e-3 * x.max(y);
    (x - y).abs() <= tol && dot.abs() <= tol
}

/// `cmds` cut into the on runs of `dash`, each an open subpath, a run of no
/// length kept for its caps when `dots`; the path itself when there is no
/// dash.
fn dashed(
    cmds: &[PathCmd],
    dash: Option<&DashPattern>,
    tolerance: f32,
    dots: bool,
) -> Vec<PathCmd> {
    let Some(dash) = dash else {
        return cmds.to_vec();
    };
    let mut out = Vec::new();
    for (line, closed) in crate::primitive::flatten_subpaths(cmds, tolerance) {
        for run in crate::primitive::dash_runs(&line, closed, dash, dots) {
            let mut points = run.into_iter();
            if let Some(first) = points.next() {
                out.push(PathCmd::MoveTo(first));
                out.extend(points.map(PathCmd::LineTo));
            }
        }
    }
    out
}

/// `cmds` carried through `ts`.
fn map_cmds(cmds: &[PathCmd], ts: &svg::Affine2) -> Vec<PathCmd> {
    let map = |p: Point| {
        let q = ts.transform_point(svg::Vec2::new(p.x, p.y));
        Point::new(q.x, q.y)
    };
    cmds.iter()
        .map(|c| match *c {
            PathCmd::MoveTo(p) => PathCmd::MoveTo(map(p)),
            PathCmd::LineTo(p) => PathCmd::LineTo(map(p)),
            PathCmd::QuadTo(c, p) => PathCmd::QuadTo(map(c), map(p)),
            PathCmd::CubicTo(c0, c1, p) => PathCmd::CubicTo(map(c0), map(c1), map(p)),
            PathCmd::Close => PathCmd::Close,
        })
        .collect()
}

/// The renderer's join for a tree join and miter limit.
fn offset_join(join: svg::LineJoin, miter_limit: f32) -> OffsetJoin {
    match join {
        svg::LineJoin::Round => OffsetJoin::Round,
        svg::LineJoin::Bevel => OffsetJoin::Bevel,
        _ => OffsetJoin::Miter(miter_limit),
    }
}

/// Paints `area` with pattern `pat` under `ts`: its content once a tile, the
/// tiles covering the area's bounds, each cut to its tile and to the area.
fn tile(pat: &svg::Pattern, ts: &svg::Affine2, area: &Region, opacity: f32, cx: &mut Walk<'_, '_>) {
    if area.is_empty() || pat.rect.w <= 0.0 || pat.rect.h <= 0.0 {
        return;
    }
    let m = ts.pre_concat(&pat.transform);
    let Some(inv) = m.invert() else { return };
    // The area's bounds in pattern space.
    let (mut lo, mut hi) = ([f32::MAX; 2], [f32::MIN; 2]);
    for cmd in area {
        if let PathCmd::MoveTo(p) | PathCmd::LineTo(p) = *cmd {
            let q = inv.transform_point(svg::Vec2::new(p.x, p.y));
            lo = [lo[0].min(q.x), lo[1].min(q.y)];
            hi = [hi[0].max(q.x), hi[1].max(q.y)];
        }
    }
    let (r, w, h) = (pat.rect, pat.rect.w, pat.rect.h);
    let i0 = ((lo[0] - r.x) / w).floor() as i64;
    let i1 = ((hi[0] - r.x) / w).ceil() as i64;
    let j0 = ((lo[1] - r.y) / h).floor() as i64;
    let j1 = ((hi[1] - r.y) / h).ceil() as i64;
    let tiles = (i1 - i0).max(0) as usize * (j1 - j0).max(0) as usize;
    if tiles == 0 || tiles > MAX_TILES {
        return;
    }
    // A tile the area holds whole is cut to its own rect alone, so its
    // content lowers alike in every such tile up to a move: the first is
    // lowered, the rest are it moved (unless a mask, filter or image in it
    // lowers by where it falls in the view).
    let movable = placeless(&pat.root);
    let mut whole: Option<(Point, Vec<Primitive>)> = None;
    let corner = |x: f32, y: f32| {
        let q = m.transform_point(svg::Vec2::new(x, y));
        Point::new(q.x, q.y)
    };
    for j in j0..j1 {
        for i in i0..i1 {
            let (x, y) = (r.x + i as f32 * w, r.y + j as f32 * h);
            let rect = lower_rect(x, y, w, h, &m);
            let held = holds(area, &rect, 0.0);
            if held && let Some((from, drawn)) = &whole {
                let to = corner(x, y);
                cx.out
                    .extend(shifted(drawn, Point::new(to.x - from.x, to.y - from.y)));
                continue;
            }
            let cell = if held { rect } else { intersect(&rect, area) };
            if cell.is_empty() {
                continue;
            }
            let at = m.pre_concat(&svg::Affine2::translate(x, y));
            let start = cx.out.len();
            walk_group(&pat.root, &at, opacity, Some(&cell), cx);
            if held && movable {
                whole = Some((corner(x, y), cx.out[start..].to_vec()));
            }
        }
    }
}

/// Whether `group` lowers the same wherever it falls, up to a move: no
/// mask, filter or image in it, whose lowering reads the view.
fn placeless(group: &svg::Group) -> bool {
    group.mask.is_none()
        && group.filters.is_empty()
        && group.children.iter().all(|node| match node {
            svg::Node::Group(g) => placeless(g),
            svg::Node::Path(_) => true,
            svg::Node::Image(_) => false,
        })
}

/// Convert tree path data to Viso [`PathCmd`]s, transforming every
/// control/anchor point through `ts`.
fn lower_geometry(data: &svg::PathData, ts: &svg::Affine2) -> Vec<PathCmd> {
    let map = |p: svg::Vec2| {
        let q = ts.transform_point(p);
        Point::new(q.x, q.y)
    };
    data.segments()
        .iter()
        .map(|seg| match *seg {
            svg::Segment::MoveTo(p) => PathCmd::MoveTo(map(p)),
            svg::Segment::LineTo(p) => PathCmd::LineTo(map(p)),
            svg::Segment::QuadTo(c, p) => PathCmd::QuadTo(map(c), map(p)),
            svg::Segment::CubicTo(c0, c1, p) => PathCmd::CubicTo(map(c0), map(c1), map(p)),
            svg::Segment::Close => PathCmd::Close,
        })
        .collect()
}

/// A tree path's stroke of `color` mapped to a [`Stroke`]. Width and dashes
/// are scaled by the baked transform (unless `vector-effect:
/// non-scaling-stroke`); the stroke sits centered on the outline (SVG's
/// model).
fn solid_stroke(stroke: &svg::Stroke, ts: &svg::Affine2, color: Rgba) -> Stroke {
    let scale = if stroke.non_scaling {
        1.0
    } else {
        ts.mean_scale()
    };
    let dash = stroke.dasharray.as_ref().map(|d| {
        let d: Vec<f32> = d.iter().map(|v| v * scale).collect();
        DashPattern::new(&d, stroke.dashoffset * scale)
    });
    Stroke {
        width: stroke.width * scale,
        color,
        cap: map_cap(stroke.cap),
        join: map_join(stroke.join),
        miter_limit: stroke.miter_limit,
        align: StrokeAlign::Center,
        dash,
        hairline: false,
    }
}

/// A tree paint as the color a part draws in and the gradient it paints with
/// instead, if any, `opacity` its color's alpha; `None` for a paint that
/// draws nothing (a gradient without stops) or a pattern.
fn lower_paint(
    paint: &svg::Paint,
    ts: &svg::Affine2,
    opacity: f32,
) -> Option<(Rgba, Option<Arc<GradientPaint>>)> {
    let (stops, spread, gradient) = match paint {
        svg::Paint::Color(_) => return Some((solid_color(paint, opacity)?, None)),
        svg::Paint::LinearGradient(g) => (&g.stops, g.spread, Gradient::Linear(g)),
        svg::Paint::RadialGradient(g) => (&g.stops, g.spread, Gradient::Radial(g)),
        svg::Paint::Pattern(_) => return None,
    };
    let color = |c: svg::Color| Srgb::from_u8(c.r, c.g, c.b, c.a).into_linear_straight();
    match stops.as_slice() {
        [] => return None,
        [only] => {
            let mut c = color(only.color);
            c.a *= opacity;
            return Some((c, None));
        }
        _ => {}
    }
    let stops = stops
        .iter()
        .map(|s| GradientStop {
            offset: s.offset,
            color: color(s.color),
        })
        .collect();
    let at = |m: &svg::Affine2, x: f32, y: f32| {
        let q = m.transform_point(svg::Vec2::new(x, y));
        Point::new(q.x, q.y)
    };
    let mut lowered = match gradient {
        Gradient::Linear(g) => {
            // The ramp's parameter is linear in world space, `t = (x - p0) · w`
            // with `w` the gradient's axis carried by the inverse transpose,
            // so a skewed or stretched ramp keeps its isolines.
            let m = ts.pre_concat(&g.transform);
            let p0 = at(&m, g.x1, g.y1);
            let (dx, dy) = (g.x2 - g.x1, g.y2 - g.y1);
            let len2 = dx * dx + dy * dy;
            let inv = m.invert()?;
            let p1 = if len2 > 0.0 {
                let w = [
                    (inv.a * dx + inv.b * dy) / len2,
                    (inv.c * dx + inv.d * dy) / len2,
                ];
                let w2 = w[0] * w[0] + w[1] * w[1];
                if w2 > 0.0 {
                    Point::new(p0.x + w[0] / w2, p0.y + w[1] / w2)
                } else {
                    p0
                }
            } else {
                p0
            };
            GradientPaint::linear(p0, p1, stops)
        }
        // A circle about the end circle's center: a focal point and a
        // stretched ellipse draw as that circle.
        Gradient::Radial(g) => {
            let m = ts.pre_concat(&g.transform);
            GradientPaint::radial(at(&m, g.cx, g.cy), g.r * m.mean_scale(), stops)
        }
    };
    lowered.extend = match spread {
        svg::SpreadMethod::Pad => ExtendMode::Clamp,
        svg::SpreadMethod::Reflect => ExtendMode::Mirror,
        svg::SpreadMethod::Repeat => ExtendMode::Repeat,
    };
    // SVG interpolates in sRGB unless asked otherwise.
    lowered.interp = InterpolationSpace::Srgb;
    Some((Rgba::new(1.0, 1.0, 1.0, opacity), Some(Arc::new(lowered))))
}

/// The two gradient kinds a tree paint names.
enum Gradient<'a> {
    Linear(&'a svg::LinearGradient),
    Radial(&'a svg::RadialGradient),
}

/// Resolve a tree [`Paint`](svg::Paint) to straight-linear [`Rgba`] when it is
/// a solid color, multiplying its alpha by `opacity` (`[0,1]`). Gradient and
/// pattern paints return `None` (deferred to a later round).
fn solid_color(paint: &svg::Paint, opacity: f32) -> Option<Rgba> {
    match paint {
        svg::Paint::Color(c) => {
            let alpha = (c.a as f32 * opacity).round().clamp(0.0, 255.0) as u8;
            Some(Srgb::from_u8(c.r, c.g, c.b, alpha).into_linear_straight())
        }
        _ => None,
    }
}

fn map_cap(cap: svg::LineCap) -> LineCap {
    match cap {
        svg::LineCap::Butt => LineCap::Butt,
        svg::LineCap::Round => LineCap::Round,
        svg::LineCap::Square => LineCap::Square,
    }
}

/// `miter-clip`/`arcs` (SVG 2) have no distinct render variant and map to a
/// plain miter.
fn map_join(join: svg::LineJoin) -> LineJoin {
    match join {
        svg::LineJoin::Round => LineJoin::Round,
        svg::LineJoin::Bevel => LineJoin::Bevel,
        _ => LineJoin::Miter,
    }
}
