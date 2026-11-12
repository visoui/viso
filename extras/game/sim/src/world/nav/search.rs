//! Paths over the grid: A* between surfaces, eight ways, a diagonal only
//! where both its sides are open, each step up or down at most the climb;
//! then pulled taut, a waypoint dropped wherever the straight walk past it
//! stays on the grid.
//!
//! A far goal is found in two levels ([`route`]): first the regions of the
//! tiles (the surfaces of a tile one walks between without leaving it),
//! each joined to those of the four tiles beside it where a surface of one
//! on the shared edge meets one of the other within the climb, then the
//! surfaces within the band of tiles that way crosses, so the search is as
//! large as the way, not the area it could flood.
//!
//! Every cost is single-precision arithmetic in a fixed order and ties
//! break by the node, so a path is the same on every target.

use alloc::collections::{BTreeMap, BTreeSet, BinaryHeap};
use alloc::vec::Vec;
use core::cmp::Reverse;

#[cfg(not(feature = "std"))]
use viso_behavior::FloatMath as _;

use super::grid::{LAYERS, SIDE, STEP, centre, sample_of, split};

/// A surface: a global sample and the height there.
#[derive(Debug, Clone, Copy, PartialEq)]
pub(crate) struct Node {
    pub(crate) g: (i64, i64),
    pub(crate) h: f32,
}

/// What the search reads: the surfaces of a global sample.
pub(crate) trait Surfaces {
    fn surfaces(&mut self, g: (i64, i64)) -> &[f32];
}

/// The most nodes one search expands, but in a band of tiles.
pub(crate) const MAX_EXPANDED: usize = 40_000;
/// The most a search in a band expands: a node budget for each tile in
/// it, between one search's and eight.
const PER_BAND_TILE: usize = 1024;
/// How many tiles apart, along x plus along z, a goal is searched for
/// over the surfaces alone.
const NEAR_TILES: i32 = 4;
/// The most tiles the search over tiles expands.
const MAX_TILES: usize = 4096;
/// How far around a point its nearest surface is looked for, in samples.
const SNAP: i64 = 3;

/// The surface at `g` nearest height `y` within `climb`.
pub(crate) fn surface_near(
    map: &mut dyn Surfaces,
    g: (i64, i64),
    y: f32,
    climb: f32,
) -> Option<f32> {
    map.surfaces(g)
        .iter()
        .copied()
        .filter(|h| (h - y).abs() <= climb)
        .min_by(|a, b| (a - y).abs().total_cmp(&(b - y).abs()))
}

/// The surface nearest world point `at`: under it, or around it within a
/// few samples, nearest first; a surface far below counts as the one under
/// a point in the air.
pub(crate) fn snap(map: &mut dyn Surfaces, at: [f32; 3], climb: f32) -> Option<Node> {
    let g = sample_of(at[0], at[2]);
    for ring in 0..=SNAP {
        let mut best: Option<(f32, Node)> = None;
        for dz in -ring..=ring {
            for dx in -ring..=ring {
                if dx.abs().max(dz.abs()) != ring {
                    continue;
                }
                let n = (g.0 + dx, g.1 + dz);
                // The highest surface no higher than a climb above the
                // point.
                let h = map
                    .surfaces(n)
                    .iter()
                    .copied()
                    .filter(|&h| h <= at[1] + climb)
                    .reduce(f32::max);
                if let Some(h) = h {
                    let [cx, cz] = centre(n);
                    let d = (cx - at[0]) * (cx - at[0]) + (cz - at[2]) * (cz - at[2]);
                    if best.is_none_or(|(b, _)| d < b) {
                        best = Some((d, Node { g: n, h }));
                    }
                }
            }
        }
        if let Some((_, node)) = best {
            return Some(node);
        }
    }
    None
}

/// A node's key: its sample and the bits of its height.
type NodeKey = (i64, i64, u32);

fn key(g: (i64, i64), layer: f32) -> NodeKey {
    (g.0, g.1, layer.to_bits())
}

/// The octile distance between samples, in metres.
fn estimate(a: (i64, i64), b: (i64, i64)) -> f32 {
    let (dx, dz) = ((a.0 - b.0).abs() as f32, (a.1 - b.1).abs() as f32);
    let (lo, hi) = if dx < dz { (dx, dz) } else { (dz, dx) };
    (hi - lo + lo * core::f32::consts::SQRT_2) * STEP
}

/// The surfaces from `from` toward `to`, both included, and the nodes
/// expanded finding them: [`search`] over the surfaces when `to` is near,
/// else over the band of tiles the way over the tiles crosses (each tile
/// on it and the eight about it), and over the surfaces alone when no way
/// over the tiles leaves `from`'s.
pub(crate) fn route(
    map: &mut dyn Surfaces,
    from: Node,
    to: Node,
    climb: f32,
) -> (Vec<Node>, usize) {
    let (a, b) = (split(from.g).0, split(to.g).0);
    if (a.0 - b.0).abs() + (a.1 - b.1).abs() <= NEAR_TILES {
        return search(map, from, to, climb, None, MAX_EXPANDED);
    }
    let way = tiles_between(map, from, to, climb);
    if way.len() < 2 {
        return search(map, from, to, climb, None, MAX_EXPANDED);
    }
    let mut band = BTreeSet::new();
    for &(x, z) in &way {
        for dz in -1..=1 {
            for dx in -1..=1 {
                band.insert((x + dx, z + dz));
            }
        }
    }
    let cap = (band.len() * PER_BAND_TILE).clamp(MAX_EXPANDED, 8 * MAX_EXPANDED);
    search(map, from, to, climb, Some(&band), cap)
}

/// A tile's regions: for each sample, row by row, the region of each of
/// its surfaces; surfaces beside each other within the climb share one.
struct Regions(Vec<[u16; LAYERS]>);

/// No region: a layer the sample has no surface on.
const NO_REGION: u16 = u16::MAX;

/// The global sample at `(i, j)` of tile `t`.
fn sample_in(t: (i32, i32), i: usize, j: usize) -> (i64, i64) {
    let side = SIDE as i64;
    (
        i64::from(t.0) * side + i as i64,
        i64::from(t.1) * side + j as i64,
    )
}

/// The surfaces of `g`, copied out of the map.
fn heights(map: &mut dyn Surfaces, g: (i64, i64)) -> ([f32; LAYERS], usize) {
    let mut out = [0.0f32; LAYERS];
    let s = map.surfaces(g);
    let n = s.len().min(LAYERS);
    out[..n].copy_from_slice(&s[..n]);
    (out, n)
}

impl Regions {
    /// Tile `t`'s regions, filled four ways from each surface not yet in
    /// one, in sample and layer order.
    fn of(map: &mut dyn Surfaces, t: (i32, i32), climb: f32) -> Regions {
        let mut all: Vec<([f32; LAYERS], usize)> = Vec::with_capacity(SIDE * SIDE);
        for j in 0..SIDE {
            for i in 0..SIDE {
                all.push(heights(map, sample_in(t, i, j)));
            }
        }
        let mut labels = alloc::vec![[NO_REGION; LAYERS]; SIDE * SIDE];
        let mut next = 0u16;
        let mut stack = Vec::new();
        for start in 0..SIDE * SIDE {
            for layer in 0..all[start].1 {
                if labels[start][layer] != NO_REGION {
                    continue;
                }
                labels[start][layer] = next;
                stack.push((start, layer));
                while let Some((at, l)) = stack.pop() {
                    let h = all[at].0[l];
                    let (i, j) = (at % SIDE, at / SIDE);
                    let beside = [
                        (i > 0).then(|| at - 1),
                        (i + 1 < SIDE).then(|| at + 1),
                        (j > 0).then(|| at - SIDE),
                        (j + 1 < SIDE).then(|| at + SIDE),
                    ];
                    for n in beside.into_iter().flatten() {
                        let (heights, count) = all[n];
                        for (m, &o) in heights[..count].iter().enumerate() {
                            if labels[n][m] == NO_REGION && (o - h).abs() <= climb {
                                labels[n][m] = next;
                                stack.push((n, m));
                            }
                        }
                    }
                }
                next = next.saturating_add(1).min(NO_REGION - 1);
            }
        }
        Regions(labels)
    }

    /// The region of the surface `layer` of sample `(i, j)`.
    fn at(&self, i: usize, j: usize, layer: usize) -> u16 {
        self.0[j * SIDE + i][layer]
    }
}

/// A region of a tile: the node the search over the tiles walks.
type Area = ((i32, i32), u16);

/// The regions tile `t`'s regions are kept in, made when first wanted.
fn regions_of<'r>(
    map: &mut dyn Surfaces,
    regions: &'r mut BTreeMap<(i32, i32), Regions>,
    t: (i32, i32),
    climb: f32,
) -> &'r Regions {
    regions
        .entry(t)
        .or_insert_with(|| Regions::of(map, t, climb))
}

/// The region of `node`'s surface.
fn area_of(
    map: &mut dyn Surfaces,
    regions: &mut BTreeMap<(i32, i32), Regions>,
    node: Node,
    climb: f32,
) -> Area {
    let (t, i, j) = split(node.g);
    let (hs, n) = heights(map, node.g);
    let layer = (0..n).find(|&l| hs[l] == node.h).unwrap_or(0);
    (t, regions_of(map, regions, t, climb).at(i, j, layer))
}

/// The regions of the tile beside `a`'s, `d` along x or z, that one of
/// `a`'s surfaces on the edge between meets within `climb`, in order.
fn across(
    map: &mut dyn Surfaces,
    regions: &mut BTreeMap<(i32, i32), Regions>,
    a: Area,
    d: (i32, i32),
    climb: f32,
) -> Vec<u16> {
    let b = (a.0.0 + d.0, a.0.1 + d.1);
    let last = SIDE - 1;
    let mut out = Vec::new();
    for k in 0..SIDE {
        // The sample on `a`'s edge and the one across it on `b`'s.
        let ((i, j), (bi, bj)) = match d {
            (1, _) => ((last, k), (0, k)),
            (-1, _) => ((0, k), (last, k)),
            (_, 1) => ((k, last), (k, 0)),
            _ => ((k, 0), (k, last)),
        };
        let (here, n) = heights(map, sample_in(a.0, i, j));
        let (there, m) = heights(map, sample_in(b, bi, bj));
        regions_of(map, regions, a.0, climb);
        regions_of(map, regions, b, climb);
        for (l, &h) in here[..n].iter().enumerate() {
            if regions[&a.0].at(i, j, l) != a.1 {
                continue;
            }
            for (o, &t) in there[..m].iter().enumerate() {
                if (t - h).abs() <= climb {
                    let r = regions[&b].at(bi, bj, o);
                    if !out.contains(&r) {
                        out.push(r);
                    }
                }
            }
        }
    }
    out.sort_unstable();
    out
}

/// The tiles from `from`'s toward `to`'s, both included, each beside the
/// last: A* over the tiles' regions, to `to`'s when it is reached, else to
/// the one reached nearest it.
fn tiles_between(map: &mut dyn Surfaces, from: Node, to: Node, climb: f32) -> Vec<(i32, i32)> {
    let mut regions = BTreeMap::new();
    let start = area_of(map, &mut regions, from, climb);
    let goal = area_of(map, &mut regions, to, climb);
    let estimate = |a: Area| ((a.0.0 - goal.0.0).abs() + (a.0.1 - goal.0.1).abs()) as u32;
    let mut came: BTreeMap<Area, (u32, Option<Area>)> = BTreeMap::new();
    let mut open = BinaryHeap::new();
    let mut done = BTreeSet::new();
    came.insert(start, (0, None));
    open.push(Reverse((estimate(start), start)));
    let mut closest = (estimate(start), start);
    while let Some(Reverse((_, a))) = open.pop() {
        if !done.insert(a) {
            continue;
        }
        let left = estimate(a);
        if left < closest.0 {
            closest = (left, a);
        }
        if a == goal || done.len() > MAX_TILES {
            break;
        }
        let cost = came[&a].0;
        for d in [(1, 0), (-1, 0), (0, 1), (0, -1)] {
            let t = (a.0.0 + d.0, a.0.1 + d.1);
            for r in across(map, &mut regions, a, d, climb) {
                let n = (t, r);
                if done.contains(&n) || came.get(&n).is_some_and(|c| c.0 <= cost + 1) {
                    continue;
                }
                came.insert(n, (cost + 1, Some(a)));
                open.push(Reverse((cost + 1 + estimate(n), n)));
            }
        }
    }
    let mut way = Vec::new();
    let mut at = Some(closest.1);
    while let Some(a) = at {
        way.push(a.0);
        at = came[&a].1;
    }
    way.reverse();
    way
}

/// The surfaces from `from` toward `to`, both included, and the nodes
/// expanded: to `to` when it is reached, else to the expanded surface
/// nearest it; over the tiles of `band` alone when given, expanding at
/// most `cap` nodes.
pub(crate) fn search(
    map: &mut dyn Surfaces,
    from: Node,
    to: Node,
    climb: f32,
    band: Option<&BTreeSet<(i32, i32)>>,
    cap: usize,
) -> (Vec<Node>, usize) {
    const DIRS: [(i64, i64); 8] = [
        (1, 0),
        (-1, 0),
        (0, 1),
        (0, -1),
        (1, 1),
        (1, -1),
        (-1, 1),
        (-1, -1),
    ];
    // Per node: its cost so far and the node it was reached from.
    let mut seen: BTreeMap<NodeKey, (f32, Option<NodeKey>, Node)> = BTreeMap::new();
    let mut open: BinaryHeap<Reverse<(u32, NodeKey)>> = BinaryHeap::new();
    let start = key(from.g, from.h);
    seen.insert(start, (0.0, None, from));
    open.push(Reverse((estimate(from.g, to.g).to_bits(), start)));
    let mut closest = (estimate(from.g, to.g), start);
    let mut expanded = 0;
    let goal = key(to.g, to.h);
    let mut done = BTreeMap::new();
    while let Some(Reverse((_, k))) = open.pop() {
        if done.insert(k, ()).is_some() {
            continue;
        }
        if k == goal {
            closest = (0.0, k);
            break;
        }
        expanded += 1;
        if expanded > cap {
            break;
        }
        let (cost, _, node) = seen[&k];
        let left = estimate(node.g, to.g);
        if left < closest.0 {
            closest = (left, k);
        }
        for (dx, dz) in DIRS {
            let g = (node.g.0 + dx, node.g.1 + dz);
            if band.is_some_and(|b| !b.contains(&split(g).0)) {
                continue;
            }
            let Some(h) = surface_near(map, g, node.h, climb) else {
                continue;
            };
            if dx != 0 && dz != 0 {
                // No corner cut: both sides open at a height between.
                let side =
                    |map: &mut dyn Surfaces, s| surface_near(map, s, node.h, climb).is_some();
                if !side(map, (node.g.0 + dx, node.g.1)) || !side(map, (node.g.0, node.g.1 + dz)) {
                    continue;
                }
            }
            let flat = if dx != 0 && dz != 0 {
                STEP * core::f32::consts::SQRT_2
            } else {
                STEP
            };
            let next = cost + flat + (h - node.h).abs();
            let nk = key(g, h);
            if done.contains_key(&nk) {
                continue;
            }
            if seen.get(&nk).is_none_or(|e| next < e.0) {
                seen.insert(nk, (next, Some(k), Node { g, h }));
                let f = next + estimate(g, to.g);
                open.push(Reverse((f.to_bits(), nk)));
            }
        }
    }
    let mut path = Vec::new();
    let mut at = Some(closest.1);
    while let Some(k) = at {
        let (_, prev, node) = seen[&k];
        path.push(node);
        at = prev;
    }
    path.reverse();
    (path, expanded)
}

/// Whether a character walks straight from `a` to `b` over surfaces each
/// within the climb of the last, looked at every quarter sample.
fn straight(map: &mut dyn Surfaces, a: Node, b: Node, climb: f32) -> bool {
    let [ax, az] = centre(a.g);
    let [bx, bz] = centre(b.g);
    let (dx, dz) = (bx - ax, bz - az);
    let length = (dx * dx + dz * dz).sqrt();
    let steps = (length / (STEP * 0.25)) as usize + 1;
    let mut h = a.h;
    // The samples beside the line too, a radius each side being what the
    // grid already keeps clear of walls: the line's own samples suffice.
    for s in 1..=steps {
        let t = s as f32 / steps as f32;
        let g = sample_of(ax + dx * t, az + dz * t);
        match surface_near(map, g, h, climb) {
            Some(next) => h = next,
            None => return false,
        }
    }
    (h - b.h).abs() <= climb
}

/// `path` pulled taut: from each kept surface, the farthest later one in
/// sight is kept next, looking at most `LOOK` ahead.
pub(crate) fn smooth(map: &mut dyn Surfaces, path: &[Node], climb: f32) -> Vec<Node> {
    const LOOK: usize = 48;
    let Some(&first) = path.first() else {
        return Vec::new();
    };
    let mut out = alloc::vec![first];
    let mut i = 0;
    while i + 1 < path.len() {
        let mut next = i + 1;
        for j in (i + 2..path.len().min(i + 1 + LOOK)).rev() {
            if straight(map, path[i], path[j], climb) {
                next = j;
                break;
            }
        }
        out.push(path[next]);
        i = next;
    }
    out
}

#[cfg(test)]
mod tests {
    use super::super::grid::{NavAgentShape, Solid, Tile, split};
    use super::*;

    struct Map(BTreeMap<(i32, i32), Tile>, Vec<Solid>);

    impl Surfaces for Map {
        fn surfaces(&mut self, g: (i64, i64)) -> &[f32] {
            let (t, i, j) = split(g);
            let solids = &self.1;
            self.0
                .entry(t)
                .or_insert_with(|| Tile::build(t, solids, &(), NavAgentShape::default()))
                .at(i, j)
        }
    }

    #[test]
    fn a_path_goes_round_a_wall_and_is_pulled_taut() {
        let floor = Solid {
            min: [-20.0, -1.0, -20.0],
            max: [20.0, 0.0, 20.0],
        };
        // A wall across x = 0 from z = -10 to 6: the way round is past its
        // end at z = 6.
        let wall = Solid {
            min: [-0.5, 0.0, -10.0],
            max: [0.5, 2.0, 6.0],
        };
        let mut map = Map(BTreeMap::new(), alloc::vec![floor, wall]);
        let climb = NavAgentShape::default().climb;
        let from = snap(&mut map, [-5.0, 0.0, 0.0], climb).unwrap();
        let to = snap(&mut map, [5.0, 0.0, 0.0], climb).unwrap();
        let (path, _) = search(&mut map, from, to, climb, None, MAX_EXPANDED);
        assert_eq!(path.last().unwrap().g, to.g, "reached");
        assert!(path.iter().any(|n| centre(n.g)[1] > 6.0), "round the end");
        let taut = smooth(&mut map, &path, climb);
        assert!(taut.len() <= 4 && taut.len() >= 3, "{taut:?}");
        assert_eq!(taut.first(), path.first());
        assert_eq!(taut.last(), path.last());
        // Enclosed: the closest it gets.
        let boxed = [
            Solid {
                min: [8.0, 0.0, -3.0],
                max: [9.0, 2.0, 3.0],
            },
            Solid {
                min: [13.0, 0.0, -3.0],
                max: [14.0, 2.0, 3.0],
            },
            Solid {
                min: [8.0, 0.0, -3.0],
                max: [14.0, 2.0, -2.0],
            },
            Solid {
                min: [8.0, 0.0, 2.0],
                max: [14.0, 2.0, 3.0],
            },
        ];
        let mut map = Map(BTreeMap::new(), [floor].into_iter().chain(boxed).collect());
        let inside = snap(&mut map, [11.0, 0.0, 0.0], climb).unwrap();
        let from = snap(&mut map, [0.0, 0.0, 0.0], climb).unwrap();
        let (path, _) = search(&mut map, from, inside, climb, None, MAX_EXPANDED);
        let [x, z] = centre(path.last().unwrap().g);
        assert!(path.last().unwrap().g != inside.g);
        // Against the box's outside, as near the point as that gets.
        assert!(!(x > 8.0 && x < 14.0 && z > -3.0 && z < 3.0), "{x} {z}");
        assert!((x - 11.0).abs() + z.abs() < 4.5, "{x} {z}");
    }

    #[test]
    fn a_far_goal_past_a_long_wall_is_found_over_the_tiles_first() {
        let floor = Solid {
            min: [-200.0, -1.0, -200.0],
            max: [200.0, 0.0, 200.0],
        };
        // A wall 300 m long between the two: the way round is 150 m out.
        let wall = Solid {
            min: [-0.5, 0.0, -150.0],
            max: [0.5, 2.0, 150.0],
        };
        let mut map = Map(BTreeMap::new(), alloc::vec![floor, wall]);
        let climb = NavAgentShape::default().climb;
        let from = snap(&mut map, [-40.0, 0.0, 0.0], climb).unwrap();
        let to = snap(&mut map, [40.0, 0.0, 0.0], climb).unwrap();
        // Over the surfaces alone, the search floods the wall's side and
        // gives up short of the goal.
        let (flooded, _) = search(&mut map, from, to, climb, None, MAX_EXPANDED);
        assert_ne!(flooded.last().unwrap().g, to.g, "the flood reached it");
        let (path, expanded) = route(&mut map, from, to, climb);
        assert_eq!(path.last().unwrap().g, to.g, "reached");
        assert!(
            path.iter().any(|n| centre(n.g)[1].abs() > 150.0),
            "round the end"
        );
        assert!(expanded < 8 * MAX_EXPANDED, "{expanded}");
        // Each step to a sample beside the last.
        for w in path.windows(2) {
            let (dx, dz) = (w[1].g.0 - w[0].g.0, w[1].g.1 - w[0].g.1);
            assert!(dx.abs() <= 1 && dz.abs() <= 1, "{w:?}");
        }
        // A goal walled in all round is as near as the tiles get it.
        let shut = [
            Solid {
                min: [60.0, 0.0, -40.0],
                max: [61.0, 2.0, 40.0],
            },
            Solid {
                min: [139.0, 0.0, -40.0],
                max: [140.0, 2.0, 40.0],
            },
            Solid {
                min: [60.0, 0.0, -40.0],
                max: [140.0, 2.0, -39.0],
            },
            Solid {
                min: [60.0, 0.0, 39.0],
                max: [140.0, 2.0, 40.0],
            },
        ];
        let mut map = Map(BTreeMap::new(), [floor].into_iter().chain(shut).collect());
        let inside = snap(&mut map, [100.0, 0.0, 0.0], climb).unwrap();
        let from = snap(&mut map, [0.0, 0.0, 0.0], climb).unwrap();
        let (path, _) = route(&mut map, from, inside, climb);
        let [x, z] = centre(path.last().unwrap().g);
        assert!(!(x > 60.0 && x < 140.0 && z > -40.0 && z < 40.0), "{x} {z}");
        assert!(
            (x - 100.0).abs() + z.abs() < 45.0,
            "against the wall: {x} {z}"
        );
    }

    #[test]
    fn a_ramp_of_low_steps_is_climbed_and_a_cliff_is_not() {
        let floor = Solid {
            min: [-20.0, -1.0, -20.0],
            max: [20.0, 0.0, 20.0],
        };
        let mut solids = alloc::vec![floor];
        // Steps of 0.25 m every metre up to a deck 2 m high.
        for k in 1..=8 {
            solids.push(Solid {
                min: [k as f32, 0.0, -1.0],
                max: [k as f32 + 1.0, k as f32 * 0.25, 1.0],
            });
        }
        solids.push(Solid {
            min: [9.0, 0.0, -6.0],
            max: [14.0, 2.0, 6.0],
        });
        let mut map = Map(BTreeMap::new(), solids);
        let climb = NavAgentShape::default().climb;
        let from = snap(&mut map, [-4.0, 0.0, -4.0], climb).unwrap();
        let to = snap(&mut map, [12.0, 2.0, 4.0], climb).unwrap();
        assert_eq!(to.h, 2.0);
        let (path, _) = search(&mut map, from, to, climb, None, MAX_EXPANDED);
        assert_eq!(path.last().unwrap().g, to.g, "up the steps");
        assert!(path.iter().any(|n| n.h == 1.0), "by the steps");
    }
}
