//! Paths over the grid: A* between surfaces, eight ways, a diagonal only
//! where both its sides are open, each step up or down at most the climb;
//! then pulled taut, a waypoint dropped wherever the straight walk past it
//! stays on the grid.
//!
//! Every cost is single-precision arithmetic in a fixed order and ties
//! break by the node, so a path is the same on every target.

use alloc::collections::{BTreeMap, BinaryHeap};
use alloc::vec::Vec;
use core::cmp::Reverse;

#[cfg(not(feature = "std"))]
use viso_behavior::FloatMath as _;

use super::grid::{STEP, centre, sample_of};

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

/// The most nodes one search expands.
pub(crate) const MAX_EXPANDED: usize = 40_000;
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

/// The surfaces from `from` toward `to`, both included: to `to` when it is
/// reached, else to the expanded surface nearest it. `None` when `from`
/// is `to`'s sample already reached is no case; an empty list never.
pub(crate) fn search(map: &mut dyn Surfaces, from: Node, to: Node, climb: f32) -> Vec<Node> {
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
        if expanded > MAX_EXPANDED {
            break;
        }
        let (cost, _, node) = seen[&k];
        let left = estimate(node.g, to.g);
        if left < closest.0 {
            closest = (left, k);
        }
        for (dx, dz) in DIRS {
            let g = (node.g.0 + dx, node.g.1 + dz);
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
    path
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
        let path = search(&mut map, from, to, climb);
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
        let path = search(&mut map, from, inside, climb);
        let [x, z] = centre(path.last().unwrap().g);
        assert!(path.last().unwrap().g != inside.g);
        // Against the box's outside, as near the point as that gets.
        assert!(!(x > 8.0 && x < 14.0 && z > -3.0 && z < 3.0), "{x} {z}");
        assert!((x - 11.0).abs() + z.abs() < 4.5, "{x} {z}");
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
        let path = search(&mut map, from, to, climb);
        assert_eq!(path.last().unwrap().g, to.g, "up the steps");
        assert!(path.iter().any(|n| n.h == 1.0), "by the steps");
    }
}
