//! Props the map scatters over its ground: trees in the polygons of a
//! style's tree layers, as many to the hectare as the layer asks.
//!
//! Trees stand on a grid of cells fixed to the world, a power of two of
//! them across it: each cell holds at most one, at a point and with a rank
//! its cell alone decides. A tile keeps the trees inside its polygons whose
//! rank is under the share it shows, so neighbouring tiles agree along
//! their edges, a tile built again places the same trees, and as the map
//! zooms out the trees thin by rank, the ones left standing where they
//! stood.

use std::collections::HashMap;

use crate::build::{EXTENT, FeatureRef, key_index, polygons};
use crate::geo::{EARTH_RADIUS, WorldPoint, tile_square};
use crate::mvt::{self, GeomType};
use crate::source::TileId;
use crate::style::{Paint, Style};

/// The most trees a tile keeps: past it, those of the lowest rank.
pub const MAX_TREES: usize = 8_000;

/// How many zoom levels past a tree layer's first a tile shows all its
/// trees; at the first it shows [`FIRST_SHARE`] of them.
const FULL_AFTER: f32 = 2.0;
const FIRST_SHARE: f32 = 0.2;

/// A tree a tile places.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Tree {
    /// The style layer it is drawn by.
    pub layer: u16,
    /// Where it stands, in tile units of [`EXTENT`].
    pub at: [f32; 2],
    /// Its height and its crown's radius, meters.
    pub height: f32,
    pub radius: f32,
    /// Its crown's straight linear color.
    pub color: [f32; 4],
    /// A pointed crown, else a round one.
    pub conifer: bool,
}

/// A 64-bit mix of a cell's level and coordinates.
fn hash(level: u32, x: u64, y: u64) -> u64 {
    let mut z = x
        .wrapping_mul(0x9e37_79b9_7f4a_7c15)
        .wrapping_add(y.wrapping_mul(0xc2b2_ae3d_27d4_eb4f))
        .wrapping_add(u64::from(level).wrapping_mul(0x1656_67b1_9e37_79f9));
    z = (z ^ (z >> 30)).wrapping_mul(0xbf58_476d_1ce4_e5b9);
    z = (z ^ (z >> 27)).wrapping_mul(0x94d0_49bb_1331_11eb);
    z ^ (z >> 31)
}

/// Sixteen bits of `h` from bit `at`, as a share of one.
fn unit(h: u64, at: u32) -> f32 {
    ((h >> at) & 0xffff) as f32 / 65_536.0
}

/// The share of a tree layer's trees a build at `zoom` shows, the layer
/// first showing at `first`.
pub fn share(zoom: f32, first: f32) -> f32 {
    (FIRST_SHARE + (1.0 - FIRST_SHARE) * (zoom - first) / FULL_AFTER).clamp(FIRST_SHARE, 1.0)
}

/// The level of the grid that holds trees `density` to the hectare: the
/// coarsest whose cells, at the equator, hold at most one.
fn level(density: f32) -> u32 {
    let per_meter = (f64::from(density) / 10_000.0).sqrt();
    let world = 2.0 * std::f64::consts::PI * EARTH_RADIUS;
    (world * per_meter).log2().ceil().clamp(8.0, 26.0) as u32
}

/// A polygon's edges sorted into bands of rows, to test points against
/// the few edges of their band.
struct Edges {
    lo: f32,
    band: f32,
    bands: Vec<Vec<[f32; 4]>>,
}

impl Edges {
    fn new(rings: &[&[[f32; 2]]], lo: f32, hi: f32, bands: usize) -> Self {
        let band = ((hi - lo) / bands as f32).max(1e-3);
        let mut out = vec![Vec::new(); bands];
        for ring in rings {
            let n = ring.len();
            for i in 0..n {
                let (a, b) = (ring[i], ring[(i + 1) % n]);
                if a[1] == b[1] {
                    continue;
                }
                let (y0, y1) = (a[1].min(b[1]), a[1].max(b[1]));
                let first = (((y0 - lo) / band).floor().max(0.0) as usize).min(bands - 1);
                let last = (((y1 - lo) / band).floor().max(0.0) as usize).min(bands - 1);
                for edges in &mut out[first..=last] {
                    edges.push([a[0], a[1], b[0], b[1]]);
                }
            }
        }
        Self {
            lo,
            band,
            bands: out,
        }
    }

    /// Whether `p` is inside, by the even-odd rule.
    fn contains(&self, p: [f32; 2]) -> bool {
        let i = ((p[1] - self.lo) / self.band).floor();
        if i < 0.0 || i as usize >= self.bands.len() {
            return false;
        }
        let mut inside = false;
        for e in &self.bands[i as usize] {
            if (e[1] > p[1]) != (e[3] > p[1]) {
                let x = e[0] + (p[1] - e[1]) / (e[3] - e[1]) * (e[2] - e[0]);
                if x > p[0] {
                    inside = !inside;
                }
            }
        }
        inside
    }
}

/// Lightens or darkens `c` by `by`, a share either way.
fn vary(c: [f32; 4], by: f32) -> [f32; 4] {
    [c[0] * by, c[1] * by, c[2] * by, c[3]]
}

/// The trees the style's tree layers stand in `tile`'s polygons, built for
/// `zoom`: at most [`MAX_TREES`], those of the lowest rank.
pub fn trees(tile: TileId, tile_layers: &[&mvt::Layer], style: &Style, zoom: f32) -> Vec<Tree> {
    let (nw, side) = tile_square(tile);
    let mut out: Vec<(f32, Tree)> = Vec::new();
    for (index, style_layer) in style.layers.iter().enumerate() {
        let Paint::Trees {
            density,
            height,
            color,
            conifers,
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
        let keys: HashMap<&str, u32> = key_index(layer);
        let scale = EXTENT / layer.extent as f32;
        let keep = share(zoom, style_layer.min_zoom);
        for feature in &layer.features {
            if feature.kind != GeomType::Polygon {
                continue;
            }
            let props = FeatureRef::new(layer, feature, &keys);
            if !style_layer.filter.test(&props) {
                continue;
            }
            let d = density.eval(zoom, &props);
            if d <= 0.0 {
                continue;
            }
            let tall = height.eval(zoom, &props).max(1.0);
            let crown = color.eval(zoom, &props).linear(1.0);
            let Ok(g) = feature.geometry() else {
                continue;
            };
            let points: Vec<[f32; 2]> = g
                .points
                .iter()
                .map(|p| [p[0] as f32 * scale, p[1] as f32 * scale])
                .collect();
            let level = level(d);
            let cells = f64::from(1u32 << level);
            polygons(&points, &g.ends, |rings| {
                let (mut lo, mut hi) = ([f32::MAX; 2], [f32::MIN; 2]);
                for p in rings.iter().flat_map(|r| r.iter()) {
                    lo = [lo[0].min(p[0]), lo[1].min(p[1])];
                    hi = [hi[0].max(p[0]), hi[1].max(p[1])];
                }
                let lo = [lo[0].max(0.0), lo[1].max(0.0)];
                let hi = [hi[0].min(EXTENT), hi[1].min(EXTENT)];
                if lo[0] >= hi[0] || lo[1] >= hi[1] {
                    return;
                }
                // Tile units to cells and back.
                let to_cell =
                    |u: f32, o: f64| (o + f64::from(u) / f64::from(EXTENT) * side) * cells;
                let to_tile = |c: f64, o: f64| ((c / cells - o) / side * f64::from(EXTENT)) as f32;
                let (cx0, cx1) = (to_cell(lo[0], nw.x).floor(), to_cell(hi[0], nw.x).ceil());
                let (cy0, cy1) = (to_cell(lo[1], nw.y).floor(), to_cell(hi[1], nw.y).ceil());
                let rows = (cy1 - cy0).max(1.0) as usize;
                let edges = Edges::new(rings, lo[1], hi[1], rows.clamp(1, 512));
                let (mut cy, mut cx);
                cy = cy0;
                while cy < cy1 {
                    // Each cell of the row holds a tree with the chance
                    // that keeps the density at the row's latitude.
                    let row = WorldPoint::new(0.5, (cy + 0.5) / cells).meters_per_unit() / cells;
                    let chance = (f64::from(d) / 10_000.0 * row * row).min(1.0) as f32;
                    let kept = chance * keep;
                    cx = cx0;
                    while cx < cx1 {
                        let wrapped = (cx as i64).rem_euclid(cells as i64) as u64;
                        let h = hash(level, wrapped, cy as u64);
                        let rank = unit(h, 0);
                        if rank < kept {
                            let at = [
                                to_tile(cx + f64::from(unit(h, 16)), nw.x),
                                to_tile(cy + f64::from(unit(h, 32)), nw.y),
                            ];
                            let inside = (0.0..EXTENT).contains(&at[0])
                                && (0.0..EXTENT).contains(&at[1])
                                && edges.contains(at);
                            if inside {
                                let size = 0.7 + 0.6 * unit(h, 48);
                                let conifer = unit(h.rotate_left(13), 0) < *conifers;
                                // A few shades, so a tile's crowns share
                                // a few colors.
                                let step = (unit(h.rotate_left(29), 0) * 6.0).floor() / 5.0;
                                let shade = 0.82 + 0.36 * step;
                                let crown = if conifer {
                                    vary(crown, shade * 0.78)
                                } else {
                                    vary(crown, shade)
                                };
                                out.push((
                                    rank / chance.max(1e-6),
                                    Tree {
                                        layer: index as u16,
                                        at,
                                        height: tall * size,
                                        radius: tall * size * if conifer { 0.22 } else { 0.32 },
                                        color: crown,
                                        conifer,
                                    },
                                ));
                            }
                        }
                        cx += 1.0;
                    }
                    cy += 1.0;
                }
            });
        }
    }
    if out.len() > MAX_TREES {
        out.select_nth_unstable_by(MAX_TREES, |a, b| a.0.total_cmp(&b.0));
        out.truncate(MAX_TREES);
    }
    out.into_iter().map(|(_, t)| t).collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::mvt::TileEncoder;
    use crate::style::{Color, Layer};

    fn wood(ring: &[[i32; 2]]) -> mvt::VectorTile {
        let mut t = TileEncoder::new();
        let mut l = t.layer("landcover", 4096);
        l.feature(
            None,
            GeomType::Polygon,
            &[ring],
            &[("kind", "forest".into())],
        );
        l.finish();
        mvt::decode(&t.finish()).unwrap()
    }

    fn style(density: f32) -> Style {
        Style::new("t", Color::WHITE).with(
            Layer::trees("trees", "landcover", density, Color::rgb(60, 110, 50)).zooms(15.0, 24.0),
        )
    }

    fn of(tile: TileId, t: &mvt::VectorTile, style: &Style, zoom: f32) -> Vec<Tree> {
        let layers: Vec<&mvt::Layer> = t.layers.iter().collect();
        trees(tile, &layers, style, zoom)
    }

    const ALL: &[[i32; 2]] = &[[-64, -64], [4160, -64], [4160, 4160], [-64, 4160]];

    #[test]
    fn trees_stand_as_densely_as_asked_inside_their_polygons() {
        // Zoom 16 at 50° north: a tile is 387 m across, 15 hectares.
        let tile = TileId::new(16, 34_000, 22_000);
        let t = wood(ALL);
        let style = style(40.0);
        let trees = of(tile, &t, &style, 17.0);
        let (nw, side) = tile_square(tile);
        let m = WorldPoint::new(nw.x + side / 2.0, nw.y + side / 2.0).meters_per_unit() * side;
        let expect = 40.0 * m * m / 10_000.0;
        let n = trees.len() as f64;
        assert!(
            (n - expect).abs() < expect * 0.1,
            "{n} trees, {expect} expected"
        );
        // Only inside: a triangle holds about half.
        let half = wood(&[[0, 0], [4096, 0], [0, 4096]]);
        let inside = of(tile, &half, &style, 17.0);
        assert!(inside.iter().all(|t| t.at[0] + t.at[1] <= 4096.0));
        let ratio = inside.len() as f64 / n;
        assert!((ratio - 0.5).abs() < 0.06, "{ratio}");
        // Placed the same every build, every one inside the tile.
        assert_eq!(trees, of(tile, &t, &style, 17.0));
        assert!(trees.iter().all(|t| (0.0..4096.0).contains(&t.at[0])));
        // Below the layer's zoom, none.
        assert!(of(tile, &t, &style, 14.0).is_empty());
    }

    #[test]
    fn neighbouring_tiles_and_zooms_agree_on_where_trees_stand() {
        let t = wood(ALL);
        let style = style(60.0);
        // A tile's trees are those its four children place, at the same
        // share.
        let parent = TileId::new(15, 17_000, 11_000);
        let mut theirs: Vec<[f64; 2]> = Vec::new();
        for (dx, dy) in [(0, 0), (1, 0), (0, 1), (1, 1)] {
            let child = TileId::new(16, 34_000 + dx, 22_000 + dy);
            for tree in of(child, &t, &style, 17.0) {
                theirs.push([
                    (f64::from(tree.at[0]) + f64::from(dx) * 4096.0) / 2.0,
                    (f64::from(tree.at[1]) + f64::from(dy) * 4096.0) / 2.0,
                ]);
            }
        }
        let ours: Vec<[f64; 2]> = of(parent, &t, &style, 17.0)
            .iter()
            .map(|t| [f64::from(t.at[0]), f64::from(t.at[1])])
            .collect();
        assert!(ours.len() < MAX_TREES);
        assert_eq!(ours.len(), theirs.len());
        for p in &ours {
            assert!(
                theirs
                    .iter()
                    .any(|q| (p[0] - q[0]).abs() < 0.05 && (p[1] - q[1]).abs() < 0.05),
                "{p:?}"
            );
        }
        // Zoomed out, fewer stand, each where it stood.
        let tile = TileId::new(16, 34_000, 22_000);
        let near = of(tile, &t, &style, 17.0);
        let far = of(tile, &t, &style, 15.0);
        assert!(far.len() * 3 < near.len() && !far.is_empty());
        assert!(far.iter().all(|f| near.iter().any(|n| n.at == f.at)));
    }

    #[test]
    fn a_tile_keeps_its_lowest_ranked_trees_past_its_limit() {
        let tile = TileId::new(13, 4_250, 2_750);
        let trees = of(tile, &wood(ALL), &style(80.0), 17.0);
        assert_eq!(trees.len(), MAX_TREES);
        assert!(trees.iter().any(|t| t.conifer) && trees.iter().any(|t| !t.conifer));
    }
}
