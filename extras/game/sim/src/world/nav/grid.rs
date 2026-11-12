//! Walkable surfaces on a grid: 16-metre tiles of half-metre samples, each
//! sample holding the heights a character can stand at there, lowest first.
//! A surface is the top of a solid with room for the character above it,
//! and not too near a wall: no solid within the character's radius rises
//! past a step above it and below its head.

use alloc::vec;
use alloc::vec::Vec;

/// Samples along a tile's side.
pub(crate) const SIDE: usize = 32;
/// A sample's width, in metres.
pub(crate) const STEP: f32 = 0.5;
/// A tile's width, in metres.
pub(crate) const TILE: f32 = SIDE as f32 * STEP;
/// The most surfaces a sample holds.
pub(crate) const LAYERS: usize = 4;

/// The character the grid is walkable for.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct NavAgentShape {
    /// How far from a wall its centre stays, in metres.
    pub radius: f32,
    /// The room it needs above a surface.
    pub height: f32,
    /// The highest step it walks up, or down, between samples.
    pub climb: f32,
    /// The farthest it drops off an edge to a surface below, 0 for none.
    pub drop: f32,
    /// The widest gap it jumps across to a surface no higher than a climb
    /// above, 0 for none.
    pub jump: f32,
}

impl NavAgentShape {
    /// It, dropping up to `metres` off an edge.
    pub fn with_drop(mut self, metres: f32) -> NavAgentShape {
        self.drop = metres;
        self
    }

    /// It, jumping gaps up to `metres` wide.
    pub fn with_jump(mut self, metres: f32) -> NavAgentShape {
        self.jump = metres;
        self
    }

    /// It `radius` wide each side and `height` tall, climbing what the
    /// default does.
    pub fn sized(radius: f32, height: f32) -> NavAgentShape {
        NavAgentShape {
            radius,
            height,
            ..NavAgentShape::default()
        }
    }
}

impl Default for NavAgentShape {
    /// A kit character: 0.4 m wide each side, 1.8 m tall, stepping what
    /// the step-up of the arcade engine lets it, neither dropping nor
    /// jumping.
    fn default() -> NavAgentShape {
        NavAgentShape {
            radius: 0.4,
            height: 1.8,
            climb: 0.5,
            drop: 0.0,
            jump: 0.0,
        }
    }
}

/// A solid, by its corners.
#[derive(Debug, Clone, Copy, PartialEq)]
pub(crate) struct Solid {
    pub(crate) min: [f32; 3],
    pub(crate) max: [f32; 3],
}

/// The ground under the tiles: terrain heights, `None` off every piece.
pub(crate) trait Ground {
    fn height_at(&self, x: f32, z: f32) -> Option<f32>;
}

impl Ground for () {
    fn height_at(&self, _: f32, _: f32) -> Option<f32> {
        None
    }
}

/// A tile's surfaces.
#[derive(Debug, Clone, PartialEq)]
pub(crate) struct Tile {
    /// Each sample's surfaces, lowest first, `count` of them.
    pub(crate) heights: Vec<[f32; LAYERS]>,
    pub(crate) count: Vec<u8>,
}

impl Tile {
    /// The surfaces of sample `(i, j)`.
    pub(crate) fn at(&self, i: usize, j: usize) -> &[f32] {
        let k = j * SIDE + i;
        &self.heights[k][..usize::from(self.count[k])]
    }

    /// The surfaces of the sample at index `k`, row by row.
    pub(crate) fn at_index(&self, k: usize) -> &[f32] {
        &self.heights[k][..usize::from(self.count[k])]
    }

    /// The tile at `(tx, tz)` over `solids` and `ground`, for `shape`:
    /// `solids` are those that may reach it, others are skipped.
    pub(crate) fn build(
        (tx, tz): (i32, i32),
        solids: &[Solid],
        ground: &dyn Ground,
        shape: NavAgentShape,
    ) -> Tile {
        let origin = [tx as f32 * TILE, tz as f32 * TILE];
        let r = shape.radius;
        // The solids near enough to matter, the radius around the tile.
        let near: Vec<Solid> = solids
            .iter()
            .copied()
            .filter(|s| {
                s.max[0] >= origin[0] - r
                    && s.min[0] <= origin[0] + TILE + r
                    && s.max[2] >= origin[1] - r
                    && s.min[2] <= origin[1] + TILE + r
            })
            .collect();
        let mut tile = Tile {
            heights: vec![[0.0; LAYERS]; SIDE * SIDE],
            count: vec![0; SIDE * SIDE],
        };
        let mut spans: Vec<(f32, f32)> = Vec::new();
        for j in 0..SIDE {
            for i in 0..SIDE {
                let x = origin[0] + (i as f32 + 0.5) * STEP;
                let z = origin[1] + (j as f32 + 0.5) * STEP;
                spans.clear();
                if let Some(h) = ground.height_at(x, z) {
                    spans.push((f32::NEG_INFINITY, h));
                }
                for s in &near {
                    if x >= s.min[0] && x <= s.max[0] && z >= s.min[2] && z <= s.max[2] {
                        spans.push((s.min[1], s.max[1]));
                    }
                }
                spans.sort_by(|a, b| a.0.total_cmp(&b.0).then(a.1.total_cmp(&b.1)));
                // Overlapping solids are one.
                let mut merged: Vec<(f32, f32)> = Vec::with_capacity(spans.len());
                for &(lo, hi) in &spans {
                    match merged.last_mut() {
                        Some(last) if lo <= last.1 => last.1 = last.1.max(hi),
                        _ => merged.push((lo, hi)),
                    }
                }
                let k = j * SIDE + i;
                for (n, &(_, top)) in merged.iter().enumerate() {
                    let ceiling = merged.get(n + 1).map_or(f32::INFINITY, |s| s.0);
                    if ceiling - top < shape.height {
                        continue;
                    }
                    // A wall within the radius: a solid rising past a step
                    // above the surface and below the head.
                    let walled = near.iter().any(|s| {
                        x >= s.min[0] - r
                            && x <= s.max[0] + r
                            && z >= s.min[2] - r
                            && z <= s.max[2] + r
                            && s.max[1] > top + shape.climb
                            && s.min[1] < top + shape.height
                    });
                    if walled || usize::from(tile.count[k]) == LAYERS {
                        continue;
                    }
                    tile.heights[k][usize::from(tile.count[k])] = top;
                    tile.count[k] += 1;
                }
            }
        }
        tile
    }
}

/// The tile and sample holding world `(x, z)`.
pub(crate) fn sample_of(x: f32, z: f32) -> (i64, i64) {
    ((x / STEP).floor() as i64, (z / STEP).floor() as i64)
}

/// The tile of global sample `(gx, gz)` and its place in it.
pub(crate) fn split(g: (i64, i64)) -> ((i32, i32), usize, usize) {
    let side = SIDE as i64;
    (
        (g.0.div_euclid(side) as i32, g.1.div_euclid(side) as i32),
        g.0.rem_euclid(side) as usize,
        g.1.rem_euclid(side) as usize,
    )
}

/// The world centre of global sample `(gx, gz)`.
pub(crate) fn centre(g: (i64, i64)) -> [f32; 2] {
    [(g.0 as f32 + 0.5) * STEP, (g.1 as f32 + 0.5) * STEP]
}

#[cfg(test)]
mod tests {
    use super::*;

    fn floor() -> Solid {
        Solid {
            min: [-20.0, -1.0, -20.0],
            max: [20.0, 0.0, 20.0],
        }
    }

    #[test]
    fn a_floor_is_walkable_but_not_by_a_wall_or_under_a_low_roof() {
        let wall = Solid {
            min: [4.0, 0.0, 0.0],
            max: [5.0, 3.0, 16.0],
        };
        let roof = Solid {
            min: [8.0, 1.0, 0.0],
            max: [12.0, 1.2, 16.0],
        };
        let step = Solid {
            min: [13.0, 0.0, 0.0],
            max: [14.0, 0.3, 16.0],
        };
        let tile = Tile::build(
            (0, 0),
            &[floor(), wall, roof, step],
            &(),
            NavAgentShape::default(),
        );
        assert_eq!(tile.at(0, 4), [0.0]);
        // The wall from 4 to 5 m, kept 0.4 m from: samples 7 (3.75 m) on
        // are blocked up to 10 (5.25 m).
        assert_eq!(tile.at(6, 4), [0.0]);
        assert!(tile.at(7, 4).is_empty() && tile.at(10, 4).is_empty());
        assert_eq!(tile.at(11, 4), [0.0]);
        // Under the roof: the floor has no room, the roof's top does.
        assert_eq!(tile.at(20, 4), [1.2]);
        // A low step is walked up onto, not around.
        assert_eq!(tile.at(26, 4), [0.3]);
        assert_eq!(tile.at(25, 4), [0.0]);
    }

    #[test]
    fn a_bridge_holds_two_surfaces() {
        let bridge = Solid {
            min: [0.0, 3.0, 4.0],
            max: [16.0, 3.2, 6.0],
        };
        let tile = Tile::build((0, 0), &[floor(), bridge], &(), NavAgentShape::default());
        assert_eq!(tile.at(4, 10), [0.0, 3.2]);
        assert_eq!(tile.at(4, 2), [0.0]);
    }
}
