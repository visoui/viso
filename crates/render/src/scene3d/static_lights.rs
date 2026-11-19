//! Lights that never move, indexed once: a grid across their plan, each
//! cell the lights whose positions fall in it, with the box of those
//! positions, the box their reach fills and the most light any of them
//! gives. A fill visits the cells its frustum sees nearest first and stops
//! once no light of the next cell could outshine the brightest
//! [`MAX_LIGHTS`] it has, so it picks the very lights it would from all of
//! them, at the cost of the cells about the view rather than of every
//! light.

use super::{Frustum, Light, MAX_LIGHTS, Vec3};

/// Lights that never move ([`SceneFrame::push_static_lights`]), indexed
/// for the fills that pick among them.
///
/// [`SceneFrame::push_static_lights`]: super::SceneFrame::push_static_lights
#[derive(Debug, Clone, PartialEq)]
pub struct StaticLights {
    /// By cell, each cell's in the order they were given.
    lights: Vec<Light>,
    cells: Vec<Cell>,
    /// The most any of its lights gives.
    power: f32,
}

/// A frame's hold on static lights: compared by identity, not content.
#[derive(Debug, Clone)]
pub(crate) struct StaticLightsRef(pub(crate) std::sync::Arc<StaticLights>);

impl PartialEq for StaticLightsRef {
    fn eq(&self, other: &StaticLightsRef) -> bool {
        std::sync::Arc::ptr_eq(&self.0, &other.0)
    }
}

/// A cell of the grid: its lights, `lights[first..first + count]`; the box
/// of their positions and of their reach; and the most any of them gives,
/// its intensity times its brightest channel.
#[derive(Debug, Clone, Copy, PartialEq)]
struct Cell {
    first: u32,
    count: u32,
    at: ([f32; 3], [f32; 3]),
    reach: ([f32; 3], [f32; 3]),
    power: f32,
}

/// About how many lights a cell holds.
const PER_CELL: usize = 4;

/// The most cells along a side of the grid.
const MOST_CELLS: usize = 256;

impl StaticLights {
    /// `lights` indexed; those of no intensity or range dropped.
    pub fn new(lights: Vec<Light>) -> StaticLights {
        let lights: Vec<Light> = lights
            .into_iter()
            .filter(|l| l.intensity > 0.0 && l.range > 0.0)
            .collect();
        if lights.is_empty() {
            return StaticLights {
                lights,
                cells: Vec::new(),
                power: 0.0,
            };
        }
        let (mut lo, mut hi) = ([f32::MAX; 2], [f32::MIN; 2]);
        for l in &lights {
            let p = l.position;
            lo = [lo[0].min(p.x), lo[1].min(p.z)];
            hi = [hi[0].max(p.x), hi[1].max(p.z)];
        }
        let extent = (hi[0] - lo[0]).max(hi[1] - lo[1]).max(1e-3);
        let side = ((lights.len() / PER_CELL) as f32)
            .sqrt()
            .ceil()
            .clamp(1.0, MOST_CELLS as f32) as usize;
        let size = extent / side as f32;
        let cell_of = |l: &Light| {
            let at = |v: f32, o: f32| (((v - o) / size) as usize).min(side - 1);
            at(l.position.z, lo[1]) * side + at(l.position.x, lo[0])
        };
        // Counted, then placed: the lights by cell.
        let mut counts = vec![0u32; side * side];
        for l in &lights {
            counts[cell_of(l)] += 1;
        }
        let mut starts = Vec::with_capacity(counts.len());
        let mut next = 0u32;
        for &c in &counts {
            starts.push(next);
            next += c;
        }
        let mut placed = vec![lights[0]; lights.len()];
        let mut fill = starts.clone();
        for l in &lights {
            let k = cell_of(l);
            placed[fill[k] as usize] = *l;
            fill[k] += 1;
        }
        let cells: Vec<Cell> = counts
            .iter()
            .zip(&starts)
            .filter(|&(&count, _)| count > 0)
            .map(|(&count, &first)| {
                let mut cell = Cell {
                    first,
                    count,
                    at: ([f32::MAX; 3], [f32::MIN; 3]),
                    reach: ([f32::MAX; 3], [f32::MIN; 3]),
                    power: 0.0,
                };
                for l in &placed[first as usize..(first + count) as usize] {
                    let p = l.position.to_array();
                    let (c, r) = l.bounds();
                    let c = c.to_array();
                    for k in 0..3 {
                        cell.at.0[k] = cell.at.0[k].min(p[k]);
                        cell.at.1[k] = cell.at.1[k].max(p[k]);
                        cell.reach.0[k] = cell.reach.0[k].min(c[k] - r);
                        cell.reach.1[k] = cell.reach.1[k].max(c[k] + r);
                    }
                    cell.power = cell.power.max(power(l));
                }
                cell
            })
            .collect();
        StaticLights {
            lights: placed,
            power: cells.iter().fold(0.0, |m, c| m.max(c.power)),
            cells,
        }
    }

    /// Its lights, by cell.
    pub fn lights(&self) -> &[Light] {
        &self.lights
    }

    pub fn len(&self) -> usize {
        self.lights.len()
    }

    pub fn is_empty(&self) -> bool {
        self.lights.is_empty()
    }

    /// Into `out`, of its lights whose reach `frustum` sees, every one that
    /// may be among the [`MAX_LIGHTS`] that light the most at `eye`
    /// ([`SceneFrame::pick_lights`](super::SceneFrame::pick_lights)'s
    /// order), and a few that will not; `order` its scratch.
    pub(crate) fn pick(
        &self,
        frustum: &Frustum,
        eye: Vec3,
        out: &mut Vec<Light>,
        order: &mut Vec<(f32, u32)>,
    ) {
        let e = eye.to_array();
        order.clear();
        for (k, c) in self.cells.iter().enumerate() {
            let centre: [f32; 3] = core::array::from_fn(|i| (c.reach.0[i] + c.reach.1[i]) * 0.5);
            let half: [f32; 3] = core::array::from_fn(|i| (c.reach.1[i] - c.reach.0[i]) * 0.5);
            if frustum.sees(centre, half) {
                let d: [f32; 3] =
                    core::array::from_fn(|i| (c.at.0[i] - e[i]).max(e[i] - c.at.1[i]).max(0.0));
                order.push(((d[0] * d[0] + d[1] * d[1] + d[2] * d[2]).sqrt(), k as u32));
            }
        }
        order.sort_unstable_by(|a, b| a.0.total_cmp(&b.0));
        // The weights of the brightest `MAX_LIGHTS` taken, the least on top.
        let mut kept: std::collections::BinaryHeap<core::cmp::Reverse<Weight>> =
            std::collections::BinaryHeap::with_capacity(MAX_LIGHTS + 1);
        for &(nearest, k) in order.iter() {
            let c = &self.cells[k as usize];
            // The most any of its lights, and of any farther cell's, could
            // weigh at the eye: past the least kept, it is passed over, and
            // so is every cell after.
            let least = kept
                .peek()
                .filter(|_| kept.len() == MAX_LIGHTS)
                .map_or(0.0, |w| w.0.0);
            let near = nearest.max(1e-3).powi(2);
            if self.power / near < least {
                break;
            }
            if c.power / near < least {
                continue;
            }
            for l in &self.lights[c.first as usize..(c.first + c.count) as usize] {
                let (centre, r) = l.bounds();
                if !frustum.sees(centre.to_array(), [r; 3]) {
                    continue;
                }
                out.push(*l);
                kept.push(core::cmp::Reverse(Weight(l.weight(eye))));
                if kept.len() > MAX_LIGHTS {
                    kept.pop();
                }
            }
        }
    }
}

/// The most a light gives at a unit's distance.
fn power(l: &Light) -> f32 {
    l.intensity * l.color.iter().fold(0.0f32, |m, &c| m.max(c))
}

/// A light's weight, ordered.
#[derive(Debug, Clone, Copy, PartialEq)]
struct Weight(f32);

impl Eq for Weight {}

impl PartialOrd for Weight {
    fn partial_cmp(&self, other: &Weight) -> Option<core::cmp::Ordering> {
        Some(self.cmp(other))
    }
}

impl Ord for Weight {
    fn cmp(&self, other: &Weight) -> core::cmp::Ordering {
        self.0.total_cmp(&other.0)
    }
}

#[cfg(test)]
mod tests;
