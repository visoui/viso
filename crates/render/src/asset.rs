//! Assets as the renderer draws them: a resource's identity, its format sniffed
//! from its bytes, a raster decoded to the texture convention, and a vector
//! scene placed into a box.
//!
//! A resource is named by the [`ResourceId`] of its path under the package's
//! `assets/` directory; the path exists only while compiling and packaging.
//! Every payload a resource takes on over a session — a build, an edit — has its
//! own [`ResourceRevision`].
//!
//! Rasters decode through `viso-image`, bounded by [`MAX_DIMENSION`] and
//! [`MAX_PIXELS`]; SVG through `viso-svg` and [`crate::svg`]. An image the
//! build converted to its target's texel format is read, not decoded: its
//! texels stay where the asset's bytes lie ([`decode_raster_asset`]).

use std::sync::Arc;

use crate::blend::Blend;
use crate::color_effect::ColorEffect;
use crate::layer_filter::LayerFilter;
use crate::primitive::{
    GradientPaint, ImageDraw, LayerClip, Path, PathCmd, PathPaint, Point, Primitive, Rect, Rgba,
};
use viso_gpu::TextureId;
use viso_math::Affine2;

pub use viso_image::raster::{
    AssetError, MAX_DIMENSION, MAX_PIXELS, RasterImage, Texels, decode_raster, decode_raster_asset,
    decode_raster_for,
};
/// A converted image's bytes: an image the build converted, or one made at
/// run time that needs no decode to show.
pub use viso_image::texture;
pub use viso_schema::resource::{
    AssetBytes, AssetFormat, AssetKind, ResourceId, ResourceRevision, normalize_path,
};

/// An asset decoded, by how it draws.
#[derive(Debug, Clone, PartialEq)]
pub enum DecodedAsset {
    Raster(RasterImage),
    Vector(VectorScene),
}

/// A vector asset: filled and stroked paths and raster images in its own
/// space, `(0, 0)` its top-left and `size` its natural extent, and the
/// layers that composite runs of them.
///
/// Its parts are drawn in one paint order, its images placed among its
/// paths: part `k` is the image whose [`at`](VectorImage::at) is `k`, or
/// else the next path. Layers name their runs in that order.
#[derive(Debug, Clone, PartialEq)]
pub struct VectorScene {
    pub paths: Arc<[Path]>,
    pub size: [f32; 2],
    /// In the order they open, one inside another after it.
    pub layers: Arc<[VectorLayer]>,
    /// In paint order.
    pub images: Arc<[VectorImage]>,
    /// The pixels its images sample, each a texture once resident in a
    /// window.
    pub rasters: Arc<[Arc<RasterImage>]>,
    /// Its layers' color effects, in order; a lookup's table names its
    /// raster in [`rasters`](Self::rasters) by index.
    pub effects: Arc<[ColorEffect]>,
    /// Its layers' filters, in order, in the scene's space; a noise's lattice
    /// names its raster in [`rasters`](Self::rasters) by index.
    pub filters: Arc<[LayerFilter]>,
}

/// A raster image among a vector scene's paths.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct VectorImage {
    /// Its place in the scene's paint order: the parts drawn before it.
    pub at: u32,
    /// How it draws, in the scene's space; its texture's index names its
    /// raster in [`VectorScene::rasters`].
    pub draw: ImageDraw,
}

/// A layer over a run of a vector scene's parts: what lies under it drawn
/// offscreen where it asks for it, cut to its clip, recolored, blurred and
/// composited by its blend at its opacity.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct VectorLayer {
    /// The parts it holds, in paint order: from `first` up to `end`.
    pub first: u32,
    pub end: u32,
    /// Its clip, in the scene's space.
    pub clip: Rect,
    pub opacity: f32,
    /// Its content's blur, in the scene's units.
    pub blur: f32,
    /// Its color effects: [`VectorScene::effects`] from the first up to the
    /// second.
    pub effects: [u32; 2],
    /// Its filters: [`VectorScene::filters`] from the first up to the second.
    pub filters: [u32; 2],
    pub blend: Blend,
    pub isolate: bool,
}

impl VectorScene {
    /// The scene of `paths`, `size` its natural extent, no layers.
    pub fn new(paths: impl Into<Arc<[Path]>>, size: [f32; 2]) -> VectorScene {
        VectorScene {
            paths: paths.into(),
            size,
            layers: Arc::from([]),
            images: Arc::from([]),
            rasters: Arc::from([]),
            effects: Arc::from([]),
            filters: Arc::from([]),
        }
    }

    /// The scene of `prims`: their paths and images, and their layers' runs,
    /// markers and clips (other primitives are dropped). An image's texture
    /// index names its raster in [`with_rasters`](Self::with_rasters)'.
    pub fn of_primitives(prims: Vec<Primitive>, size: [f32; 2]) -> VectorScene {
        let mut paths = Vec::new();
        let mut images: Vec<VectorImage> = Vec::new();
        // Parts so far, paths and images.
        let mut parts = 0u32;
        let mut layers: Vec<VectorLayer> = Vec::new();
        let mut effects: Vec<ColorEffect> = Vec::new();
        let mut filters: Vec<LayerFilter> = Vec::new();
        let mut open: Vec<usize> = Vec::new();
        // Markers follow their layer before its content.
        let mut marking = false;
        for prim in prims {
            match prim {
                Primitive::Path(path) => {
                    marking = false;
                    paths.push(*path);
                    parts += 1;
                }
                Primitive::Image(draw) => {
                    marking = false;
                    images.push(VectorImage { at: parts, draw });
                    parts += 1;
                }
                Primitive::Layer(l) => {
                    open.push(layers.len());
                    layers.push(VectorLayer {
                        first: parts,
                        end: parts,
                        clip: l.clip,
                        opacity: l.opacity,
                        blur: l.blur_sigma,
                        effects: [effects.len() as u32; 2],
                        filters: [filters.len() as u32; 2],
                        blend: Blend::SrcOver,
                        isolate: false,
                    });
                    marking = true;
                }
                Primitive::ColorEffect(e) if marking => {
                    effects.push(*e);
                    layers.last_mut().expect("a layer is open").effects[1] = effects.len() as u32;
                }
                Primitive::LayerFilter(f) if marking => {
                    filters.push(*f);
                    layers.last_mut().expect("a layer is open").filters[1] = filters.len() as u32;
                }
                Primitive::Blend(b) if marking => {
                    layers.last_mut().expect("a layer is open").blend = b;
                }
                Primitive::Isolate if marking => {
                    layers.last_mut().expect("a layer is open").isolate = true;
                }
                Primitive::LayerEnd => {
                    marking = false;
                    if let Some(at) = open.pop() {
                        let end = parts;
                        if end == layers[at].first {
                            // Empty, and so is everything opened inside it.
                            layers.truncate(at);
                        } else {
                            layers[at].end = end;
                        }
                    }
                }
                _ => marking = false,
            }
        }
        // Left open, a layer holds the rest.
        for at in open {
            layers[at].end = parts;
        }
        layers.retain(|l| l.end > l.first);
        VectorScene {
            paths: paths.into(),
            size,
            layers: layers.into(),
            images: images.into(),
            rasters: Arc::from([]),
            effects: effects.into(),
            filters: filters.into(),
        }
    }

    /// The scene with `rasters` for its images to sample; an image naming
    /// none of them is dropped.
    pub fn with_rasters(mut self, rasters: Vec<Arc<RasterImage>>) -> VectorScene {
        if self
            .images
            .iter()
            .any(|i| i.draw.texture.index as usize >= rasters.len())
        {
            // Its place in the order goes with it: the parts after move up.
            let mut kept = Vec::with_capacity(self.images.len());
            let mut dropped = Vec::new();
            for image in self.images.iter() {
                if (image.draw.texture.index as usize) < rasters.len() {
                    kept.push(*image);
                } else {
                    dropped.push(image.at);
                }
            }
            let shift = |k: u32| k - dropped.iter().filter(|&&d| d < k).count() as u32;
            for image in &mut kept {
                image.at = shift(image.at);
            }
            let mut layers: Vec<VectorLayer> = self.layers.to_vec();
            for l in &mut layers {
                l.first = shift(l.first);
                l.end = shift(l.end);
            }
            layers.retain(|l| l.end > l.first);
            self.images = kept.into();
            self.layers = layers.into();
        }
        self.rasters = rasters.into();
        self
    }

    /// About the bytes it holds.
    pub fn bytes(&self) -> u64 {
        let cmds: usize = self.paths.iter().map(|p| p.cmds.capacity()).sum();
        let texels: usize = self.rasters.iter().map(|r| r.texels.len()).sum();
        (self.paths.len() * size_of::<Path>()
            + cmds * size_of::<PathCmd>()
            + self.layers.len() * size_of::<VectorLayer>()
            + self.images.len() * size_of::<VectorImage>()
            + self.effects.len() * size_of::<ColorEffect>()
            + self.filters.len() * size_of::<LayerFilter>()
            + texels) as u64
    }

    /// Its paths and layers placed into `rect` as [`place`](Self::place)
    /// places them, appended to `out` in paint order; its images are left
    /// out (see [`place_with`](Self::place_with)).
    pub fn place_into(&self, rect: Rect, tint: Option<Rgba>, out: &mut Vec<Primitive>) {
        self.place_with(rect, tint, &[], out);
    }

    /// Its parts placed into `rect` as [`place_into`](Self::place_into)
    /// places them, its images sampling `textures`, one for each of its
    /// [`rasters`](Self::rasters) (an image whose texture is not there yet
    /// is left out), and painted in `tint`'s color as its paths are, each
    /// texel's alpha scaled by the tint's and the image's own.
    pub fn place_with(
        &self,
        rect: Rect,
        tint: Option<Rgba>,
        textures: &[TextureId],
        out: &mut Vec<Primitive>,
    ) {
        if self.layers.is_empty() && self.images.is_empty() {
            out.extend(self.place(rect, tint).map(Primitive::from));
            return;
        }
        let sx = if self.size[0] > 0.0 {
            rect.w / self.size[0]
        } else {
            0.0
        };
        let sy = if self.size[1] > 0.0 {
            rect.h / self.size[1]
        } else {
            0.0
        };
        let scale = (sx * sy).abs().sqrt();
        let mut open: Vec<u32> = Vec::new();
        let mut next = 0usize;
        let mut paths = self.place(rect, tint);
        let mut images = self.images.iter().peekable();
        let parts = (self.paths.len() + self.images.len()) as u32;
        for i in 0..parts {
            while open.last().is_some_and(|&end| end <= i) {
                open.pop();
                out.push(Primitive::LayerEnd);
            }
            while let Some(l) = self.layers.get(next).filter(|l| l.first == i) {
                next += 1;
                let (x0, x1) = (rect.x + l.clip.x * sx, rect.x + (l.clip.x + l.clip.w) * sx);
                let (y0, y1) = (rect.y + l.clip.y * sy, rect.y + (l.clip.y + l.clip.h) * sy);
                out.push(Primitive::Layer(LayerClip {
                    clip: Rect {
                        x: x0.min(x1),
                        y: y0.min(y1),
                        w: (x1 - x0).abs(),
                        h: (y1 - y0).abs(),
                    },
                    opacity: l.opacity,
                    blur_sigma: l.blur * scale,
                    backdrop_sigma: 0.0,
                }));
                if l.blend != Blend::SrcOver {
                    out.push(Primitive::Blend(l.blend));
                }
                let [from, to] = l.effects.map(|k| k as usize);
                for effect in self.effects.get(from..to).unwrap_or(&[]) {
                    let effect = match *effect {
                        ColorEffect::Lookup(mut lookup) => {
                            let Some(&t) = textures.get(lookup.table.index as usize) else {
                                continue;
                            };
                            lookup.table = t;
                            ColorEffect::Lookup(lookup)
                        }
                        other => other,
                    };
                    out.push(Primitive::ColorEffect(Box::new(effect)));
                }
                let [from, to] = l.filters.map(|k| k as usize);
                for filter in self.filters.get(from..to).unwrap_or(&[]) {
                    if let Some(f) = placed_filter(filter, rect, [sx, sy], textures) {
                        out.push(Primitive::LayerFilter(Box::new(f)));
                    }
                }
                if l.isolate {
                    out.push(Primitive::Isolate);
                }
                open.push(l.end);
            }
            match images.next_if(|image| image.at == i) {
                Some(image) => {
                    let Some(&texture) = textures.get(image.draw.texture.index as usize) else {
                        continue;
                    };
                    let r = image.draw.rect;
                    let (x0, x1) = (rect.x + r.x * sx, rect.x + (r.x + r.w) * sx);
                    let (y0, y1) = (rect.y + r.y * sy, rect.y + (r.y + r.h) * sy);
                    let t = image.draw.tint;
                    out.push(Primitive::Image(ImageDraw {
                        rect: Rect {
                            x: x0.min(x1),
                            y: y0.min(y1),
                            w: (x1 - x0).abs(),
                            h: (y1 - y0).abs(),
                        },
                        tint: tint.map_or(t, |c| Rgba { a: t.a * c.a, ..c }),
                        texture,
                        recolor: image.draw.recolor || tint.is_some(),
                        ..image.draw
                    }));
                }
                None => {
                    if let Some(path) = paths.next() {
                        out.push(Primitive::from(path));
                    }
                }
            }
        }
        for _ in open {
            out.push(Primitive::LayerEnd);
        }
    }

    /// Its paths placed into `rect`, stretched to fill it, each painted in
    /// `tint`'s color when given, its own alpha scaled by the tint's: a
    /// one-color icon takes the tint whatever color it was drawn in.
    pub fn place<'s>(&'s self, rect: Rect, tint: Option<Rgba>) -> impl Iterator<Item = Path> + 's {
        let sx = if self.size[0] > 0.0 {
            rect.w / self.size[0]
        } else {
            0.0
        };
        let sy = if self.size[1] > 0.0 {
            rect.h / self.size[1]
        } else {
            0.0
        };
        let at = move |p: Point| Point {
            x: rect.x + p.x * sx,
            y: rect.y + p.y * sy,
        };
        // A stroke scales by the geometric mean, exact for a uniform scale.
        let width_scale = (sx * sy).abs().sqrt();
        let tinted = move |c: Rgba| match tint {
            Some(t) => Rgba { a: c.a * t.a, ..t },
            None => c,
        };
        self.paths.iter().map(move |path| Path {
            cmds: path
                .cmds
                .iter()
                .map(|cmd| match *cmd {
                    PathCmd::MoveTo(p) => PathCmd::MoveTo(at(p)),
                    PathCmd::LineTo(p) => PathCmd::LineTo(at(p)),
                    PathCmd::QuadTo(c, p) => PathCmd::QuadTo(at(c), at(p)),
                    PathCmd::CubicTo(a, b, p) => PathCmd::CubicTo(at(a), at(b), at(p)),
                    PathCmd::Close => PathCmd::Close,
                })
                .collect(),
            fill: path.fill.map(tinted),
            stroke: path.stroke.map(|mut s| {
                s.width *= width_scale;
                s.color = tinted(s.color);
                if let Some(dash) = &mut s.dash {
                    for seg in &mut dash.segments {
                        *seg *= width_scale;
                    }
                    dash.offset *= width_scale;
                }
                s
            }),
            shadow: path.shadow,
            paint: if path.paint.is_solid() {
                PathPaint::default()
            } else {
                let place = |g: &Arc<GradientPaint>| {
                    let mut g = g.placed(&Affine2::new(sx, 0.0, 0.0, sy, rect.x, rect.y));
                    // The part's color carries the tint's alpha; the stops
                    // take its color.
                    for stop in &mut g.stops {
                        stop.color = Rgba {
                            a: stop.color.a,
                            ..tinted(stop.color)
                        };
                    }
                    Arc::new(g)
                };
                PathPaint {
                    fill: path.paint.fill.as_ref().map(place),
                    stroke: path.paint.stroke.as_ref().map(place),
                    text: path.paint.text,
                }
            },
        })
    }
}

/// `filter`, in a scene placed into `rect` at `scale` scene units a point,
/// its lattice sampling `textures`; `None` where its lattice is not resident
/// or the scene is flattened.
fn placed_filter(
    filter: &LayerFilter,
    rect: Rect,
    [sx, sy]: [f32; 2],
    textures: &[TextureId],
) -> Option<LayerFilter> {
    if sx == 0.0 || sy == 0.0 {
        return None;
    }
    let placed = |n: &crate::layer_filter::Turbulence| {
        let lattice = *textures.get(n.lattice.index as usize)?;
        let [a, b, c, d, e, f] = n.to_noise;
        // A point `(x, y)` is the scene's `((x - rect.x) / sx, (y - rect.y) / sy)`.
        let (a, b, c, d) = (a / sx, b / sx, c / sy, d / sy);
        Some(crate::layer_filter::Turbulence {
            lattice,
            to_noise: [
                a,
                b,
                c,
                d,
                e - a * rect.x - c * rect.y,
                f - b * rect.x - d * rect.y,
            ],
            ..*n
        })
    };
    Some(match filter {
        LayerFilter::Morphology { radius, dilate } => LayerFilter::Morphology {
            radius: [radius[0] * sx.abs(), radius[1] * sy.abs()],
            dilate: *dilate,
        },
        LayerFilter::Turbulence(n) => LayerFilter::Turbulence(placed(n)?),
        LayerFilter::Displace(d) => LayerFilter::Displace(crate::layer_filter::Displace {
            noise: placed(&d.noise)?,
            ..*d
        }),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_path_normalizes_to_one_spelling_and_never_leaves_assets() {
        assert_eq!(
            normalize_path("images/./icons//a.png").as_deref(),
            Some("images/icons/a.png")
        );
        assert_eq!(
            normalize_path("images\\a.png").as_deref(),
            Some("images/a.png")
        );
        for bad in [
            "/etc/passwd",
            "../secret.png",
            "a/../../b",
            "",
            "./",
            "C:/x.png",
        ] {
            assert_eq!(normalize_path(bad), None, "{bad}");
        }
        assert_eq!(
            ResourceId::of("images/a.png"),
            ResourceId::of(&normalize_path("images//a.png").unwrap())
        );
        assert_ne!(ResourceId::of("a.png"), ResourceId::of("b.png"));
    }

    #[test]
    fn a_vector_scene_stretches_into_its_box_and_takes_a_tint() {
        let path = Path {
            cmds: vec![
                PathCmd::MoveTo(Point { x: 0.0, y: 0.0 }),
                PathCmd::LineTo(Point { x: 10.0, y: 20.0 }),
                PathCmd::Close,
            ],
            fill: Some(Rgba {
                r: 1.0,
                g: 0.5,
                b: 0.0,
                a: 1.0,
            }),
            stroke: Some(crate::primitive::Stroke::new(
                2.0,
                Rgba {
                    r: 0.0,
                    g: 0.0,
                    b: 0.0,
                    a: 1.0,
                },
            )),
            shadow: None,
            paint: Default::default(),
        };
        let scene = VectorScene::new(vec![path], [10.0, 20.0]);
        let rect = Rect {
            x: 100.0,
            y: 50.0,
            w: 40.0,
            h: 80.0,
        };
        let tint = Rgba {
            r: 0.0,
            g: 0.0,
            b: 1.0,
            a: 0.5,
        };
        let placed: Vec<Path> = scene.place(rect, Some(tint)).collect();
        assert_eq!(
            placed[0].cmds[1],
            PathCmd::LineTo(Point { x: 140.0, y: 130.0 })
        );
        assert_eq!(placed[0].stroke.unwrap().width, 8.0);
        // Orange and black alike take the tint's color, at its alpha.
        assert_eq!(placed[0].fill, Some(tint));
        assert_eq!(placed[0].stroke.unwrap().color, tint);
    }

    #[test]
    fn a_tinted_vector_scene_paints_its_images_in_the_tint() {
        let half = Rgba::new(1.0, 1.0, 1.0, 0.5);
        let image = ImageDraw {
            tint: half,
            ..ImageDraw::new(Rect::new(0.0, 0.0, 5.0, 5.0), TextureId::new(0))
        };
        let scene = VectorScene::of_primitives(vec![Primitive::Image(image)], [10.0, 10.0]);
        let placed = |tint| {
            let mut out = Vec::new();
            scene.place_with(
                Rect::new(0.0, 0.0, 20.0, 20.0),
                tint,
                &[TextureId::new(7)],
                &mut out,
            );
            match out.as_slice() {
                [Primitive::Image(draw)] => *draw,
                other => panic!("{other:?}"),
            }
        };
        let tint = Rgba::new(0.0, 0.0, 1.0, 0.5);
        let tinted = placed(Some(tint));
        assert!(tinted.recolor);
        assert_eq!(tinted.tint, Rgba::new(0.0, 0.0, 1.0, 0.25));
        assert_eq!(tinted.texture, TextureId::new(7));
        assert_eq!(tinted.rect, Rect::new(0.0, 0.0, 10.0, 10.0));
        let plain = placed(None);
        assert!(!plain.recolor, "untinted, an image keeps its colors");
        assert_eq!(plain.tint, half);
    }
}
