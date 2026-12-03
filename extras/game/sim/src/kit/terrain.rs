//! Terrain: a ground block and, for hills, terraced layers of blocks over a
//! seeded value-noise heightfield.
//!
//! The field is sampled at cell centres, normalized to its own extents so
//! `height` is the literal peak-to-floor relief, pushed toward its floor so
//! plains sit between the hills, flattened to a plaza around the origin
//! where a game puts its player, and quantized to terraces of `step`. Each
//! terrace level becomes the fewest rectangles that cover it, so a hill of
//! three levels is three stacked plates, not one block per cell. Every
//! operation is IEEE arithmetic or an integer hash, so a seed builds the
//! same terrain on every target.

use alloc::format;
use alloc::rc::Rc;
use alloc::vec;
use alloc::vec::Vec;

use core::cell::RefCell;

use super::Model;
use crate::level::{GROUND_LAYERS, HeightTile};
use crate::world::{BodyKind, Bundle};
#[cfg(not(feature = "std"))]
use viso_behavior::FloatMath as _;
use viso_behavior::Value;
use viso_behavior::native::{NativeError, NativeValue, SchemaTy, Vec3};

/// The most cells a side of a terrain has.
const MAX_CELLS: u32 = 256;
/// The thickness of the ground block, below `y = 0`.
const GROUND: f32 = 1.0;
/// Octaves of noise summed; each adds detail at half the size.
const OCTAVES: u32 = 4;

/// A height tile and the static cell it is in.
pub type CellTile = ((i32, i32), HeightTile);

/// A stroke of the editor's sculpting brush over a scene's terrain: the
/// ground within `radius` metres of `at` (`x` and `z`) raised by up to
/// `height` metres (lowered, below zero), fully at the centre and easing
/// to nothing at the rim.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Sculpt {
    pub at: [f32; 2],
    pub radius: f32,
    pub height: f32,
}

impl Sculpt {
    /// The stroke, or why it is not one: a centre and height that are not
    /// finite, or a radius that is not finite and positive.
    ///
    /// # Errors
    ///
    /// As above.
    pub fn new(at: [f32; 2], radius: f32, height: f32) -> Result<Sculpt, NativeError> {
        if !(at[0].is_finite() && at[1].is_finite() && height.is_finite())
            || !(radius.is_finite() && radius > 0.0)
        {
            return Err(NativeError::new(
                "`sculpt` takes a finite place and height and a radius of more than 0 m",
            ));
        }
        Ok(Sculpt { at, radius, height })
    }

    /// What it adds to the ground at `(x, z)`.
    pub fn lift(&self, x: f32, z: f32) -> f32 {
        let (dx, dz) = (x - self.at[0], z - self.at[1]);
        let r = (dx * dx + dz * dz).sqrt() / self.radius;
        if r >= 1.0 {
            0.0
        } else {
            self.height * smooth(1.0 - r)
        }
    }
}

/// A terrain to build: a square of `size` metres centred on the origin, its
/// ground at `y = 0`.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Terrain {
    size: f32,
    height: f32,
    cell: f32,
    step: f32,
    feature: f32,
    seed: u64,
    /// The unit direction toward a fixed sun its ground is baked lit by.
    sun: Option<[f32; 3]>,
}

impl Terrain {
    /// The full path of its native value type.
    pub const PATH: &'static str = "viso::game::kit::Terrain";

    /// Flat ground `size` metres across.
    pub fn flat(size: f32) -> Terrain {
        Terrain {
            size,
            height: 0.0,
            cell: 2.0,
            step: 0.5,
            feature: 24.0,
            seed: 0,
            sun: None,
        }
    }

    /// Ground `size` metres across with hills up to `height` metres.
    pub fn hills(size: f32, height: f32) -> Terrain {
        Terrain {
            height,
            ..Terrain::flat(size)
        }
    }

    /// Built from the noise of `seed`.
    pub fn seed(self, seed: u64) -> Terrain {
        Terrain { seed, ..self }
    }

    /// Sampled every `cell` metres.
    pub fn cell(self, cell: f32) -> Terrain {
        Terrain { cell, ..self }
    }

    /// Terraced in steps of `step` metres.
    pub fn step(self, step: f32) -> Terrain {
        Terrain { step, ..self }
    }

    /// With hills about `feature` metres apart.
    pub fn feature(self, feature: f32) -> Terrain {
        Terrain { feature, ..self }
    }

    /// Its ground baked lit by a sun that stays `toward` (the direction to
    /// it, from above the horizon): each tile keeps a lightmap of where the
    /// field's rises shade it, and what stands on it shades it too. The
    /// game keeps its atmosphere's sun the same. A direction below the
    /// horizon or of no length bakes none.
    pub fn sun(self, toward: [f32; 3]) -> Terrain {
        let len = (toward[0] * toward[0] + toward[1] * toward[1] + toward[2] * toward[2]).sqrt();
        let sun = (len > 1e-6 && toward[1] > 0.0).then(|| toward.map(|v| v / len));
        Terrain { sun, ..self }
    }

    /// The way toward its fixed sun, normalized; `None` without one.
    pub fn fixed_sun(&self) -> Option<[f32; 3]> {
        self.sun
    }

    /// The blocks that build it: the ground, then each terrace level's
    /// rectangles, row by row.
    ///
    /// # Errors
    ///
    /// A size, height, cell, step or feature size that is not finite and
    /// positive (a height may be zero).
    pub fn blocks(&self) -> Result<Vec<Bundle>, NativeError> {
        self.check()?;
        let block = |at: [f32; 3], size: [f32; 3]| {
            Bundle::new(BodyKind::Block, Vec3::new(size[0], size[1], size[2]))
                .at(Vec3::from_array(at))
                .model(Model::Ground)
        };
        let mut blocks = vec![block(
            [0.0, -GROUND * 0.5, 0.0],
            [self.size, GROUND, self.size],
        )];
        let top = (self.height / self.step) as u32;
        if top == 0 {
            return Ok(blocks);
        }
        let (n, cell) = self.grid();
        let levels = self.levels(n, cell, top);
        let origin = -self.size * 0.5;
        let mut used = vec![false; n * n];
        for level in 1..=top as u8 {
            used.fill(false);
            let open =
                |used: &[bool], i: usize, j: usize| levels[j * n + i] >= level && !used[j * n + i];
            for j in 0..n {
                for i in 0..n {
                    if !open(&used, i, j) {
                        continue;
                    }
                    let mut w = 1;
                    while i + w < n && open(&used, i + w, j) {
                        w += 1;
                    }
                    let mut d = 1;
                    while j + d < n && (i..i + w).all(|k| open(&used, k, j + d)) {
                        d += 1;
                    }
                    for row in j..j + d {
                        used[row * n + i..row * n + i + w].fill(true);
                    }
                    let (w, d) = (w as f32 * cell, d as f32 * cell);
                    let at = [
                        origin + i as f32 * cell + w * 0.5,
                        self.centre(level),
                        origin + j as f32 * cell + d * 0.5,
                    ];
                    blocks.push(block(at, [w, self.step, d]));
                }
            }
        }
        Ok(blocks)
    }

    /// The height of its top at `(x, z)`: the top of the terrace there, or
    /// the ground's `0` between the hills and off the terrain. It builds the
    /// whole heightfield, so a game reads it while placing things, not every
    /// tick.
    ///
    /// # Errors
    ///
    /// As [`blocks`](Self::blocks).
    pub fn height_at(&self, x: f32, z: f32) -> Result<f32, NativeError> {
        self.check()?;
        let top = (self.height / self.step) as u32;
        if top == 0 {
            return Ok(0.0);
        }
        let (n, cell) = self.grid();
        let origin = -self.size * 0.5;
        let (i, j) = (((x - origin) / cell).floor(), ((z - origin) / cell).floor());
        let inside = |k: f32| k >= 0.0 && k < n as f32;
        if !(inside(i) && inside(j)) {
            return Ok(0.0);
        }
        let level = self.levels(n, cell, top)[j as usize * n + i as usize];
        Ok(if level == 0 {
            0.0
        } else {
            self.centre(level) + self.step * 0.5
        })
    }

    /// Its smooth surface, as a scene's `terrain` bakes it: the heights at
    /// the corners of its `n × n` cells, `n + 1` a side row by row from its
    /// low corner, normalized and shaped as the terraces are but not cut
    /// into steps; and the samples' spacing.
    ///
    /// # Errors
    ///
    /// As [`blocks`](Self::blocks).
    pub fn field(&self) -> Result<(Vec<f32>, u32, f32), NativeError> {
        self.field_with(&[])
    }

    /// Its smooth surface ([`field`](Self::field)) with the strokes
    /// `sculpts` applied in order.
    ///
    /// # Errors
    ///
    /// As [`blocks`](Self::blocks).
    pub fn field_with(&self, sculpts: &[Sculpt]) -> Result<(Vec<f32>, u32, f32), NativeError> {
        self.check()?;
        let (n, cell) = self.grid();
        let side = n + 1;
        let origin = -self.size * 0.5;
        let frequency = 1.0 / self.feature;
        let at = |k: usize| origin + k as f32 * cell;
        let mut raw = Vec::with_capacity(side * side);
        for j in 0..side {
            for i in 0..side {
                raw.push(fbm(self.seed, at(i) * frequency, at(j) * frequency));
            }
        }
        let (low, high) = raw
            .iter()
            .fold((f32::MAX, f32::MIN), |(lo, hi), &v| (lo.min(v), hi.max(v)));
        let span = high - low;
        let (inner, outer) = (self.size * 0.12, self.size * 0.25);
        for j in 0..side {
            for i in 0..side {
                let h = if span > 0.0 {
                    (raw[j * side + i] - low) / span
                } else {
                    0.0
                };
                let (x, z) = (at(i), at(j));
                let r = (x * x + z * z).sqrt();
                let plaza = smooth(((r - inner) / (outer - inner)).clamp(0.0, 1.0));
                let lift: f32 = sculpts.iter().map(|s| s.lift(x, z)).sum();
                raw[j * side + i] = h * h * plaza * self.height + lift;
            }
        }
        Ok((raw, side as u32, cell))
    }

    /// The height of its smooth surface at `(x, z)`, as [`field`](Self::field)
    /// gives it between its samples; `0` off the terrain. The first read of
    /// a terrain builds its whole field, which later reads share.
    ///
    /// # Errors
    ///
    /// As [`blocks`](Self::blocks).
    pub fn smooth_at(&self, x: f32, z: f32) -> Result<f32, NativeError> {
        Ok(self.heights()?.height_at(x, z).unwrap_or(0.0))
    }

    /// Its smooth surface's heights as one tile, unpainted and unlit, to
    /// read heights from. The last few built on this thread are kept, so a
    /// game placing things reads many heights for one build.
    ///
    /// # Errors
    ///
    /// As [`blocks`](Self::blocks).
    pub(crate) fn heights(&self) -> Result<Rc<HeightTile>, NativeError> {
        /// The terrains last read, newest last.
        const KEPT: usize = 4;
        std::thread_local! {
            static RECENT: RefCell<Vec<(Terrain, Rc<HeightTile>)>> =
                const { RefCell::new(Vec::new()) };
        }
        // The sun lights the ground; it moves none of it.
        let key = Terrain { sun: None, ..*self };
        let kept = RECENT.with_borrow(|recent| {
            recent
                .iter()
                .find(|(t, _)| *t == key)
                .map(|(_, tile)| Rc::clone(tile))
        });
        if let Some(tile) = kept {
            return Ok(tile);
        }
        let (heights, side, spacing) = self.field()?;
        let o = -self.size * 0.5;
        let tile = Rc::new(HeightTile {
            origin: [o, o],
            spacing,
            columns: side,
            rows: side,
            heights,
            splat: Vec::new(),
            normals: Vec::new(),
            occlusion: Vec::new(),
            layers: GROUND_LAYERS,
            sun: None,
        });
        RECENT.with_borrow_mut(|recent| {
            if recent.len() == KEPT {
                recent.remove(0);
            }
            recent.push((key, Rc::clone(&tile)));
        });
        Ok(tile)
    }

    /// Its smooth surface ([`field`](Self::field)) as one tile, to read
    /// many heights from.
    ///
    /// # Errors
    ///
    /// As [`blocks`](Self::blocks).
    pub fn surface(&self) -> Result<HeightTile, NativeError> {
        let (heights, side, spacing) = self.field()?;
        let o = -self.size * 0.5;
        Ok(HeightTile::of_field_lit(
            &heights,
            side,
            spacing,
            [o, o],
            0..side,
            0..side,
            self.height,
            self.sun,
        ))
    }

    /// The tiles of its smooth surface ([`field`](Self::field)) in the
    /// static cells of `cell_size` it covers, by cell; one tile of all of it
    /// without cells. Neighbouring tiles share their edge samples.
    ///
    /// # Errors
    ///
    /// As [`blocks`](Self::blocks).
    pub fn tiles(&self, cell_size: Option<f32>) -> Result<Vec<CellTile>, NativeError> {
        self.tiles_with(cell_size, &[])
    }

    /// Its [`tiles`](Self::tiles) with the strokes `sculpts` applied
    /// ([`field_with`](Self::field_with)), painted against the highest
    /// ground they leave.
    ///
    /// # Errors
    ///
    /// As [`blocks`](Self::blocks).
    pub fn tiles_with(
        &self,
        cell_size: Option<f32>,
        sculpts: &[Sculpt],
    ) -> Result<Vec<CellTile>, NativeError> {
        let (heights, side, spacing) = self.field_with(sculpts)?;
        let o = -self.size * 0.5;
        let relief = if sculpts.is_empty() {
            self.height
        } else {
            heights.iter().copied().fold(self.height, f32::max)
        };
        let tile = |cols, rows| {
            HeightTile::of_field_lit(
                &heights,
                side,
                spacing,
                [o, o],
                cols,
                rows,
                relief,
                self.sun,
            )
        };
        let Some(size) = cell_size else {
            return Ok(vec![((0, 0), tile(0..side, 0..side))]);
        };
        // The samples from the one at or before a cell's low edge to the one
        // at or past its high edge: neighbours overlap by their shared edge.
        let span = |c: i32| {
            let lo = ((c as f32 * size - o) / spacing).floor().max(0.0) as u32;
            let hi = (((c + 1) as f32 * size - o) / spacing).ceil() as u32;
            lo.min(side - 1)..hi.min(side - 1) + 1
        };
        let first = (o / size).floor() as i32;
        let last = ((-o) / size).ceil() as i32;
        let mut out = Vec::new();
        for cz in first..last {
            for cx in first..last {
                let (cols, rows) = (span(cx), span(cz));
                if cols.len() >= 2 && rows.len() >= 2 {
                    out.push(((cx, cz), tile(cols, rows)));
                }
            }
        }
        Ok(out)
    }

    /// The cells a side and their width.
    fn grid(&self) -> (usize, f32) {
        let n = ((self.size / self.cell).ceil() as u32).clamp(1, MAX_CELLS) as usize;
        (n, self.size / n as f32)
    }

    /// The height of the centre of a terrace `level`'s blocks.
    fn centre(&self, level: u8) -> f32 {
        (f32::from(level) - 0.5) * self.step
    }

    /// Whether its sizes are finite and positive (its height may be zero).
    fn check(&self) -> Result<(), NativeError> {
        let positive = |name: &str, v: f32| {
            if v.is_finite() && v > 0.0 {
                Ok(())
            } else {
                Err(NativeError::new(format!(
                    "a terrain's {name} is finite and positive, not {v}"
                )))
            }
        };
        positive("size", self.size)?;
        positive("cell", self.cell)?;
        positive("step", self.step)?;
        positive("feature size", self.feature)?;
        if !(self.height.is_finite() && self.height >= 0.0) {
            return Err(NativeError::new(format!(
                "a terrain's height is finite and not negative, not {}",
                self.height
            )));
        }
        Ok(())
    }

    /// The terrace level of each of the `n × n` cells of width `cell`, row
    /// by row, at most `top`.
    fn levels(&self, n: usize, cell: f32, top: u32) -> Vec<u8> {
        let origin = -self.size * 0.5;
        let frequency = 1.0 / self.feature;
        let centre = |k: usize| origin + (k as f32 + 0.5) * cell;
        let mut raw = Vec::with_capacity(n * n);
        for j in 0..n {
            for i in 0..n {
                raw.push(fbm(self.seed, centre(i) * frequency, centre(j) * frequency));
            }
        }
        let (low, high) = raw
            .iter()
            .fold((f32::MAX, f32::MIN), |(lo, hi), &v| (lo.min(v), hi.max(v)));
        let span = high - low;
        let (inner, outer) = (self.size * 0.12, self.size * 0.25);
        let top = top.min(u32::from(u8::MAX));
        let mut levels = Vec::with_capacity(n * n);
        for j in 0..n {
            for i in 0..n {
                let h = if span > 0.0 {
                    (raw[j * n + i] - low) / span
                } else {
                    0.0
                };
                let (x, z) = (centre(i), centre(j));
                let r = (x * x + z * z).sqrt();
                let plaza = smooth(((r - inner) / (outer - inner)).clamp(0.0, 1.0));
                let height = h * h * plaza * self.height;
                let level = (height / self.step + 0.5) as u32;
                levels.push(level.min(top) as u8);
            }
        }
        levels
    }
}

/// `t²(3 − 2t)`.
fn smooth(t: f32) -> f32 {
    t * t * (3.0 - 2.0 * t)
}

/// A lattice point's value in `[0, 1)`.
fn lattice(seed: u64, x: i64, z: i64) -> f32 {
    let mut h = seed ^ (x as u64).wrapping_mul(0x9e37_79b9_7f4a_7c15);
    h ^= (z as u64).wrapping_mul(0xc2b2_ae3d_27d4_eb4f);
    h = (h ^ (h >> 31)).wrapping_mul(0xbf58_476d_1ce4_e5b9);
    h = (h ^ (h >> 29)).wrapping_mul(0x94d0_49bb_1331_11eb);
    h ^= h >> 32;
    (h >> 40) as f32 / (1u32 << 24) as f32
}

/// Bilinear value noise in `[0, 1)`, smoothly interpolated.
fn noise(seed: u64, x: f32, z: f32) -> f32 {
    let (x0, z0) = (x.floor(), z.floor());
    let (sx, sz) = (smooth(x - x0), smooth(z - z0));
    let (ix, iz) = (x0 as i64, z0 as i64);
    let h00 = lattice(seed, ix, iz);
    let h10 = lattice(seed, ix + 1, iz);
    let h01 = lattice(seed, ix, iz + 1);
    let h11 = lattice(seed, ix + 1, iz + 1);
    h00 + (h10 - h00) * sx + (h01 - h00) * sz + (h00 - h10 - h01 + h11) * sx * sz
}

/// Octaves of noise, each at twice the frequency and half the amplitude.
fn fbm(seed: u64, x: f32, z: f32) -> f32 {
    let (mut total, mut amplitude, mut scale) = (0.0, 1.0, 1.0);
    for octave in 0..OCTAVES {
        let seed = seed ^ u64::from(octave).wrapping_mul(0x9e37_79b9);
        total += noise(seed, x * scale, z * scale) * amplitude;
        amplitude *= 0.5;
        scale *= 2.0;
    }
    total
}

impl NativeValue for Terrain {
    const TY: SchemaTy = SchemaTy::Value(Terrain::PATH);

    fn from_value(value: &Value) -> Option<Terrain> {
        let Value::Agg(agg) = value else {
            return None;
        };
        let [size, height, cell, step, feature, seed, sx, sy, sz] = &agg.fields[..] else {
            return None;
        };
        let f = |v: &Value| v.as_float().map(|v| v as f32);
        let toward = [f(sx)?, f(sy)?, f(sz)?];
        Some(Terrain {
            size: f(size)?,
            height: f(height)?,
            cell: f(cell)?,
            step: f(step)?,
            feature: f(feature)?,
            seed: seed.as_int()? as u64,
            sun: (toward != [0.0; 3]).then_some(toward),
        })
    }

    fn into_value(self) -> Value {
        let f = |v: f32| Value::Float(f64::from(v));
        Value::Agg(viso_behavior::Agg::new(
            0,
            viso_behavior::Fields::from([
                f(self.size),
                f(self.height),
                f(self.cell),
                f(self.step),
                f(self.feature),
                Value::Int(self.seed as i64),
                f(self.sun.map_or(0.0, |s| s[0])),
                f(self.sun.map_or(0.0, |s| s[1])),
                f(self.sun.map_or(0.0, |s| s[2])),
            ]),
        ))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn flat_ground_is_one_block_below_the_origin() {
        let blocks = Terrain::flat(40.0).blocks().expect("blocks");
        assert_eq!(blocks.len(), 1);
    }

    #[test]
    fn hills_rise_around_a_flat_plaza_and_merge_their_cells() {
        let terrain = Terrain::hills(64.0, 4.0).seed(7);
        let blocks = terrain.blocks().expect("blocks");
        assert_eq!(blocks, terrain.blocks().expect("blocks"), "deterministic");
        let n = 32;
        let levels = terrain.levels(n, 2.0, 8);
        assert!(levels.iter().any(|&l| l >= 4), "some hill reaches the top");
        for (k, &level) in levels.iter().enumerate() {
            let (i, j) = (k % n, k / n);
            let (x, z) = (-31.0 + 2.0 * i as f32, -31.0 + 2.0 * j as f32);
            if (x * x + z * z).sqrt() < 64.0 * 0.12 {
                assert_eq!(level, 0, "the plaza is flat at {x}, {z}");
            }
        }
        let cells: usize = levels.iter().map(|&l| usize::from(l)).sum();
        assert!(blocks.len() - 1 < cells / 2, "{} blocks", blocks.len());
        assert_ne!(blocks, terrain.seed(8).blocks().expect("blocks"));
    }

    #[test]
    fn the_height_at_a_point_is_the_top_of_the_block_under_it() {
        let terrain = Terrain::hills(64.0, 4.0).seed(7);
        let blocks = terrain.blocks().expect("blocks");
        let mut highest = 0.0f32;
        for k in 0..64 {
            let (x, z) = (-31.5 + k as f32, 13.25 - 0.5 * k as f32);
            let under = blocks
                .iter()
                .filter_map(|desc| {
                    let Value::Agg(agg) = desc.clone().into_value() else {
                        return None;
                    };
                    // The centre, then the half extents.
                    let f: Vec<f32> = agg.fields[1..7]
                        .iter()
                        .map(|v| v.as_float().unwrap_or_default() as f32)
                        .collect();
                    let within = |p: f32, c: f32, h: f32| (p - c).abs() < h;
                    (within(x, f[0], f[3]) && within(z, f[2], f[5])).then_some(f[1] + f[4])
                })
                .fold(f32::MIN, f32::max);
            let height = terrain.height_at(x, z).expect("a height");
            assert_eq!(height, under, "at {x}, {z}");
            highest = highest.max(height);
        }
        assert!(highest >= 1.0, "the line crosses a hill: {highest}");
        assert_eq!(terrain.height_at(0.0, 0.0), Ok(0.0), "the plaza");
        assert_eq!(terrain.height_at(40.0, 0.0), Ok(0.0), "off the terrain");
        assert_eq!(Terrain::flat(10.0).height_at(1.0, 1.0), Ok(0.0));
        assert!(Terrain::flat(0.0).height_at(0.0, 0.0).is_err());
    }

    #[test]
    fn a_sculpt_raises_the_ground_under_it_and_eases_to_its_rim() {
        let terrain = Terrain::flat(32.0);
        let (flat, side, spacing) = terrain.field().expect("field");
        let raise = Sculpt::new([4.0, -4.0], 3.0, 2.0).expect("stroke");
        let dig = Sculpt::new([4.0, -4.0], 1.0, -0.5).expect("stroke");
        let (raised, ..) = terrain.field_with(&[raise, dig]).expect("field");
        let at = |x: f32, z: f32| {
            let (i, j) = (((x + 16.0) / spacing) as u32, ((z + 16.0) / spacing) as u32);
            (j * side + i) as usize
        };
        assert_eq!(raised[at(4.0, -4.0)], 1.5, "raised, then dug");
        assert!(raised[at(6.0, -4.0)] > 0.0 && raised[at(6.0, -4.0)] < 2.0);
        assert_eq!(raised[at(8.0, -4.0)], 0.0, "past the rim");
        assert_eq!(flat[at(4.0, -4.0)], 0.0);
        let tiles = terrain.tiles_with(Some(16.0), &[raise]).expect("tiles");
        let top = tiles
            .iter()
            .filter_map(|(_, t)| t.height_at(4.0, -4.0))
            .fold(f32::MIN, f32::max);
        assert_eq!(top, 2.0);
        assert!(Sculpt::new([0.0, 0.0], 0.0, 1.0).is_err());
        assert!(Sculpt::new([f32::NAN, 0.0], 1.0, 1.0).is_err());
    }

    /// A smooth height reads the surface a scene's terrain draws, sun or
    /// none, and a second read of the same terrain builds nothing again.
    #[test]
    fn the_smooth_height_is_the_surface_and_is_built_once() {
        let terrain = Terrain::hills(64.0, 6.0).seed(3).sun([-0.6, 0.35, 0.7]);
        let surface = terrain.surface().expect("a surface");
        for k in 0..32 {
            let (x, z) = (-30.0 + 1.9 * k as f32, 20.0 - 1.3 * k as f32);
            let want = surface.height_at(x, z).unwrap_or(0.0);
            assert_eq!(terrain.smooth_at(x, z), Ok(want), "at {x}, {z}");
        }
        let first = terrain.heights().expect("heights");
        let unlit = Terrain {
            sun: None,
            ..terrain
        };
        assert!(Rc::ptr_eq(&first, &unlit.heights().expect("heights")));
        assert!(!Rc::ptr_eq(
            &first,
            &terrain.seed(4).heights().expect("heights")
        ));
        assert_eq!(terrain.smooth_at(90.0, 0.0), Ok(0.0), "off the terrain");
        assert!(Terrain::flat(0.0).smooth_at(0.0, 0.0).is_err());
    }

    #[test]
    fn a_degenerate_terrain_is_an_error() {
        for t in [
            Terrain::flat(0.0),
            Terrain::flat(f32::NAN),
            Terrain::hills(10.0, -1.0),
            Terrain::hills(10.0, 1.0).step(0.0),
        ] {
            assert!(t.blocks().is_err(), "{t:?}");
        }
    }
}
