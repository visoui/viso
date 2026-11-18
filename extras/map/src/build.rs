//! Building a vector tile's mesh from its decoded features and a style.
//!
//! Each fill, line and circle layer of the style, in order, draws the
//! features of its source layer that pass its filter at the build's zoom,
//! into one mesh for the whole tile in tile units of [`EXTENT`] across.
//! Features no layer draws are never decoded past their properties.

use std::collections::HashMap;

use viso_render::{
    Border, LineMesh, LineVertex, Mesh, MeshVertex, Primitive, Quad, QuadBatch, Rect, Rgba,
};

use crate::mvt::{self, Feature, GeomType, Value, VectorTile};
use crate::props::Tree;
use crate::style::{Paint, Properties, Style};
use crate::tess::clip::{self, Square};
use crate::tess::{LineStyle, MeshBuilder};

/// The side of a tile in the units its mesh is built in.
pub const EXTENT: f32 = 4096.0;

/// How far past its tile a line is kept, in tile units: lines drawn by the
/// next tile over meet these without a seam.
const LINE_MARGIN: f32 = EXTENT / 16.0;

/// What a build needs besides the tile.
#[derive(Debug, Clone, Copy)]
pub struct BuildParams<'a> {
    pub style: &'a Style,
    /// The zoom the style's values are taken at.
    pub zoom: f32,
    /// The tile's side on screen at that zoom, in points.
    pub tile_points: f32,
}

/// A built tile: its draws in paint order, in tile units — fills and
/// circles as meshes, lines as packed line meshes.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct TileMesh {
    pub parts: Vec<Primitive>,
    /// The parts drawn by layers [below the treeline](crate::style::Layer::below_treeline).
    pub below_treeline: Vec<usize>,
}

impl TileMesh {
    /// The bytes the draws hold.
    pub fn bytes(&self) -> usize {
        self.mesh_bytes() + self.line_bytes() + self.quad_bytes()
    }

    /// The bytes its batches of discs hold.
    pub fn quad_bytes(&self) -> usize {
        self.parts
            .iter()
            .filter_map(|p| match p {
                Primitive::Quads(q) => Some(q.quads.len() * std::mem::size_of::<Quad>()),
                _ => None,
            })
            .sum()
    }

    /// The bytes its meshes hold.
    pub fn mesh_bytes(&self) -> usize {
        self.meshes()
            .map(|m| m.vertices.len() * std::mem::size_of::<MeshVertex>() + m.indices.len() * 4)
            .sum()
    }

    /// The bytes its line meshes hold.
    pub fn line_bytes(&self) -> usize {
        self.lines()
            .map(|m| m.vertices.len() * std::mem::size_of::<LineVertex>() + m.indices.len() * 4)
            .sum()
    }

    /// Whether it draws nothing.
    pub fn is_empty(&self) -> bool {
        self.parts.is_empty()
    }

    /// Its meshes, in paint order.
    pub fn meshes(&self) -> impl Iterator<Item = &Mesh> {
        self.parts.iter().filter_map(|p| match p {
            Primitive::Mesh(m) => Some(m),
            _ => None,
        })
    }

    /// Its line meshes, in paint order.
    pub fn lines(&self) -> impl Iterator<Item = &LineMesh> {
        self.parts.iter().filter_map(|p| match p {
            Primitive::Lines(m) => Some(m),
            _ => None,
        })
    }

    /// The vertices of its meshes, in paint order.
    pub fn vertices(&self) -> impl Iterator<Item = &MeshVertex> {
        self.meshes().flat_map(|m| m.vertices.iter())
    }
}

/// Ends the mesh `builder` holds as a draw of `parts`.
fn flush_mesh(builder: &mut MeshBuilder, parts: &mut Vec<Primitive>) {
    if builder.indices.is_empty() {
        builder.vertices.clear();
        return;
    }
    let vertices = std::mem::take(&mut builder.vertices);
    let indices = std::mem::take(&mut builder.indices);
    parts.push(Primitive::Mesh(Mesh::new(vertices, indices)));
}

/// Ends the lines `builder` holds as draws of `parts`.
fn flush_lines(builder: &mut MeshBuilder, parts: &mut Vec<Primitive>) {
    parts.extend(builder.lines.finish().into_iter().map(Primitive::Lines));
}

/// A feature of a tile layer, read through its layer's tables.
pub struct FeatureRef<'a> {
    pub layer: &'a mvt::Layer,
    pub feature: &'a Feature,
    keys: &'a HashMap<&'a str, u32>,
}

impl<'a> FeatureRef<'a> {
    /// Feature `feature` of `layer`, whose keys `keys` indexes.
    pub fn new(
        layer: &'a mvt::Layer,
        feature: &'a Feature,
        keys: &'a HashMap<&'a str, u32>,
    ) -> Self {
        Self {
            layer,
            feature,
            keys,
        }
    }
}

impl Properties for FeatureRef<'_> {
    fn get(&self, key: &str) -> Option<&Value> {
        self.layer.value_at(self.feature, *self.keys.get(key)?)
    }

    fn kind(&self) -> GeomType {
        self.feature.kind
    }
}

/// A layer's key table as a map.
pub fn key_index(layer: &mvt::Layer) -> HashMap<&str, u32> {
    layer
        .keys
        .iter()
        .enumerate()
        .map(|(i, k)| (k.as_str(), i as u32))
        .collect()
}

/// A layer's features' geometry, decoded once when first asked for and
/// scaled to [`EXTENT`].
struct Decoded {
    scale: f32,
    geometry: Vec<Option<Option<Shape>>>,
}

/// A geometry's points and the ends of its parts.
type Shape = (Vec<[f32; 2]>, Vec<u32>);

impl Decoded {
    fn new(layer: &mvt::Layer) -> Self {
        Self {
            scale: EXTENT / layer.extent as f32,
            geometry: vec![None; layer.features.len()],
        }
    }

    fn get(&mut self, layer: &mvt::Layer, i: usize) -> Option<&Shape> {
        let scale = self.scale;
        self.geometry[i]
            .get_or_insert_with(|| {
                let g = layer.features[i].geometry().ok()?;
                let points = g
                    .points
                    .iter()
                    .map(|p| [p[0] as f32 * scale, p[1] as f32 * scale])
                    .collect();
                Some((points, g.ends))
            })
            .as_ref()
    }
}

/// The parts of a decoded geometry.
fn parts<'g>(points: &'g [[f32; 2]], ends: &'g [u32]) -> impl Iterator<Item = &'g [[f32; 2]]> + 'g {
    let mut start = 0;
    ends.iter().map(move |&end| {
        let part = &points[start..end as usize];
        start = end as usize;
        part
    })
}

/// Twice a ring's signed area, positive clockwise on screen.
fn area(ring: &[[f32; 2]]) -> f32 {
    let n = ring.len();
    (0..n)
        .map(|i| {
            let (a, b) = (ring[i], ring[(i + 1) % n]);
            a[0] * b[1] - b[0] * a[1]
        })
        .sum()
}

/// The polygons of a polygon geometry: each exterior ring with the holes
/// after it.
pub(crate) fn polygons<'g>(
    points: &'g [[f32; 2]],
    ends: &'g [u32],
    mut each: impl FnMut(&[&'g [[f32; 2]]]),
) {
    let mut rings: Vec<&[[f32; 2]]> = Vec::new();
    for ring in parts(points, ends) {
        if ring.len() < 3 {
            continue;
        }
        if area(ring) > 0.0 && !rings.is_empty() {
            each(&rings);
            rings.clear();
        }
        rings.push(ring);
    }
    if !rings.is_empty() {
        each(&rings);
    }
}

/// Build `tile`'s mesh by `params`, with `builder`'s scratch.
pub fn build_vector(
    tile: &VectorTile,
    params: &BuildParams<'_>,
    builder: &mut MeshBuilder,
) -> TileMesh {
    let layers: Vec<&mvt::Layer> = tile.layers.iter().collect();
    build_layers(&layers, params, builder)
}

/// Build the mesh of a tile whose layers are `tile_layers` by `params`.
pub fn build_layers(
    tile_layers: &[&mvt::Layer],
    params: &BuildParams<'_>,
    builder: &mut MeshBuilder,
) -> TileMesh {
    build_layers_in(tile_layers, params, 0..usize::MAX, builder)
}

/// [`build_layers`] of the style's layers in `range` alone.
pub fn build_layers_in(
    tile_layers: &[&mvt::Layer],
    params: &BuildParams<'_>,
    range: std::ops::Range<usize>,
    builder: &mut MeshBuilder,
) -> TileMesh {
    build_layers_with(tile_layers, params, range, Props::NONE, builder)
}

/// What a tile's props draw with: the trees it places ([`props::trees`])
/// and the points a meter on its ground spans at the build's zoom.
#[derive(Debug, Clone, Copy)]
pub struct Props<'a> {
    pub trees: &'a [Tree],
    pub points_per_meter: f32,
}

impl Props<'_> {
    /// No props.
    pub const NONE: Props<'static> = Props {
        trees: &[],
        points_per_meter: 0.0,
    };
}

/// [`build_layers_in`], its tree layers drawing `props`' trees: each a disc
/// of its crown, a round one lit a little toward the northwest.
pub fn build_layers_with(
    tile_layers: &[&mvt::Layer],
    params: &BuildParams<'_>,
    range: std::ops::Range<usize>,
    props: Props<'_>,
    builder: &mut MeshBuilder,
) -> TileMesh {
    builder.clear();
    let square = Square {
        lo: 0.0,
        hi: EXTENT,
    };
    let lines = Square {
        lo: -LINE_MARGIN,
        hi: EXTENT + LINE_MARGIN,
    };
    let units_per_point = EXTENT / params.tile_points.max(1.0);
    let zoom = params.zoom;
    let mut parts = Vec::new();
    let mut below_treeline = Vec::new();
    let mut layers: Vec<Option<(HashMap<&str, u32>, Decoded)>> = Vec::new();
    layers.resize_with(tile_layers.len(), || None);
    for (index, style_layer) in params.style.layers.iter().enumerate() {
        if !range.contains(&index) || !style_layer.source.is_empty() || !style_layer.shows_at(zoom)
        {
            continue;
        }
        // A layer below the treeline draws parts of its own, so that laid
        // over relief they fade by its elevation.
        let below = style_layer.below_treeline;
        if below {
            flush_mesh(builder, &mut parts);
            flush_lines(builder, &mut parts);
        }
        let first = parts.len();
        'layer: {
            if matches!(style_layer.paint, Paint::Trees { .. }) {
                // Crowns as one batch of discs, each a single instance.
                flush_mesh(builder, &mut parts);
                flush_lines(builder, &mut parts);
                let mut crowns = Vec::new();
                for tree in props.trees.iter().filter(|t| usize::from(t.layer) == index) {
                    let r = (tree.radius * props.points_per_meter).max(0.9);
                    let u = r * units_per_point;
                    crowns.push(disc(tree.at, u, tree.color));
                    if !tree.conifer && r >= 3.0 {
                        let lit = tree.color.map(|c| (c * 1.7 + 0.02).min(1.0));
                        let at = [tree.at[0] - u * 0.22, tree.at[1] - u * 0.22];
                        crowns.push(disc(at, u * 0.5, [lit[0], lit[1], lit[2], 0.55]));
                    }
                }
                if !crowns.is_empty() {
                    parts.push(Primitive::Quads(QuadBatch::new(crowns)));
                }
                break 'layer;
            }
            if !matches!(
                style_layer.paint,
                Paint::Fill { .. }
                    | Paint::Extrusion { .. }
                    | Paint::Line { .. }
                    | Paint::Circle { .. }
            ) {
                break 'layer;
            }
            let Some(li) = tile_layers
                .iter()
                .position(|l| l.name == style_layer.source_layer)
            else {
                break 'layer;
            };
            let layer = tile_layers[li];
            // Lines draw from their own buffers: a switch between them and the
            // mesh ends whichever was being built, keeping the style's order.
            if matches!(style_layer.paint, Paint::Line { .. }) {
                flush_mesh(builder, &mut parts);
            } else {
                flush_lines(builder, &mut parts);
            }
            let (keys, decoded) =
                layers[li].get_or_insert_with(|| (key_index(layer), Decoded::new(layer)));
            for (fi, feature) in layer.features.iter().enumerate() {
                let props = FeatureRef::new(layer, feature, keys);
                if !style_layer.filter.test(&props) {
                    continue;
                }
                match &style_layer.paint {
                    Paint::Fill { color, opacity } | Paint::Extrusion { color, opacity, .. } => {
                        if feature.kind != GeomType::Polygon {
                            continue;
                        }
                        let c = color.eval(zoom, &props).linear(opacity.eval(zoom, &props));
                        if c[3] <= 0.0 {
                            continue;
                        }
                        let Some((points, ends)) = decoded.get(layer, fi) else {
                            continue;
                        };
                        polygons(points, ends, |rings| {
                            builder.fill(rings.iter().copied(), square, c);
                        });
                    }
                    Paint::Line {
                        color,
                        width,
                        opacity,
                        dashes,
                        join,
                        cap,
                    } => {
                        let c = color.eval(zoom, &props).linear(opacity.eval(zoom, &props));
                        let w = width.eval(zoom, &props);
                        if c[3] <= 0.0 || w <= 0.0 || feature.kind == GeomType::Point {
                            continue;
                        }
                        let style = LineStyle {
                            width: w,
                            color: c,
                            join: *join,
                            cap: *cap,
                            miter_limit: 2.0,
                            dashes,
                            units_per_point,
                        };
                        let Some((points, ends)) = decoded.get(layer, fi) else {
                            continue;
                        };
                        if feature.kind == GeomType::Polygon {
                            outline(points, ends, square, &style, builder);
                        } else {
                            for part in self::parts(points, ends) {
                                builder.lines.line(part, lines, &style);
                            }
                        }
                    }
                    Paint::Circle {
                        radius,
                        color,
                        stroke_width,
                        stroke_color,
                    } => {
                        if feature.kind != GeomType::Point {
                            continue;
                        }
                        let r = radius.eval(zoom, &props);
                        let c = color.eval(zoom, &props).linear(1.0);
                        let sw = stroke_width.eval(zoom, &props);
                        let stroke =
                            (sw > 0.0).then(|| (sw, stroke_color.eval(zoom, &props).linear(1.0)));
                        let Some((points, _)) = decoded.get(layer, fi) else {
                            continue;
                        };
                        for &p in points {
                            if square.contains(p) {
                                builder.circle(p, r, c, stroke);
                            }
                        }
                    }
                    _ => {}
                }
            }
        }
        if below {
            flush_mesh(builder, &mut parts);
            flush_lines(builder, &mut parts);
            below_treeline.extend(first..parts.len());
        }
    }
    flush_mesh(builder, &mut parts);
    flush_lines(builder, &mut parts);
    TileMesh {
        parts,
        below_treeline,
    }
}

/// How far past its tile a shadow is kept, in tile units: a shadow cast
/// over the tile's edge lies over the next tile.
const SHADOW_REACH: f32 = EXTENT;

/// The shadows the solids of the style's extrusion layers cast, `cast`
/// tile units over the ground per meter of height, as one mesh of opaque
/// `color` (straight linear RGB): each solid's footprint moved to where its
/// base's shadow falls, and the band each run of its walls facing away from
/// the sun sweeps from there to where its top's falls. The pieces overlap;
/// drawn into a layer of one opacity, they darken the ground once.
pub fn shadows(
    tile_layers: &[&mvt::Layer],
    params: &BuildParams<'_>,
    cast: [f32; 2],
    color: [f32; 3],
    props: Props<'_>,
    builder: &mut MeshBuilder,
) -> TileMesh {
    builder.clear();
    let square = Square {
        lo: -SHADOW_REACH,
        hi: EXTENT + SHADOW_REACH,
    };
    let color = [color[0], color[1], color[2], 1.0];
    let zoom = params.zoom;
    let mut parts = Vec::new();
    let mut moved: Vec<Vec<[f32; 2]>> = Vec::new();
    let mut strip: Vec<[f32; 2]> = Vec::new();
    for style_layer in &params.style.layers {
        let Paint::Extrusion {
            opacity, height, ..
        } = &style_layer.paint
        else {
            continue;
        };
        if !style_layer.source.is_empty() || !style_layer.shows_at(zoom) {
            continue;
        }
        let Some(layer) = tile_layers
            .iter()
            .find(|l| l.name == style_layer.source_layer)
        else {
            continue;
        };
        let keys = key_index(layer);
        let scale = EXTENT / layer.extent as f32;
        for feature in &layer.features {
            if feature.kind != GeomType::Polygon {
                continue;
            }
            let props = FeatureRef::new(layer, feature, &keys);
            if !style_layer.filter.test(&props) || opacity.eval(zoom, &props) <= 0.0 {
                continue;
            }
            let tall = feature_height(&props).unwrap_or_else(|| height.eval(zoom, &props));
            let low = feature_base(&props);
            if tall <= low {
                continue;
            }
            let Ok(g) = feature.geometry() else {
                continue;
            };
            let points: Vec<[f32; 2]> = g
                .points
                .iter()
                .map(|p| [p[0] as f32 * scale, p[1] as f32 * scale])
                .collect();
            let d0 = [cast[0] * low, cast[1] * low];
            let d1 = [cast[0] * tall, cast[1] * tall];
            let at = |p: [f32; 2], d: [f32; 2]| [p[0] + d[0], p[1] + d[1]];
            polygons(&points, &g.ends, |rings| {
                moved.resize_with(rings.len(), Vec::new);
                for (m, ring) in moved.iter_mut().zip(rings) {
                    m.clear();
                    m.extend(ring.iter().map(|&p| at(p, d0)));
                }
                builder.fill(
                    moved[..rings.len()].iter().map(Vec::as_slice),
                    square,
                    color,
                );
                for (k, ring) in rings.iter().enumerate() {
                    let n = ring.len();
                    // Outward of the polygon, whichever way the ring winds:
                    // holes wind against their polygon.
                    let outer = area(ring) > 0.0;
                    let sign = if outer == (k == 0) { 1.0 } else { -1.0 };
                    let away = |i: usize| {
                        let (a, b) = (ring[i], ring[(i + 1) % n]);
                        sign * ((b[1] - a[1]) * cast[0] - (b[0] - a[0]) * cast[1]) > 0.0
                    };
                    // Start after an edge facing the sun, so each run of
                    // edges facing away is whole.
                    let Some(start) = (0..n).find(|&i| !away(i)) else {
                        continue;
                    };
                    let mut run: Option<usize> = None;
                    for step in 1..=n {
                        let i = (start + step) % n;
                        let facing_away = step < n && away(i);
                        match (run, facing_away) {
                            (None, true) => run = Some(step),
                            (Some(first), false) => {
                                // Edges first..step, from point first to
                                // point step.
                                strip.clear();
                                strip.extend((first..=step).map(|s| at(ring[(start + s) % n], d0)));
                                strip.extend(
                                    (first..=step).rev().map(|s| at(ring[(start + s) % n], d1)),
                                );
                                builder.fill([strip.as_slice()], square, color);
                                run = None;
                            }
                            _ => {}
                        }
                    }
                }
            });
        }
    }
    flush_mesh(builder, &mut parts);
    // A tree's shadow: its crown's, cast from its height, and its trunk's
    // between, as two discs along the cast.
    let units_per_point = EXTENT / params.tile_points.max(1.0);
    let mut discs = Vec::with_capacity(props.trees.len() * 2);
    for tree in props.trees {
        let u = (tree.radius * props.points_per_meter).max(0.9) * units_per_point;
        for (along, size) in [(0.75, 0.95), (0.4, 0.6)] {
            let k = tree.height * along;
            let at = [tree.at[0] + cast[0] * k, tree.at[1] + cast[1] * k];
            discs.push(disc(at, u * size, color));
        }
    }
    if !discs.is_empty() {
        parts.push(Primitive::Quads(QuadBatch::new(discs)));
    }
    TileMesh {
        parts,
        below_treeline: Vec::new(),
    }
}

/// A disc about `at` of `radius`, tile units, of straight linear `color`.
fn disc(at: [f32; 2], radius: f32, color: [f32; 4]) -> Quad {
    Quad {
        rect: Rect {
            x: at[0] - radius,
            y: at[1] - radius,
            w: 2.0 * radius,
            h: 2.0 * radius,
        },
        color: Rgba::new(color[0], color[1], color[2], color[3]),
        radius,
        border: Border::NONE,
    }
}

/// A numeric property, also when written as text ("12", "12.5 m").
pub(crate) fn number(props: &dyn Properties, key: &str) -> Option<f32> {
    let v = props.get(key)?;
    let n = match v.as_f64() {
        Some(n) => n,
        None => {
            let s = v.as_str()?.trim();
            let end = s
                .find(|c: char| !(c.is_ascii_digit() || c == '.'))
                .unwrap_or(s.len());
            s[..end].parse::<f64>().ok()?
        }
    };
    (n.is_finite() && n >= 0.0).then_some(n as f32)
}

/// How tall a feature says it is, in meters.
pub(crate) fn feature_height(props: &dyn Properties) -> Option<f32> {
    number(props, "height")
        .or_else(|| number(props, "render_height"))
        .or_else(|| {
            number(props, "building:levels")
                .or_else(|| number(props, "levels"))
                .map(|n| n * 3.0)
        })
        .map(|h| h.min(1000.0))
}

/// How high a feature's base is, in meters.
pub(crate) fn feature_base(props: &dyn Properties) -> f32 {
    number(props, "min_height")
        .or_else(|| number(props, "render_min_height"))
        .unwrap_or(0.0)
        .min(1000.0)
}

/// Stroke a polygon's rings, clipped to `square`, leaving out the edges
/// the clip laid along the square's sides.
fn outline(
    points: &[[f32; 2]],
    ends: &[u32],
    square: Square,
    style: &LineStyle<'_>,
    builder: &mut MeshBuilder,
) {
    let (mut ring, mut scratch, mut run) = (Vec::new(), Vec::new(), Vec::new());
    for part in parts(points, ends) {
        clip::clip_ring(part, square, &mut ring, &mut scratch);
        let n = ring.len();
        if n < 2 {
            continue;
        }
        // Start the walk after an edge on a side, so each run is whole.
        let start = (0..n)
            .find(|&i| square.on_side(ring[i], ring[(i + 1) % n]))
            .map_or(0, |i| i + 1);
        run.clear();
        for k in 0..=n {
            let a = ring[(start + k) % n];
            let b = ring[(start + k + 1) % n];
            if k == n || square.on_side(a, b) {
                if run.len() >= 2 {
                    builder.lines.line(&run, square, style);
                }
                run.clear();
                continue;
            }
            if run.is_empty() {
                run.push(a);
            }
            run.push(b);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::mvt::TileEncoder;
    use crate::style::{Color, Filter, Layer};

    fn tile() -> VectorTile {
        let mut t = TileEncoder::new();
        let mut water = t.layer("water", 4096);
        let sea: &[[i32; 2]] = &[[-64, -64], [4160, -64], [4160, 2048], [-64, 2048]];
        water.feature(
            None,
            GeomType::Polygon,
            &[sea],
            &[("class", "ocean".into())],
        );
        let lake: &[[i32; 2]] = &[[100, 3000], [400, 3000], [400, 3300], [100, 3300]];
        water.feature(
            None,
            GeomType::Polygon,
            &[lake],
            &[("class", "lake".into())],
        );
        water.finish();
        let mut roads = t.layer("transportation", 4096);
        let road: &[[i32; 2]] = &[[0, 3000], [4096, 3000]];
        roads.feature(
            None,
            GeomType::Line,
            &[road],
            &[("class", "primary".into())],
        );
        roads.finish();
        let mut pois = t.layer("poi", 2048);
        pois.feature(None, GeomType::Point, &[&[[1024, 1024]]], &[]);
        pois.finish();
        mvt::decode(&t.finish()).unwrap()
    }

    fn style() -> Style {
        Style::new("test", Color::WHITE)
            .with(
                Layer::fill("sea", "water", Color::hex(0x0000ff))
                    .filter(Filter::eq("class", "ocean")),
            )
            .with(Layer::line("roads", "transportation", Color::BLACK, 4.0))
            .with(Layer::circle("dots", "poi", 3.0, Color::BLACK))
            .with(Layer::line("hidden", "transportation", Color::BLACK, 4.0).zooms(16.0, 24.0))
    }

    #[test]
    fn layers_draw_their_filtered_features_in_order() {
        let style = style();
        let params = BuildParams {
            style: &style,
            zoom: 12.0,
            tile_points: 512.0,
        };
        let mesh = build_vector(&tile(), &params, &mut MeshBuilder::new());
        assert!(!mesh.is_empty());
        // The sea, the road over it, the dots over both.
        assert!(matches!(
            &mesh.parts[..],
            [Primitive::Mesh(_), Primitive::Lines(_), Primitive::Mesh(_)]
        ));
        let sea = mesh.meshes().next().unwrap();
        // The sea's clipped ring and its fringe: the lake is filtered out.
        assert_eq!(sea.vertices.len(), 8);
        assert!(sea.vertices.iter().all(|v| v.color[2] > 0.9));
        // The sea is clipped to the tile and fringed only on its open side.
        assert!(
            sea.vertices
                .iter()
                .all(|v| v.pos[0] >= 0.0 && v.pos[0] <= EXTENT && v.pos[1] >= 0.0)
        );
        let road = mesh.lines().next().unwrap();
        assert!(road.vertices.iter().all(|v| {
            let p = road.position(v);
            (p[1] - 3000.0).abs() < 0.1 && v.half_width() == 2.0
        }));
        let dots: Vec<_> = mesh
            .vertices()
            .filter(|v| v.pos == [2048.0, 2048.0])
            .collect();
        assert!(
            !dots.is_empty(),
            "the 2048-extent layer scales to the build's units"
        );
        assert!(mesh.bytes() > 0);
    }

    /// Whether `p` lies in a triangle of `mesh`'s solid core, not its fringe.
    fn covered(mesh: &TileMesh, p: [f32; 2]) -> bool {
        mesh.meshes().any(|m| {
            m.indices.as_chunks::<3>().0.iter().any(|t| {
                let v = t.map(|i| m.vertices[i as usize]);
                if v.iter().any(|v| v.extrude != [0.0, 0.0]) {
                    return false;
                }
                let cross = |a: [f32; 2], b: [f32; 2]| {
                    (b[0] - a[0]) * (p[1] - a[1]) - (b[1] - a[1]) * (p[0] - a[0])
                };
                let s = [
                    cross(v[0].pos, v[1].pos),
                    cross(v[1].pos, v[2].pos),
                    cross(v[2].pos, v[0].pos),
                ];
                s.iter().all(|&c| c >= 0.0) || s.iter().all(|&c| c <= 0.0)
            })
        })
    }

    /// A solid: its outer ring, its holes, its height and its base.
    type Solid<'a> = (&'a [[i32; 2]], &'a [&'a [[i32; 2]]], f64, f64);

    fn buildings(shapes: &[Solid<'_>]) -> VectorTile {
        let mut t = TileEncoder::new();
        let mut b = t.layer("building", 4096);
        for &(outer, holes, height, base) in shapes {
            let mut rings = vec![outer];
            rings.extend_from_slice(holes);
            b.feature(
                None,
                GeomType::Polygon,
                &rings,
                &[("height", height.into()), ("min_height", base.into())],
            );
        }
        b.finish();
        mvt::decode(&t.finish()).unwrap()
    }

    fn cast(tile: &VectorTile, cast: [f32; 2]) -> TileMesh {
        let style = Style::new("t", Color::WHITE).with(Layer::extrusion(
            "b",
            "building",
            Color::BLACK,
            10.0,
        ));
        let params = BuildParams {
            style: &style,
            zoom: 16.0,
            tile_points: 512.0,
        };
        let layers: Vec<&mvt::Layer> = tile.layers.iter().collect();
        shadows(
            &layers,
            &params,
            cast,
            [0.1, 0.1, 0.1],
            Props::NONE,
            &mut MeshBuilder::new(),
        )
    }

    #[test]
    fn a_solid_casts_its_footprint_swept_away_from_the_sun() {
        // A 10 m block, 400 units square, under a sun in the west: its
        // shadow reaches 10 units a meter east.
        let block: &[[i32; 2]] = &[[1000, 1000], [1400, 1000], [1400, 1400], [1000, 1400]];
        let mesh = cast(&buildings(&[(block, &[], 10.0, 0.0)]), [10.0, 0.0]);
        assert!(mesh.vertices().all(|v| v.color == [0.1, 0.1, 0.1, 1.0]));
        for p in [
            [1200.0, 1200.0],
            [1450.0, 1010.0],
            [1495.0, 1390.0],
            [1300.0, 1200.0],
        ] {
            assert!(covered(&mesh, p), "{p:?} is shaded");
        }
        for p in [
            [1505.0, 1200.0],
            [990.0, 1200.0],
            [1200.0, 1405.0],
            [1450.0, 995.0],
        ] {
            assert!(!covered(&mesh, p), "{p:?} is lit");
        }
        // A diagonal sun's shadow is the hexagon of the swept square.
        let mesh = cast(&buildings(&[(block, &[], 10.0, 0.0)]), [-6.0, -6.0]);
        assert!(covered(&mesh, [950.0, 950.0]) && covered(&mesh, [1350.0, 960.0]));
        assert!(!covered(&mesh, [1390.0, 945.0]) && !covered(&mesh, [945.0, 1390.0]));
    }

    #[test]
    fn a_raised_solid_and_a_courtyard_shade_only_where_their_walls_cast() {
        // A bridge-like solid from 20 m to 30 m: its shadow starts 20 m out.
        let block: &[[i32; 2]] = &[[1000, 1000], [1400, 1000], [1400, 1400], [1000, 1400]];
        let mesh = cast(&buildings(&[(block, &[], 30.0, 20.0)]), [0.0, 10.0]);
        assert!(!covered(&mesh, [1200.0, 1100.0]), "under the bridge is lit");
        assert!(covered(&mesh, [1200.0, 1250.0]));
        assert!(covered(&mesh, [1200.0, 1650.0]) && covered(&mesh, [1200.0, 1695.0]));
        assert!(!covered(&mesh, [1200.0, 1705.0]));
        // A courtyard (wound against its building) is shaded from its
        // northern wall as far as the shadow reaches, and lit past that.
        let outer: &[[i32; 2]] = &[[2000, 2000], [3000, 2000], [3000, 3000], [2000, 3000]];
        let court: &[[i32; 2]] = &[[2200, 2200], [2200, 2800], [2800, 2800], [2800, 2200]];
        let mesh = cast(&buildings(&[(outer, &[court], 10.0, 0.0)]), [0.0, 20.0]);
        assert!(
            covered(&mesh, [2500.0, 2300.0]),
            "near the courtyard's north wall"
        );
        assert!(!covered(&mesh, [2500.0, 2450.0]), "the courtyard's south");
        assert!(covered(&mesh, [2500.0, 3150.0]) && !covered(&mesh, [2500.0, 3250.0]));
    }

    #[test]
    fn polygon_outlines_skip_the_cut_sides() {
        let style = Style::new("t", Color::WHITE).with(
            Layer::line("edge", "water", Color::BLACK, 1.0).filter(Filter::eq("class", "ocean")),
        );
        let params = BuildParams {
            style: &style,
            zoom: 12.0,
            tile_points: 512.0,
        };
        let mesh = build_vector(&tile(), &params, &mut MeshBuilder::new());
        // Only the sea's southern edge, at y = 2048, is stroked.
        assert!(!mesh.is_empty());
        let edge = mesh.lines().next().unwrap();
        assert_eq!(mesh.parts.len(), 1);
        assert!(
            edge.vertices
                .iter()
                .all(|v| (edge.position(v)[1] - 2048.0).abs() < 0.1),
            "{:?}",
            edge.vertices
                .iter()
                .map(|v| edge.position(v))
                .collect::<Vec<_>>()
        );
    }
}
