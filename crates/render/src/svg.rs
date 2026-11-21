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
//! Group opacity is multiplied into each descendant's paint alpha (exact for
//! non-overlapping content). A radial gradient draws as a circle about its
//! end circle's center, its focal point and any stretch left out.
//!
//! Clipping is done on the geometry: a clip path's children union into a
//! region (each by its clip rule), nested clips intersect it, and every path
//! under it is cut to it ([`boolean`](crate::path::boolean)), its stroke as
//! the outline the stroke covers. A mask clips to its region and the shapes
//! it paints, its content's strongest luminance (or alpha) scaling the
//! opacity under it. A pattern paint tiles its content over the shape, each
//! tile cut to the tile and the shape. An even-odd fill is turned into loops
//! that fill alike under the renderer's rule. Images, text and filters are
//! skipped (a filtered group's content still renders).

use viso_math::{Point as MPoint, Rect};

use crate::asset::{
    AssetBytes, AssetError, AssetFormat, AssetKind, DecodedAsset, decode_raster_asset,
};

pub use viso_svg::{SvgError, tree};

/// A parsed SVG document lowered to a retained primitive scene.
///
/// `prims` is in document paint order (a group's children after the group's
/// earlier siblings), ready to hand to the renderer or cache as Render IR.
/// `size` is the document's intrinsic size in its user-space units (the resolved
/// `width`/`height`, i.e. the `viewBox` mapped through any outer dimensions),
/// the natural layout box for the asset.
#[derive(Debug, Clone, PartialEq)]
pub struct SvgScene {
    /// The lowered primitives, in paint order.
    pub prims: Vec<Primitive>,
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
        let paths: Vec<crate::primitive::Path> = self
            .prims
            .into_iter()
            .filter_map(|prim| match prim {
                Primitive::Path(path) => Some(*path),
                _ => None,
            })
            .collect();
        crate::asset::VectorScene {
            paths: paths.into(),
            size: [self.size.0, self.size.1],
        }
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

/// A parsed SVG document whose SMIL animations play: parsed once, lowered
/// at any time ([`scene_at`](Self::scene_at)) with every animation sampled
/// there, so a frame clock drives it without parsing again.
#[derive(Debug, Clone)]
pub struct SvgAnimation {
    tree: tree::Tree,
    /// When its last animation ends, if one does; infinite when one runs on.
    end: Option<f32>,
}

impl SvgAnimation {
    /// Parse SVG `bytes`, keeping their animations.
    ///
    /// # Errors
    ///
    /// Bytes that are not a valid SVG document.
    pub fn parse(bytes: &[u8]) -> Result<SvgAnimation, SvgError> {
        let tree = viso_svg::parse(bytes)?;
        let mut end: Option<f32> = None;
        visit_groups(&tree.root, &mut |g| {
            for a in &g.animations {
                let e = a.end();
                end = Some(end.map_or(e, |x: f32| x.max(e)));
            }
        });
        Ok(SvgAnimation { tree, end })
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
        SvgScene {
            prims: lower_tree_at(&self.tree, seconds),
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

use crate::path::{BoolOp, FillRule, OffsetJoin, boolean, stroke_outline};
use crate::primitive::{
    DashPattern, GradientPaint, GradientStop, LineCap, LineJoin, Path, PathCmd, PathPaint, Point,
    Primitive, Rgba, Stroke, StrokeAlign,
};
use viso_math::{ExtendMode, InterpolationSpace, Srgb};

use viso_svg::tree as svg;

/// Lower every representable path of `tree` as it shows at `time`
/// seconds, in paint order.
pub(crate) fn lower_tree_at(tree: &svg::Tree, time: f32) -> Vec<Primitive> {
    let mut prims = Vec::new();
    let mut cx = Walk {
        time,
        out: &mut prims,
    };
    walk_group(&tree.root, &svg::Affine2::IDENTITY, 1.0, None, &mut cx);
    prims
}

/// What a walk carries: the time it samples animations at and where its
/// primitives go.
struct Walk<'a> {
    time: f32,
    out: &'a mut Vec<Primitive>,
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
    let mut region: Region = Vec::new();
    clip.root.for_each_path(&ts, &mut |p, m| {
        let r = p.fill.as_ref().map_or(svg::FillRule::NonZero, |f| f.rule);
        let geometry = lower_geometry(&p.data, m);
        region = boolean(
            &region,
            FillRule::NonZero,
            &geometry,
            rule(r),
            BoolOp::Union,
            CUT_TOLERANCE,
        );
    });
    match &clip.clip_path {
        Some(inner) => intersect(&region, &clip_region(inner, &ts)),
        None => region,
    }
}

/// The region a mask shows through, under `ts`, and how strongly: its rect
/// cut to the shapes its content paints, and its content's strongest
/// luminance (or alpha) times opacity.
fn mask_region(mask: &svg::Mask, ts: &svg::Affine2) -> (Region, f32) {
    let r = mask.rect;
    let rect = lower_rect(r.x, r.y, r.w, r.h, ts);
    let mut shapes: Region = Vec::new();
    let mut strength = 0.0f32;
    let mut paint_of = |paint: &svg::Paint, opacity: f32| {
        let (c, a) = match paint {
            svg::Paint::Color(c) => (*c, c.a as f32 / 255.0),
            svg::Paint::LinearGradient(g) => match g.stops.iter().max_by_key(|s| s.color.a) {
                Some(s) => (s.color, s.color.a as f32 / 255.0),
                None => return,
            },
            svg::Paint::RadialGradient(g) => match g.stops.iter().max_by_key(|s| s.color.a) {
                Some(s) => (s.color, s.color.a as f32 / 255.0),
                None => return,
            },
            svg::Paint::Pattern(_) => (svg::Color::new(255, 255, 255, 255), 1.0),
        };
        let lum = match mask.kind {
            svg::MaskType::Luminance => {
                let lin = Srgb::from_u8(c.r, c.g, c.b, 255).into_linear_straight();
                0.2125 * lin.r + 0.7154 * lin.g + 0.0721 * lin.b
            }
            svg::MaskType::Alpha => 1.0,
        };
        strength = strength.max(lum * a * opacity);
    };
    mask.root.for_each_path(ts, &mut |p, m| {
        if let Some(f) = &p.fill {
            paint_of(&f.paint, f.opacity);
            let geometry = lower_geometry(&p.data, m);
            shapes = boolean(
                &shapes,
                FillRule::NonZero,
                &geometry,
                rule(f.rule),
                BoolOp::Union,
                CUT_TOLERANCE,
            );
        }
        if let Some(st) = &p.stroke {
            paint_of(&st.paint, st.opacity);
            let outline = stroke_outline(
                &lower_geometry(&p.data, m),
                st.width * m.mean_scale(),
                map_cap(st.cap),
                offset_join(st.join, st.miter_limit),
                CUT_TOLERANCE,
            );
            shapes = boolean(
                &shapes,
                FillRule::NonZero,
                &outline,
                FillRule::NonZero,
                BoolOp::Union,
                CUT_TOLERANCE,
            );
        }
    });
    let mut region = intersect(&rect, &shapes);
    if let Some(inner) = &mask.mask {
        let (cut, s) = mask_region(inner, ts);
        region = intersect(&region, &cut);
        strength *= s;
    }
    (region, strength.clamp(0.0, 1.0))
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
    cx: &mut Walk<'_>,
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
    let mut opacity = opacity * own;
    let mut kept: Option<Region> = clip.cloned();
    if let Some(cp) = &group.clip_path {
        let region = clip_region(cp, &ts);
        kept = Some(match kept {
            Some(k) => intersect(&k, &region),
            None => region,
        });
    }
    if let Some(mask) = &group.mask {
        let (region, strength) = mask_region(mask, &ts);
        opacity *= strength;
        kept = Some(match kept {
            Some(k) => intersect(&k, &region),
            None => region,
        });
    }
    // Clipped to nothing: nothing under it draws.
    if kept.as_ref().is_some_and(Vec::is_empty) || opacity <= 0.0 {
        return;
    }
    let clip = kept.as_ref();
    let paints = group.animations.iter().any(|a| {
        !matches!(
            a.target,
            svg::AnimTarget::Opacity | svg::AnimTarget::Transform(_)
        )
    });
    for node in &group.children {
        match node {
            svg::Node::Group(g) => walk_group(g, &ts, opacity, clip, cx),
            svg::Node::Path(p) if paints => {
                let p = animated_path(p, &group.animations, cx.time);
                lower_path(&p, &ts, opacity, clip, cx);
            }
            svg::Node::Path(p) => lower_path(p, &ts, opacity, clip, cx),
            // Images are their own lane.
            svg::Node::Image(_) => {}
        }
    }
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
    cx: &mut Walk<'_>,
) {
    let cmds = lower_geometry(&path.data, ts);
    if cmds.is_empty() {
        return;
    }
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
    if clip.is_none() && !even_odd && !fill_pattern && !stroke_pattern {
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
        let cut = clip.is_some() || stroke_pattern;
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
                let width = if st.non_scaling {
                    st.width
                } else {
                    st.width * ts.mean_scale()
                };
                let outline = stroke_outline(
                    &cmds,
                    width,
                    map_cap(st.cap),
                    offset_join(st.join, st.miter_limit),
                    CUT_TOLERANCE,
                );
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
fn tile(pat: &svg::Pattern, ts: &svg::Affine2, area: &Region, opacity: f32, cx: &mut Walk<'_>) {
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
    for j in j0..j1 {
        for i in i0..i1 {
            let (x, y) = (r.x + i as f32 * w, r.y + j as f32 * h);
            let cell = intersect(&lower_rect(x, y, w, h, &m), area);
            if cell.is_empty() {
                continue;
            }
            let at = m.pre_concat(&svg::Affine2::translate(x, y));
            walk_group(&pat.root, &at, opacity, Some(&cell), cx);
        }
    }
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
