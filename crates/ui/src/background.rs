//! Background layers: the colors, gradients and images a node's box paints
//! over its fill, bottom to top, each rounded by the box's corners.
//!
//! The box's base color stays its fill, the fast path every box takes and
//! the one a background transition moves; layers are for the boxes that ask
//! for more. A gradient spans the whole box: a linear one along a CSS angle,
//! a radial one from a point of the box out to its farthest corner. An image
//! is placed by its fit and faded by its opacity, and draws nothing until it
//! is resident. The table is cold: one entry for each node with layers, kept
//! in slot order so paint finds a node's in a binary search and a tree with
//! none checks an empty table.

use crate::asset::{AssetDraw, AssetFit};
use crate::component::NodeStore;
use crate::layout::{Inset, Vec2};
use crate::node::NodeId;
use std::sync::Arc;
use viso_render::asset::ResourceId;
use viso_render::{
    Corners, ExtendMode, Gradient, GradientKind, GradientStop, InterpolationSpace, LayerClip,
    MeshGradient, Point, Primitive, Rect, Rgba, RoundMask,
};

/// One layer of a box's background.
#[derive(Debug, Clone, PartialEq)]
pub enum FillLayer {
    /// A flat color.
    Color(Rgba),
    /// A gradient along `angle` (radians, CSS: zero up, clockwise) across
    /// the whole box.
    Linear {
        angle: f32,
        stops: Box<[GradientStop]>,
        inset: Inset,
    },
    /// A circular gradient from `center` (a fraction of its area on each
    /// axis) out to the area's farthest corner.
    Radial {
        center: Vec2,
        stops: Box<[GradientStop]>,
        inset: Inset,
    },
    /// A gradient turning about `center` (a fraction of its area on each
    /// axis), from `angle` (radians, CSS: zero up, clockwise) round a full
    /// turn.
    Conic {
        center: Vec2,
        angle: f32,
        stops: Box<[GradientStop]>,
        inset: Inset,
    },
    /// An image placed by `fit` and faded by `opacity`.
    Image {
        resource: ResourceId,
        fit: AssetFit,
        opacity: f32,
        inset: Inset,
    },
    /// A grid of `columns` × `rows` colored points over the area, each at a
    /// fraction of it, row by row from the top-left, the colors blending
    /// smoothly between them in OkLab, or straight between neighbours when
    /// not `smooth`. Nothing draws unless there is a point and a color for
    /// each place of the grid.
    Mesh {
        columns: u16,
        rows: u16,
        points: Arc<[Point]>,
        colors: Arc<[Rgba]>,
        smooth: bool,
        inset: Inset,
    },
}

impl FillLayer {
    /// The stops of `colors` at `at` (evenly spread when `at` is empty or
    /// not one per color), in ascending order.
    pub fn stops(colors: &[Rgba], at: &[f32]) -> Box<[GradientStop]> {
        let last = colors.len().saturating_sub(1).max(1) as f32;
        let mut stops: Vec<GradientStop> = colors
            .iter()
            .enumerate()
            .map(|(i, &color)| GradientStop {
                offset: match at.len() == colors.len() {
                    true => at[i].clamp(0.0, 1.0),
                    false => i as f32 / last,
                },
                color,
            })
            .collect();
        stops.sort_by(|a, b| a.offset.total_cmp(&b.offset));
        stops.into()
    }

    /// The gradient a gradient layer paints over `world`: its kind, its
    /// line's two points (a radial one's second its radius, a conic one's
    /// its start turn) and its stops. `None` for a layer that is not a
    /// gradient.
    pub(crate) fn gradient_line(
        &self,
        world: Rect,
    ) -> Option<(GradientKind, Point, Point, &[GradientStop])> {
        let at = |c: Vec2| Point::new(world.x + world.w * c.x, world.y + world.h * c.y);
        Some(match self {
            FillLayer::Linear { angle, stops, .. } => {
                // The CSS gradient line: through the center along the angle,
                // as long as the box's extent along it, so the corners take
                // the end colors.
                let center = at(Vec2::new(0.5, 0.5));
                let (sin, cos) = angle.sin_cos();
                let half = (world.w * sin.abs() + world.h * cos.abs()) * 0.5;
                let (dx, dy) = (sin * half, -cos * half);
                (
                    GradientKind::Linear,
                    Point::new(center.x - dx, center.y - dy),
                    Point::new(center.x + dx, center.y + dy),
                    stops,
                )
            }
            FillLayer::Radial { center, stops, .. } => {
                let origin = at(*center);
                let reach_x = (origin.x - world.x).max(world.x + world.w - origin.x);
                let reach_y = (origin.y - world.y).max(world.y + world.h - origin.y);
                (
                    GradientKind::Radial,
                    origin,
                    Point::new(reach_x.hypot(reach_y), 0.0),
                    stops,
                )
            }
            // A sweep starts along +x and turns clockwise on screen; CSS's
            // zero is up.
            FillLayer::Conic {
                center,
                angle,
                stops,
                ..
            } => (
                GradientKind::Sweep,
                at(*center),
                Point::new(angle - std::f32::consts::FRAC_PI_2, 0.0),
                stops,
            ),
            _ => return None,
        })
    }

    /// The points of an even `columns` × `rows` grid over an area, as
    /// fractions of it, row by row from the top-left.
    pub fn even_points(columns: u16, rows: u16) -> Arc<[Point]> {
        let (c, r) = (columns.max(2), rows.max(2));
        (0..r)
            .flat_map(|j| {
                (0..c).map(move |i| {
                    Point::new(
                        f32::from(i) / f32::from(c - 1),
                        f32::from(j) / f32::from(r - 1),
                    )
                })
            })
            .collect()
    }

    fn resource(&self) -> Option<ResourceId> {
        match self {
            FillLayer::Image { resource, .. } => Some(*resource),
            _ => None,
        }
    }
}

/// The nodes whose boxes paint layers, in slot order.
#[derive(Debug, Default)]
pub(crate) struct Backgrounds {
    entries: Vec<(u32, Box<[FillLayer]>)>,
}

impl Backgrounds {
    pub(crate) fn clear(&mut self) {
        self.entries.clear();
    }

    fn find(&self, index: u32) -> Result<usize, usize> {
        self.entries.binary_search_by_key(&index, |e| e.0)
    }

    #[inline]
    pub(crate) fn get(&self, index: u32) -> &[FillLayer] {
        if self.entries.is_empty() {
            return &[];
        }
        self.find(index).map_or(&[], |at| &self.entries[at].1)
    }

    /// Takes the layers of slot `index`, freed or replaced.
    fn take(&mut self, index: u32) -> Option<Box<[FillLayer]>> {
        let at = self.find(index).ok()?;
        Some(self.entries.remove(at).1)
    }
}

impl NodeStore {
    /// The layers node `id`'s box paints over its fill, bottom to top.
    pub fn background_layers(&self, id: NodeId) -> &[FillLayer] {
        self.backgrounds.get(id.index())
    }

    /// Makes node `id`'s box paint `layers` over its fill, bottom to top;
    /// the images among them are wanted until the node lets them go. A
    /// change repaints it. A live-guarded write — a stale handle is a no-op.
    pub fn set_background_layers(&mut self, id: NodeId, layers: Vec<FillLayer>) {
        if !self.arena().is_live(id) || self.background_layers(id) == &layers[..] {
            return;
        }
        let index = id.index();
        for resource in layers.iter().filter_map(FillLayer::resource) {
            self.assets.hold(resource, id);
        }
        self.leave_background(id);
        if !layers.is_empty() {
            let at = self.backgrounds.find(index).unwrap_err();
            self.backgrounds.entries.insert(at, (index, layers.into()));
        }
        self.mark_dirty(id, crate::dirty::DirtyClass::PAINT);
    }

    /// Drops node `id`'s layers, letting go of their images.
    pub(crate) fn leave_background(&mut self, id: NodeId) {
        let Some(layers) = self.backgrounds.take(id.index()) else {
            return;
        };
        for resource in layers.iter().filter_map(FillLayer::resource) {
            self.assets.release(resource, id);
        }
    }
}

/// The layers of a box at `world` with corners `corners`, all rounded
/// alike, bottom to top.
#[cold]
pub(crate) fn paint_layers(
    store: &NodeStore,
    layers: &[FillLayer],
    world: Rect,
    corners: Corners,
    out: &mut Vec<Primitive>,
) {
    if world.w <= 0.0 || world.h <= 0.0 {
        return;
    }
    for layer in layers {
        // A layer covers the box less its inset, its corners the box's
        // drawn inside it.
        let (world, mask) = match layer {
            FillLayer::Color(_) => (world, round(world, corners, Inset::default())),
            FillLayer::Linear { inset, .. }
            | FillLayer::Radial { inset, .. }
            | FillLayer::Conic { inset, .. }
            | FillLayer::Image { inset, .. }
            | FillLayer::Mesh { inset, .. } => (
                crate::content_inset::inset_rect(world, *inset),
                round(world, corners, *inset),
            ),
        };
        if world.w <= 0.0 || world.h <= 0.0 {
            continue;
        }
        match layer {
            FillLayer::Color(color) => out.push(crate::paint::box_fill(
                world,
                *color,
                corners,
                viso_render::Border::NONE,
            )),
            FillLayer::Linear { .. } | FillLayer::Radial { .. } | FillLayer::Conic { .. } => {
                if let Some((kind, p0, p1, stops)) = layer.gradient_line(world) {
                    gradient(out, world, kind, p0, p1, stops, mask);
                }
            }
            FillLayer::Image {
                resource,
                fit,
                opacity,
                ..
            } => {
                let (draw, [w, h]) = store.assets.resolve(*resource);
                let opacity = opacity.clamp(0.0, 1.0);
                if opacity <= 0.0 {
                    continue;
                }
                let natural = Vec2::new(w, h);
                match draw {
                    // A raster fades by its tint, multiplied whatever it was
                    // drawn from; a vector's paths keep their colors, so it
                    // fades as a layer.
                    AssetDraw::Raster(_) => {
                        let tint = Rgba {
                            r: 1.0,
                            g: 1.0,
                            b: 1.0,
                            a: opacity,
                        };
                        crate::paint::paint_asset(
                            &draw,
                            natural,
                            *fit,
                            Some(tint),
                            false,
                            false,
                            world,
                            mask,
                            out,
                        );
                    }
                    AssetDraw::Vector(..) => {
                        out.push(Primitive::Layer(LayerClip {
                            clip: world,
                            opacity,
                            blur_sigma: 0.0,
                            backdrop_sigma: 0.0,
                        }));
                        if let Some(radius) = mask.map(|m| m.radius) {
                            out.push(Primitive::ClipCorners(radius));
                        }
                        crate::paint::paint_asset(
                            &draw, natural, *fit, None, false, false, world, None, out,
                        );
                        out.push(Primitive::LayerEnd);
                    }
                    AssetDraw::Nothing | AssetDraw::Failed => {}
                }
            }
            FillLayer::Mesh {
                columns,
                rows,
                points,
                colors,
                smooth,
                ..
            } => {
                let gradient = MeshGradient {
                    rect: world,
                    columns: *columns,
                    rows: *rows,
                    points: points.clone(),
                    colors: colors.clone(),
                    smooth: *smooth,
                    interp: InterpolationSpace::OkLab,
                };
                if !gradient.is_valid() {
                    continue;
                }
                // A mesh keeps to the box's corners through a clip.
                match mask {
                    Some(mask) => {
                        out.push(Primitive::Layer(LayerClip {
                            clip: world,
                            opacity: 1.0,
                            blur_sigma: 0.0,
                            backdrop_sigma: 0.0,
                        }));
                        out.push(Primitive::ClipCorners(mask.radius));
                        out.push(Primitive::MeshGradient(gradient));
                        out.push(Primitive::LayerEnd);
                    }
                    None => out.push(Primitive::MeshGradient(gradient)),
                }
            }
        }
    }
}

/// The corners `corners` of a box at `world` drawn inside it by `inset`:
/// none when they are sharp.
fn round(world: Rect, corners: Corners, inset: Inset) -> Option<RoundMask> {
    let corner = |r: f32, a: f32, b: f32| crate::corner_shape::concentric(r, a.max(b));
    let corners = Corners {
        left_top: corner(corners.left_top, inset.left, inset.top),
        right_top: corner(corners.right_top, inset.right, inset.top),
        right_bottom: corner(corners.right_bottom, inset.right, inset.bottom),
        left_bottom: corner(corners.left_bottom, inset.left, inset.bottom),
        shape: corners.shape,
    };
    (!corners.is_sharp()).then_some(RoundMask {
        rect: crate::content_inset::inset_rect(world, inset),
        radius: corners,
    })
}

/// A gradient over `rect` from `p0` by `p1`, masked to the box's corners.
fn gradient(
    out: &mut Vec<Primitive>,
    rect: Rect,
    kind: GradientKind,
    p0: Point,
    p1: Point,
    stops: &[GradientStop],
    mask: Option<RoundMask>,
) {
    match stops {
        [] => {}
        // One color is that color flat.
        [only] => out.push(crate::paint::box_fill(
            rect,
            only.color,
            mask.map_or(Corners::SHARP, |m| m.radius),
            viso_render::Border::NONE,
        )),
        stops => out.push(Primitive::Gradient(Gradient {
            rect,
            kind,
            extend: ExtendMode::Clamp,
            p0,
            p1,
            stops: stops.to_vec(),
            interp: InterpolationSpace::LinearRgb,
            mask,
        })),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::component::{BuildCx, LeafStyle};
    use crate::layout::Sizing;
    use crate::style::BoxStyle;

    fn red() -> Rgba {
        Rgba {
            r: 1.0,
            g: 0.0,
            b: 0.0,
            a: 1.0,
        }
    }

    fn blue() -> Rgba {
        Rgba {
            r: 0.0,
            g: 0.0,
            b: 1.0,
            a: 1.0,
        }
    }

    fn painted(layers: Vec<FillLayer>, radius: f32) -> Vec<Primitive> {
        let mut store = NodeStore::new();
        let card = {
            let mut cx = BuildCx::new(&mut store);
            cx.leaf(LeafStyle {
                size: Sizing::fixed(100.0, 40.0),
                style: BoxStyle::solid(Rgba::TRANSPARENT).with_radius(radius),
            })
            .id()
        };
        store.set_background_layers(card, layers);
        store.layout(card, Rect::new(0.0, 0.0, 100.0, 40.0), &mut Vec::new());
        let mut out = Vec::new();
        crate::paint::paint_tree(&store, card, &mut out);
        out
    }

    #[test]
    fn stops_spread_evenly_unless_placed_one_per_color() {
        let even = FillLayer::stops(&[red(), blue(), red()], &[]);
        let at: Vec<f32> = even.iter().map(|s| s.offset).collect();
        assert_eq!(at, [0.0, 0.5, 1.0]);
        let placed = FillLayer::stops(&[red(), blue()], &[0.8, 0.2]);
        assert_eq!(placed[0].offset, 0.2, "sorted");
        assert_eq!(placed[0].color, blue());
        let odd = FillLayer::stops(&[red(), blue()], &[0.3]);
        assert_eq!(odd[1].offset, 1.0, "not one per color: even");
    }

    #[test]
    fn a_linear_layer_runs_the_css_line_and_rounds_with_the_box() {
        let stops = FillLayer::stops(&[red(), blue()], &[]);
        // `90deg` runs left to right across the whole width.
        let out = painted(
            vec![FillLayer::Linear {
                angle: core::f32::consts::FRAC_PI_2,
                stops: stops.clone(),
                inset: Inset::default(),
            }],
            8.0,
        );
        let [Primitive::Gradient(g)] = &out[..] else {
            panic!("one gradient: {out:?}");
        };
        assert!(
            (g.p0.x - 0.0).abs() < 1e-3 && (g.p0.y - 20.0).abs() < 1e-3,
            "{:?}",
            g.p0
        );
        assert!(
            (g.p1.x - 100.0).abs() < 1e-3 && (g.p1.y - 20.0).abs() < 1e-3,
            "{:?}",
            g.p1
        );
        assert_eq!(g.mask.unwrap().radius, Corners::uniform(8.0));
        // `180deg`, the default, runs top to bottom.
        let out = painted(
            vec![FillLayer::Linear {
                angle: core::f32::consts::PI,
                stops,
                inset: Inset::default(),
            }],
            0.0,
        );
        let [Primitive::Gradient(g)] = &out[..] else {
            panic!("one gradient: {out:?}");
        };
        assert!((g.p0.y - 0.0).abs() < 1e-3 && (g.p1.y - 40.0).abs() < 1e-3);
        assert_eq!(g.mask, None, "a sharp box masks nothing");
    }

    #[test]
    fn a_radial_layer_reaches_the_farthest_corner_and_layers_paint_in_order() {
        let out = painted(
            vec![
                FillLayer::Color(blue()),
                FillLayer::Radial {
                    center: Vec2::new(0.0, 0.0),
                    stops: FillLayer::stops(&[red(), Rgba::TRANSPARENT], &[]),
                    inset: Inset::default(),
                },
            ],
            0.0,
        );
        let [Primitive::Quad(q), Primitive::Gradient(g)] = &out[..] else {
            panic!("a color, then the gradient: {out:?}");
        };
        assert_eq!(q.color, blue());
        assert_eq!((g.p0.x, g.p0.y), (0.0, 0.0));
        assert!((g.p1.x - 100.0f32.hypot(40.0)).abs() < 1e-3);
    }

    #[test]
    fn an_inset_layer_covers_the_box_less_its_inset_rounded_inside_it() {
        let gloss = FillLayer::Linear {
            angle: core::f32::consts::PI,
            stops: FillLayer::stops(&[Rgba::TRANSPARENT, red()], &[]),
            inset: Inset {
                left: 2.0,
                top: 2.0,
                right: 2.0,
                bottom: 20.0,
            },
        };
        let out = painted(vec![gloss], 8.0);
        let [Primitive::Gradient(g)] = &out[..] else {
            panic!("one gradient: {out:?}");
        };
        assert_eq!(g.rect, Rect::new(2.0, 2.0, 96.0, 18.0));
        let mask = g.mask.unwrap();
        assert_eq!(mask.rect, g.rect);
        // The box drawn 16 round, its curve 2 in is drawn 14 round.
        assert_eq!(mask.radius.left_top, 7.0);
        assert_eq!(mask.radius.left_bottom, 0.0, "20 in from the bottom: sharp");
        // The line runs top to bottom across the layer, not the box.
        assert!((g.p0.y - 2.0).abs() < 1e-3 && (g.p1.y - 20.0).abs() < 1e-3);
    }
}
