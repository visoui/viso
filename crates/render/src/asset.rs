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
use crate::color_effect::{ColorEffect, ColorMatrix};
use crate::primitive::{
    GradientKind, GradientPaint, LayerClip, Path, PathCmd, PathPaint, Point, Primitive, Rect, Rgba,
};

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

/// A vector asset: filled and stroked paths in its own space, `(0, 0)` its
/// top-left and `size` its natural extent, and the layers that composite
/// runs of them.
#[derive(Debug, Clone, PartialEq)]
pub struct VectorScene {
    pub paths: Arc<[Path]>,
    pub size: [f32; 2],
    /// In the order they open, one inside another after it.
    pub layers: Arc<[VectorLayer]>,
}

/// A layer over a run of a vector scene's paths: what lies under it drawn
/// offscreen where it asks for it, cut to its clip, recolored, blurred and
/// composited by its blend at its opacity.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct VectorLayer {
    /// The paths it holds: from `first` up to `end`.
    pub first: u32,
    pub end: u32,
    /// Its clip, in the scene's space.
    pub clip: Rect,
    pub opacity: f32,
    /// Its content's blur, in the scene's units.
    pub blur: f32,
    pub matrix: Option<ColorMatrix>,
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
        }
    }

    /// The scene of `prims`: their paths, and their layers' runs, markers
    /// and clips (other primitives are dropped).
    pub fn of_primitives(prims: Vec<Primitive>, size: [f32; 2]) -> VectorScene {
        let mut paths = Vec::new();
        let mut layers: Vec<VectorLayer> = Vec::new();
        let mut open: Vec<usize> = Vec::new();
        // Markers follow their layer before its content.
        let mut marking = false;
        for prim in prims {
            match prim {
                Primitive::Path(path) => {
                    marking = false;
                    paths.push(*path);
                }
                Primitive::Layer(l) => {
                    open.push(layers.len());
                    layers.push(VectorLayer {
                        first: paths.len() as u32,
                        end: paths.len() as u32,
                        clip: l.clip,
                        opacity: l.opacity,
                        blur: l.blur_sigma,
                        matrix: None,
                        blend: Blend::SrcOver,
                        isolate: false,
                    });
                    marking = true;
                }
                // A scene's effects are matrices (gamma has no vector source).
                Primitive::ColorEffect(e) if marking => {
                    if let ColorEffect::ColorMatrix(m) = *e {
                        let layer = layers.last_mut().expect("a layer is open");
                        layer.matrix = Some(layer.matrix.map_or(m, |o| o.then(&m)));
                    }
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
                        let end = paths.len() as u32;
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
            layers[at].end = paths.len() as u32;
        }
        layers.retain(|l| l.end > l.first);
        VectorScene {
            paths: paths.into(),
            size,
            layers: layers.into(),
        }
    }

    /// About the bytes it holds.
    pub fn bytes(&self) -> u64 {
        let cmds: usize = self.paths.iter().map(|p| p.cmds.capacity()).sum();
        (self.paths.len() * size_of::<Path>()
            + cmds * size_of::<PathCmd>()
            + self.layers.len() * size_of::<VectorLayer>()) as u64
    }

    /// Its paths and layers placed into `rect` as [`place`](Self::place)
    /// places them, appended to `out` in paint order.
    pub fn place_into(&self, rect: Rect, tint: Option<Rgba>, out: &mut Vec<Primitive>) {
        if self.layers.is_empty() {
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
        for (i, path) in self.place(rect, tint).enumerate() {
            let i = i as u32;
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
                if let Some(m) = l.matrix {
                    out.push(Primitive::ColorEffect(Box::new(ColorEffect::ColorMatrix(
                        m,
                    ))));
                }
                if l.isolate {
                    out.push(Primitive::Isolate);
                }
                open.push(l.end);
            }
            out.push(Primitive::from(path));
        }
        for _ in open {
            out.push(Primitive::LayerEnd);
        }
    }

    /// Its paths placed into `rect`, stretched to fill it, each color multiplied
    /// by `tint` when given (white keeps the colors, a color with full alpha
    /// recolors a monochrome icon by its alpha).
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
            Some(t) => Rgba {
                r: c.r * t.r,
                g: c.g * t.g,
                b: c.b * t.b,
                a: c.a * t.a,
            },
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
                    let mut g = GradientPaint::clone(g);
                    g.p0 = at(g.p0);
                    match g.kind {
                        GradientKind::Linear => g.p1 = at(g.p1),
                        GradientKind::Radial => g.p1.x *= width_scale,
                        GradientKind::Sweep => {}
                    }
                    // The part's color carries the tint's alpha; the stops
                    // take its hue.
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
                }
            },
        })
    }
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
        assert_eq!(
            placed[0].fill,
            Some(Rgba {
                r: 0.0,
                g: 0.0,
                b: 0.0,
                a: 0.5
            })
        );
    }
}
