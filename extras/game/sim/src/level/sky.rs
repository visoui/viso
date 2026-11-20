//! Baked sky light of what a cell scatters: how much of the sky each
//! scattered copy sees past the cell's boxes, the other copies and its
//! terrain, from its top and its four sides. The view draws each copy's
//! ambient light by it; the sun's shadows are the renderer's.

use alloc::vec;
use alloc::vec::Vec;

use super::{Bounds, StaticCell};

/// How far a copy looks for what hides its sky, in metres.
pub const SKY_REACH: f32 = 6.0;

/// The rays a point looks along: cosine-weighted over the upper
/// hemisphere, turned a golden angle apart.
const RAYS: usize = 8;

/// How far outside its own box a point looks from.
const OFF: f32 = 0.02;

/// The side of the grid the occluders are filed in, in metres.
const CELL: f32 = SKY_REACH;

/// An occluder over more grid cells than this a side is tried by every ray.
const WIDE: i32 = 4;

/// The directions every point looks along.
fn rays() -> [[f32; 3]; RAYS] {
    core::array::from_fn(|k| {
        let r = ((k as f32 + 0.5) / RAYS as f32).sqrt();
        let phi = k as f32 * 2.399_963;
        [r * phi.cos(), (1.0 - r * r).sqrt(), r * phi.sin()]
    })
}

/// Where along the ray from `from` along `dir` it enters `b`, within
/// `far`; `None` past it.
fn enters(b: &Bounds, from: [f32; 3], dir: [f32; 3], far: f32) -> Option<f32> {
    let (mut lo, mut hi) = (0.0f32, far);
    for k in 0..3 {
        if dir[k].abs() < 1e-9 {
            if from[k] < b.min[k] || from[k] > b.max[k] {
                return None;
            }
            continue;
        }
        let inv = 1.0 / dir[k];
        let (a, c) = ((b.min[k] - from[k]) * inv, (b.max[k] - from[k]) * inv);
        lo = lo.max(a.min(c));
        hi = hi.min(a.max(c));
        if lo > hi {
            return None;
        }
    }
    Some(lo)
}

/// The occluders filed by the grid cell their plan's middle is in, each
/// once; those wider than [`WIDE`] cells apart.
struct Grid {
    origin: [f32; 2],
    columns: i32,
    rows: i32,
    cells: Vec<Vec<u32>>,
    wide: Vec<u32>,
    /// The most a filed occluder's plan reaches past its middle.
    spread: f32,
}

impl Grid {
    fn new(boxes: &[Bounds]) -> Grid {
        let (mut lo, mut hi) = ([f32::INFINITY; 2], [f32::NEG_INFINITY; 2]);
        for b in boxes {
            lo = [lo[0].min(b.min[0]), lo[1].min(b.min[2])];
            hi = [hi[0].max(b.max[0]), hi[1].max(b.max[2])];
        }
        if boxes.is_empty() {
            (lo, hi) = ([0.0; 2], [0.0; 2]);
        }
        let columns = (((hi[0] - lo[0]) / CELL).floor() as i32 + 1).clamp(1, 4096);
        let rows = (((hi[1] - lo[1]) / CELL).floor() as i32 + 1).clamp(1, 4096);
        let mut grid = Grid {
            origin: lo,
            columns,
            rows,
            cells: vec![Vec::new(); (columns * rows) as usize],
            wide: Vec::new(),
            spread: 0.0,
        };
        for (k, b) in boxes.iter().enumerate() {
            let half = [(b.max[0] - b.min[0]) * 0.5, (b.max[2] - b.min[2]) * 0.5];
            if half[0].max(half[1]) * 2.0 >= WIDE as f32 * CELL {
                grid.wide.push(k as u32);
                continue;
            }
            grid.spread = grid.spread.max(half[0]).max(half[1]);
            let [i, j] = grid.cell(b.min[0] + half[0], b.min[2] + half[1]);
            grid.cells[(j * columns + i) as usize].push(k as u32);
        }
        grid
    }

    fn cell(&self, x: f32, z: f32) -> [i32; 2] {
        [
            (((x - self.origin[0]) / CELL).floor() as i32).clamp(0, self.columns - 1),
            (((z - self.origin[1]) / CELL).floor() as i32).clamp(0, self.rows - 1),
        ]
    }

    /// Into `out`, once each, the occluders that may lie within `reach`
    /// of `b`'s plan and `keep` keeps.
    fn near(&self, b: &Bounds, reach: f32, keep: impl Fn(u32) -> bool, out: &mut Vec<u32>) {
        out.clear();
        let r = reach + self.spread;
        let [i0, j0] = self.cell(b.min[0] - r, b.min[2] - r);
        let [i1, j1] = self.cell(b.max[0] + r, b.max[2] + r);
        for j in j0..=j1 {
            for i in i0..=i1 {
                let cell = &self.cells[(j * self.columns + i) as usize];
                out.extend(cell.iter().copied().filter(|&k| keep(k)));
            }
        }
        out.extend(self.wide.iter().copied().filter(|&k| keep(k)));
    }
}

/// What a cell's scattered copies are baked against: every box and copy
/// filed by where it stands, and its terrain. Each copy's sky is its own
/// ([`of`](Self::of)), so they may be baked in parts on as many threads.
pub struct ScatterSky<'a> {
    cell: &'a StaticCell,
    boxes: Vec<Bounds>,
    /// Where each batch's copies start among `boxes`.
    starts: Vec<usize>,
    grid: Grid,
    rays: [[f32; 3]; RAYS],
    /// How far across a ray goes for each metre it rises, at its flattest.
    slope: f32,
    /// The step a ray is walked over the terrain by.
    step: f32,
}

impl<'a> ScatterSky<'a> {
    pub fn new(cell: &'a StaticCell) -> ScatterSky<'a> {
        let mut boxes: Vec<Bounds> = cell.boxes.iter().map(|b| b.bounds()).collect();
        let mut starts = Vec::with_capacity(cell.scatter.len());
        for batch in &cell.scatter {
            starts.push(boxes.len());
            boxes.extend(batch.items.iter().map(|i| batch.item_bounds(i)));
        }
        let grid = Grid::new(&boxes);
        let rays = rays();
        let slope = rays
            .iter()
            .map(|r| (r[0] * r[0] + r[2] * r[2]).sqrt() / r[1])
            .fold(0.0f32, f32::max);
        let step = cell
            .terrain
            .iter()
            .map(|t| t.spacing)
            .fold(f32::INFINITY, f32::min)
            .clamp(0.25, 1.0);
        ScatterSky {
            cell,
            boxes,
            starts,
            grid,
            rays,
            slope,
            step,
        }
    }

    /// How much of the sky copy `item` of batch `batch` sees, in `0..=1`:
    /// the share of rays from the middle of its top and of each of its
    /// sides, looking up and away from it, that reach [`SKY_REACH`] past
    /// every box, every other copy (as its box) and the terrain.
    pub fn of(&self, batch: usize, item: usize) -> f32 {
        let boxes = &self.boxes;
        let own = self.starts[batch] + item;
        let b = boxes[own];
        let c = [
            (b.min[0] + b.max[0]) * 0.5,
            (b.min[1] + b.max[1]) * 0.5,
            (b.min[2] + b.max[2]) * 0.5,
        ];
        // Every ray rises from no lower than the sides' middles: a box
        // hides one only within as far across as the ray goes before it is
        // over the box's top.
        let hides = |k: u32| {
            let o = &boxes[k as usize];
            let rise = o.max[1] - c[1];
            let gap = |a: usize| (o.min[a] - b.max[a]).max(b.min[a] - o.max[a]).max(0.0);
            let across = gap(0).hypot(gap(2));
            k as usize != own && rise > 0.0 && across <= (rise * self.slope).min(SKY_REACH)
        };
        let mut near = Vec::new();
        self.grid.near(&b, SKY_REACH, hides, &mut near);
        // The top's middle, and each side's, looking out from it.
        let points: [([f32; 3], [f32; 2]); 5] = [
            ([c[0], b.max[1] + OFF, c[2]], [0.0, 0.0]),
            ([b.max[0] + OFF, c[1], c[2]], [1.0, 0.0]),
            ([b.min[0] - OFF, c[1], c[2]], [-1.0, 0.0]),
            ([c[0], c[1], b.max[2] + OFF], [0.0, 1.0]),
            ([c[0], c[1], b.min[2] - OFF], [0.0, -1.0]),
        ];
        let ground = |x: f32, z: f32| self.cell.terrain.iter().find_map(|t| t.height_at(x, z));
        let under = |from: [f32; 3], dir: [f32; 3]| {
            let mut t = self.step;
            while t <= SKY_REACH {
                let p = [
                    from[0] + dir[0] * t,
                    from[1] + dir[1] * t,
                    from[2] + dir[2] * t,
                ];
                if ground(p[0], p[2]).is_some_and(|g| g > p[1]) {
                    return true;
                }
                t += self.step;
            }
            false
        };
        let mut facing = Vec::with_capacity(near.len());
        let mut open = 0u32;
        for (from, out_of) in points {
            // Only what rises over the point and lies on its side.
            facing.clear();
            facing.extend(near.iter().copied().filter(|&k| {
                let o = &boxes[k as usize];
                o.max[1] > from[1]
                    && (out_of[0] <= 0.0 || o.max[0] > from[0])
                    && (out_of[0] >= 0.0 || o.min[0] < from[0])
                    && (out_of[1] <= 0.0 || o.max[2] > from[2])
                    && (out_of[1] >= 0.0 || o.min[2] < from[2])
            }));
            for r in &self.rays {
                let mut dir = *r;
                // Away from its side: the plan's part across it mirrored
                // where it points back in.
                let back = dir[0] * out_of[0] + dir[2] * out_of[1];
                if back < 0.0 {
                    dir[0] -= 2.0 * back * out_of[0];
                    dir[2] -= 2.0 * back * out_of[1];
                }
                let hidden = facing
                    .iter()
                    .any(|&k| enters(&boxes[k as usize], from, dir, SKY_REACH).is_some())
                    || (!self.cell.terrain.is_empty() && under(from, dir));
                open += u32::from(!hidden);
            }
        }
        open as f32 / (points.len() * RAYS) as f32
    }
}

impl StaticCell {
    /// How much of the sky each scattered copy sees ([`ScatterSky::of`]),
    /// by batch and copy.
    pub fn scatter_sky(&self) -> Vec<Vec<f32>> {
        let sky = ScatterSky::new(self);
        self.scatter
            .iter()
            .enumerate()
            .map(|(b, batch)| (0..batch.items.len()).map(|i| sky.of(b, i)).collect())
            .collect()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::kit::Model;
    use crate::level::{ScatterBatch, ScatterItem, StaticBox};

    fn cell(items: Vec<ScatterItem>, boxes: Vec<StaticBox>) -> StaticCell {
        StaticCell {
            boxes,
            batches: Vec::new(),
            scatter: vec![ScatterBatch {
                model: Model::Rock,
                half: [0.5, 0.5, 0.5],
                reach: 100.0,
                items,
            }],
            terrain: Vec::new(),
            tiles: Vec::new(),
        }
    }

    fn at(x: f32, z: f32) -> ScatterItem {
        ScatterItem {
            at: [x, 0.5, z],
            yaw: 0.0,
            scale: 1.0,
        }
    }

    #[test]
    fn a_lone_copy_sees_all_its_sky_and_one_among_many_less() {
        let lone = cell(vec![at(0.0, 0.0)], Vec::new()).scatter_sky();
        assert_eq!(lone, [[1.0]]);
        // Four about one: the middle, hemmed in on every side, sees less
        // than they do.
        let mut items = vec![at(0.0, 0.0)];
        for k in 0..4 {
            let a = k as f32 * core::f32::consts::FRAC_PI_2;
            items.push(at(1.6 * a.cos(), 1.6 * a.sin()));
        }
        let sky = &cell(items, Vec::new()).scatter_sky()[0];
        assert!(sky[0] < 0.9, "{sky:?}");
        assert!(sky[1..].iter().all(|s| *s > sky[0]), "{sky:?}");
        // Under a roof, its sides alone see out: low.
        let roof = StaticBox {
            at: [0.0, 1.6, 0.0],
            half: [3.0, 0.1, 3.0],
            one_way: false,
            decor: false,
        };
        let under = cell(vec![at(0.0, 0.0)], vec![roof]).scatter_sky();
        assert!(under[0][0] < 0.35, "{under:?}");
    }
}

#[cfg(test)]
mod cost {
    extern crate std;

    use super::*;
    use crate::kit::Model;
    use crate::level::{ScatterBatch, ScatterItem};

    /// How long a cell's scatter takes to bake: 2 000 rocks and 500 trees
    /// strewn over 64 m. Run by hand, in release.
    #[test]
    #[ignore]
    fn how_long_a_cells_scatter_takes() {
        let mut seed = 7u32;
        let mut next = || {
            seed = seed.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
            (seed >> 8) as f32 / (1u32 << 24) as f32
        };
        let mut strew = |n: usize, half: [f32; 3]| {
            let items = (0..n)
                .map(|_| ScatterItem {
                    at: [next() * 64.0, half[1], next() * 64.0],
                    yaw: next() * core::f32::consts::TAU,
                    scale: 0.8 + 0.4 * next(),
                })
                .collect();
            (half, items)
        };
        let (rock, rocks) = strew(2000, [0.5, 0.4, 0.5]);
        let (tree, trees) = strew(500, [1.5, 4.0, 1.5]);
        let cell = StaticCell {
            scatter: vec![
                ScatterBatch {
                    model: Model::Rock,
                    half: rock,
                    reach: 100.0,
                    items: rocks,
                },
                ScatterBatch {
                    model: Model::Tree,
                    half: tree,
                    reach: 200.0,
                    items: trees,
                },
            ],
            ..StaticCell::default()
        };
        let mut best = f64::MAX;
        for _ in 0..5 {
            let t = std::time::Instant::now();
            let sky = cell.scatter_sky();
            best = best.min(t.elapsed().as_secs_f64());
            assert_eq!(sky[0].len() + sky[1].len(), 2500);
        }
        std::println!("2500 copies baked in {:.2} ms", best * 1e3);
    }
}
