//! Height tiles: a static cell's piece of a smooth terrain, its heights on a
//! square grid and each sample's weights of the terrain's four ground
//! layers. Each grid square is two triangles split along the diagonal from
//! its corner at the next column to its corner at the next row, as its mesh
//! draws it and as its collider and its height queries read it.

use alloc::vec::Vec;

use viso_ende::{DecodeError, Decoder, Encoder};

use super::Bounds;
use super::light::{
    CONTACT_REACH, SUN_LIFT, SUN_REACH, contact_visibility, hits, horizon_visibility,
    sun_over_field, sun_rays,
};

/// The layers a height tile's ground is painted with.
pub const LAYERS: usize = 4;

/// A static cell's piece of a terrain.
#[derive(Debug, Clone, PartialEq)]
pub struct HeightTile {
    /// The world `x` and `z` of its first sample.
    pub origin: [f32; 2],
    /// The distance between samples along `x` and `z`.
    pub spacing: f32,
    /// Its samples along `x` and along `z`, 2 at least.
    pub columns: u32,
    pub rows: u32,
    /// Each sample's height, row by row from `origin`.
    pub heights: Vec<f32>,
    /// Each sample's weights of the layers, summing to 255.
    pub splat: Vec<[u8; LAYERS]>,
    /// Each sample's surface normal's `x` and `z` in 127ths, by the whole
    /// field's heights, so neighbouring tiles shade their shared edge
    /// alike ([`normal`](Self::normal) unpacks it).
    pub normals: Vec<[i8; 2]>,
    /// Each sample's baked ambient occlusion in 255ths of the sky it sees:
    /// past the whole field's rises (what stands on it takes more,
    /// [`occlusion_by`](Self::occlusion_by)).
    pub occlusion: Vec<u8>,
    /// The layers' colors, straight linear RGBA.
    pub layers: [[f32; 4]; LAYERS],
    /// The fixed sun's baked light over it, for a terrain that declares one.
    pub sun: Option<SunMap>,
}

/// A tile's lightmap of a fixed sun: which of the sun's rays reach the
/// ground past the whole field's rises, at twice the samples' density
/// ([`HeightTile::sun_size`]), row by row from the tile's origin, each 0
/// (in shadow) to 255 (in the sun).
#[derive(Debug, Clone, PartialEq)]
pub struct SunMap {
    /// The unit direction toward the sun.
    pub toward: [f32; 3],
    pub texels: Vec<u8>,
}

/// The default ground layers: grass, earth, rock and snow, straight linear.
pub const GROUND_LAYERS: [[f32; 4]; LAYERS] = [
    [0.16, 0.36, 0.11, 1.0],
    [0.33, 0.22, 0.12, 1.0],
    [0.32, 0.31, 0.30, 1.0],
    [0.86, 0.88, 0.92, 1.0],
];

/// `t²(3 − 2t)` of `x` from `a` to `b`, clamped.
fn ramp(a: f32, b: f32, x: f32) -> f32 {
    let t = ((x - a) / (b - a)).clamp(0.0, 1.0);
    t * t * (3.0 - 2.0 * t)
}

/// The weights of the ground layers where the surface's normal rises `up`
/// and its height is `t` of the terrain's: rock on the steep, snow high,
/// earth on the slopes between, grass elsewhere; summing to 255.
pub fn ground_splat(up: f32, t: f32) -> [u8; LAYERS] {
    let rock = ramp(0.86, 0.7, up);
    let snow = ramp(0.7, 0.85, t) * (1.0 - rock);
    let earth = ramp(0.97, 0.9, up) * (1.0 - rock - snow).max(0.0);
    let grass = (1.0 - rock - snow - earth).max(0.0);
    let w = [grass, earth, rock, snow].map(|w| (w * 255.0 + 0.5) as u8);
    // The rounding's rest on the heaviest.
    let sum: u32 = w.iter().map(|&w| u32::from(w)).sum();
    let mut w = w;
    let k = (0..LAYERS).max_by_key(|&k| w[k]).unwrap_or(0);
    w[k] = (i64::from(w[k]) + 255 - i64::from(sum)).clamp(0, 255) as u8;
    w
}

impl HeightTile {
    /// The tile of columns `cols` and rows `rows` of a field of `side ×
    /// side` heights `spacing` apart from `origin`, painted by
    /// [`ground_splat`] against the field's `relief` (its highest height).
    pub fn of_field(
        heights: &[f32],
        side: u32,
        spacing: f32,
        origin: [f32; 2],
        cols: core::ops::Range<u32>,
        rows: core::ops::Range<u32>,
        relief: f32,
    ) -> HeightTile {
        Self::of_field_lit(heights, side, spacing, origin, cols, rows, relief, None)
    }

    /// As [`of_field`](Self::of_field), its ground lit by a fixed sun
    /// `toward` where one is given: a [`SunMap`] baked over the whole field.
    #[allow(clippy::too_many_arguments)]
    pub fn of_field_lit(
        heights: &[f32],
        side: u32,
        spacing: f32,
        origin: [f32; 2],
        cols: core::ops::Range<u32>,
        rows: core::ops::Range<u32>,
        relief: f32,
        toward: Option<[f32; 3]>,
    ) -> HeightTile {
        let (columns, n_rows) = (cols.len() as u32, rows.len() as u32);
        let mut tile = HeightTile {
            origin: [
                origin[0] + cols.start as f32 * spacing,
                origin[1] + rows.start as f32 * spacing,
            ],
            spacing,
            columns,
            rows: n_rows,
            heights: Vec::with_capacity((columns * n_rows) as usize),
            splat: Vec::new(),
            normals: Vec::new(),
            occlusion: Vec::new(),
            layers: GROUND_LAYERS,
            sun: None,
        };
        for j in rows.clone() {
            for i in cols.clone() {
                tile.heights.push(heights[(j * side + i) as usize]);
            }
        }
        // The normals from the whole field, so a tile's edge is shaded as
        // its neighbour's is.
        let whole = HeightTile {
            origin,
            spacing,
            columns: side,
            rows: side,
            heights: Vec::new(),
            splat: Vec::new(),
            normals: Vec::new(),
            occlusion: Vec::new(),
            layers: GROUND_LAYERS,
            sun: None,
        };
        let at = |i: u32, j: u32| heights[(j.min(side - 1) * side + i.min(side - 1)) as usize];
        let within = |i: i32, j: i32| {
            (i >= 0 && j >= 0 && (i as u32) < side && (j as u32) < side)
                .then(|| heights[(j as u32 * side + i as u32) as usize])
        };
        for j in rows {
            for i in cols.clone() {
                let n = whole.normal_by(at, i, j);
                let t = if relief > 0.0 { at(i, j) / relief } else { 0.0 };
                tile.splat.push(ground_splat(n[1], t));
                let unit = |v: f32| (v * 127.0).round().clamp(-127.0, 127.0) as i8;
                tile.normals.push([unit(n[0]), unit(n[2])]);
                let sky = horizon_visibility(within, spacing, i, j, n);
                tile.occlusion.push((sky * 255.0 + 0.5) as u8);
            }
        }
        if let Some(toward) = toward.filter(|t| t[1] > 0.0) {
            let field = HeightTile {
                heights: heights.to_vec(),
                ..whole
            };
            let rays = sun_rays(toward);
            let [w, h] = tile.sun_size();
            let mut texels = Vec::with_capacity((w * h) as usize);
            for b in 0..h {
                for a in 0..w {
                    let p = tile.texel_point(a, b);
                    let at = |x: f32, z: f32| field.height_at(x, z);
                    texels.push(sun_over_field(at, p, &rays, spacing * 0.5));
                }
            }
            tile.sun = Some(SunMap { toward, texels });
        }
        tile
    }

    /// The texels of its [`SunMap`] a row and its rows: two a sample
    /// spacing, from its first sample to its last.
    pub fn sun_size(&self) -> [u32; 2] {
        [(self.columns - 1) * 2 + 1, (self.rows - 1) * 2 + 1]
    }

    /// The ground under texel `(a, b)` of its [`SunMap`].
    fn texel_point(&self, a: u32, b: u32) -> [f32; 3] {
        let x = self.origin[0] + a as f32 * self.spacing * 0.5;
        let z = self.origin[1] + b as f32 * self.spacing * 0.5;
        [x, self.height_at(x, z).unwrap_or(0.0), z]
    }

    /// Its [`SunMap`]'s texels with the sun `occluders` standing on or over
    /// the ground take from it, `None` without a fixed sun.
    pub fn sun_by(&self, occluders: &[Bounds]) -> Option<Vec<u8>> {
        let map = self.sun.as_ref()?;
        let end = self.end();
        let low = self.heights.iter().copied().fold(f32::MAX, f32::min);
        // How far a box casts along the ground for each metre it stands
        // over the tile's lowest ground.
        let horizontal = (map.toward[0] * map.toward[0] + map.toward[2] * map.toward[2]).sqrt();
        let per_metre = horizontal / map.toward[1].max(0.05);
        let near: Vec<&Bounds> = occluders
            .iter()
            .filter(|b| {
                let reach = ((b.max[1] - low).max(0.0) * per_metre).min(SUN_REACH);
                b.max[0] >= self.origin[0] - reach
                    && b.max[2] >= self.origin[1] - reach
                    && b.min[0] <= end[0] + reach
                    && b.min[2] <= end[1] + reach
            })
            .collect();
        let mut out = map.texels.clone();
        if near.is_empty() {
            return Some(out);
        }
        let rays = sun_rays(map.toward);
        let [w, h] = self.sun_size();
        // A bit a ray, set while it reaches the sun; one pointing down never
        // does.
        let rising = rays
            .iter()
            .enumerate()
            .filter(|(_, d)| d[1] > 0.0)
            .fold(0u8, |m, (r, _)| m | 1 << r);
        let mut open = vec![rising; out.len()];
        let mut ground: Vec<Option<[f32; 3]>> = vec![None; out.len()];
        let half = self.spacing * 0.5;
        // The texel range `lo..=hi` metres cover past `origin`, a texel wide
        // on each side, clamped to `0..n`.
        let span = |lo: f32, hi: f32, origin: f32, n: u32| {
            let a = ((lo - origin) / half).floor() as i64 - 1;
            let b = ((hi - origin) / half).ceil() as i64 + 1;
            (a.max(0) as u32, b.min(i64::from(n) - 1))
        };
        for bx in &near {
            // The ground any of its rays can meet the box from: the run
            // back along each, from ground at or above the tile's lowest,
            // to where it climbs past the box's top.
            let (mut x0, mut x1, mut z0, mut z1) = (bx.min[0], bx.max[0], bx.min[2], bx.max[2]);
            let mut bits = 0u8;
            for (r, d) in rays.iter().enumerate() {
                let reach = ((bx.max[1] - low) / d[1]).min(SUN_REACH);
                if rising & 1 << r == 0 || reach < 0.0 {
                    continue;
                }
                bits |= 1 << r;
                x0 = x0.min(bx.min[0] - reach * d[0]);
                x1 = x1.max(bx.max[0] - reach * d[0]);
                z0 = z0.min(bx.min[2] - reach * d[2]);
                z1 = z1.max(bx.max[2] - reach * d[2]);
            }
            if bits == 0 {
                continue;
            }
            let (a0, a1) = span(x0, x1, self.origin[0], w);
            let (b0, b1) = span(z0, z1, self.origin[1], h);
            for b in i64::from(b0)..=b1 {
                for a in i64::from(a0)..=a1 {
                    let (a, b) = (a as u32, b as u32);
                    let k = (b * w + a) as usize;
                    let left = open[k] & bits;
                    if out[k] == 0 || left == 0 {
                        continue;
                    }
                    let p = *ground[k].get_or_insert_with(|| self.texel_point(a, b));
                    let from = [p[0], p[1] + SUN_LIFT, p[2]];
                    for (r, d) in rays.iter().enumerate() {
                        if left & 1 << r != 0 && hits(from, *d, bx) {
                            open[k] &= !(1 << r);
                        }
                    }
                }
            }
        }
        for (t, open) in out.iter_mut().zip(&open) {
            *t = (u32::from(*t) * open.count_ones() / 4) as u8;
        }
        Some(out)
    }

    /// The height of sample `(i, j)`.
    #[inline]
    pub fn sample(&self, i: u32, j: u32) -> f32 {
        self.heights[(j * self.columns + i) as usize]
    }

    /// Sample `(i, j)` in the world.
    #[inline]
    pub fn point(&self, i: u32, j: u32) -> [f32; 3] {
        [
            self.origin[0] + i as f32 * self.spacing,
            self.sample(i, j),
            self.origin[1] + j as f32 * self.spacing,
        ]
    }

    /// Its triangles, by sample index (`j * columns + i`), wound
    /// counter-clockwise seen from above: two a grid square, split along
    /// its diagonal from the next column to the next row.
    pub fn triangles(&self) -> impl Iterator<Item = [u32; 3]> + '_ {
        let n = self.columns;
        (0..self.rows - 1).flat_map(move |j| {
            (0..n - 1).flat_map(move |i| {
                let (a, b, c, d) = (
                    j * n + i,
                    j * n + i + 1,
                    (j + 1) * n + i,
                    (j + 1) * n + i + 1,
                );
                [[a, c, b], [d, b, c]]
            })
        })
    }

    /// The world `x` and `z` of its far corner.
    pub fn end(&self) -> [f32; 2] {
        [
            self.origin[0] + (self.columns - 1) as f32 * self.spacing,
            self.origin[1] + (self.rows - 1) as f32 * self.spacing,
        ]
    }

    /// The height of its surface at world `(x, z)`, `None` off it.
    pub fn height_at(&self, x: f32, z: f32) -> Option<f32> {
        let (u, v) = (
            (x - self.origin[0]) / self.spacing,
            (z - self.origin[1]) / self.spacing,
        );
        let (cols, rows) = ((self.columns - 1) as f32, (self.rows - 1) as f32);
        if !(u >= 0.0 && v >= 0.0 && u <= cols && v <= rows) {
            return None;
        }
        let (i, j) = (
            (u.floor() as u32).min(self.columns - 2),
            (v.floor() as u32).min(self.rows - 2),
        );
        let (fu, fv) = (u - i as f32, v - j as f32);
        let (h10, h01) = (self.sample(i + 1, j), self.sample(i, j + 1));
        // The triangle the point is in, of the two the diagonal splits.
        Some(if fu + fv <= 1.0 {
            let h00 = self.sample(i, j);
            h00 + (h10 - h00) * fu + (h01 - h00) * fv
        } else {
            let h11 = self.sample(i + 1, j + 1);
            h11 + (h01 - h11) * (1.0 - fu) + (h10 - h11) * (1.0 - fv)
        })
    }

    /// The highest of its surface over the rectangle `lo..hi` in `x` and
    /// `z`, `None` where the rectangle misses it: its samples within, and
    /// the surface at the rectangle's corners and centre.
    pub fn highest_over(&self, lo: [f32; 2], hi: [f32; 2]) -> Option<f32> {
        let end = self.end();
        if hi[0] < self.origin[0] || hi[1] < self.origin[1] || lo[0] > end[0] || lo[1] > end[1] {
            return None;
        }
        let mut top = f32::NEG_INFINITY;
        let points = [
            lo,
            hi,
            [lo[0], hi[1]],
            [hi[0], lo[1]],
            [(lo[0] + hi[0]) * 0.5, (lo[1] + hi[1]) * 0.5],
        ];
        for [x, z] in points {
            let x = x.clamp(self.origin[0], end[0]);
            let z = z.clamp(self.origin[1], end[1]);
            if let Some(h) = self.height_at(x, z) {
                top = top.max(h);
            }
        }
        // The samples within, a range of columns and of rows each.
        let span = |a: f32, b: f32, o: f32, n: u32| {
            let first = ((a - o) / self.spacing).ceil().max(0.0) as u32;
            let last = ((b - o) / self.spacing).floor().max(0.0) as u32;
            first..last.min(n - 1) + 1
        };
        let rows = span(lo[1], hi[1], self.origin[1], self.rows);
        for j in rows {
            for i in span(lo[0], hi[0], self.origin[0], self.columns) {
                top = top.max(self.sample(i, j));
            }
        }
        top.is_finite().then_some(top)
    }

    /// The unit normal of its surface at world `(x, z)`, by the heights half
    /// a spacing around it.
    pub fn normal_at(&self, x: f32, z: f32) -> [f32; 3] {
        let d = self.spacing * 0.5;
        let end = self.end();
        let h = |x: f32, z: f32| {
            let (x, z) = (
                x.clamp(self.origin[0], end[0]),
                z.clamp(self.origin[1], end[1]),
            );
            self.height_at(x, z).unwrap_or(0.0)
        };
        let dx = (h(x + d, z) - h(x - d, z)) / (2.0 * d);
        let dz = (h(x, z + d) - h(x, z - d)) / (2.0 * d);
        let n = [-dx, 1.0, -dz];
        let len = (n[0] * n[0] + n[1] * n[1] + n[2] * n[2]).sqrt();
        n.map(|v| v / len)
    }

    /// How far along the unit `dir` from `from` the ray first meets its
    /// surface from above, up to `max`, and the surface's normal there:
    /// stepped a third of a spacing at a time, then halved down to a
    /// millimetre.
    pub fn ray(&self, from: [f32; 3], dir: [f32; 3], max: f32) -> Option<(f32, [f32; 3])> {
        let below = |t: f32| {
            let p = [
                from[0] + dir[0] * t,
                from[1] + dir[1] * t,
                from[2] + dir[2] * t,
            ];
            self.height_at(p[0], p[2]).map(|h| p[1] <= h)
        };
        if below(0.0) == Some(true) {
            return None;
        }
        let step = self.spacing / 3.0;
        let (mut a, mut t) = (0.0f32, 0.0f32);
        while t < max {
            t = (t + step).min(max);
            if below(t) == Some(true) {
                let mut b = t;
                while b - a > 1e-3 {
                    let m = (a + b) * 0.5;
                    if below(m) == Some(true) {
                        b = m;
                    } else {
                        a = m;
                    }
                }
                let p = [from[0] + dir[0] * b, from[2] + dir[2] * b];
                return Some((b, self.normal_at(p[0], p[1])));
            }
            a = t;
        }
        None
    }

    /// The unit normal of its surface at sample `(i, j)`.
    pub fn normal(&self, i: u32, j: u32) -> [f32; 3] {
        let [x, z] = self.normals[(j * self.columns + i) as usize].map(|v| f32::from(v) / 127.0);
        let y = (1.0 - x * x - z * z).max(0.0).sqrt();
        let len = (x * x + y * y + z * z).sqrt();
        [x / len, y / len, z / len]
    }

    /// The unit normal at sample `(i, j)` of its grid with heights `h`,
    /// clamped to the grid.
    fn normal_by(&self, h: impl Fn(u32, u32) -> f32, i: u32, j: u32) -> [f32; 3] {
        let (i0, i1) = (i.saturating_sub(1), (i + 1).min(self.columns - 1));
        let (j0, j1) = (j.saturating_sub(1), (j + 1).min(self.rows - 1));
        let dx = (h(i1, j) - h(i0, j)) / ((i1 - i0) as f32 * self.spacing);
        let dz = (h(i, j1) - h(i, j0)) / ((j1 - j0) as f32 * self.spacing);
        let n = [-dx, 1.0, -dz];
        let len = (n[0] * n[0] + n[1] * n[1] + n[2] * n[2]).sqrt();
        n.map(|v| v / len)
    }

    /// The fraction of the sky sample `(i, j)` sees.
    #[inline]
    pub fn occlusion(&self, i: u32, j: u32) -> f32 {
        f32::from(self.occlusion[(j * self.columns + i) as usize]) / 255.0
    }

    /// Each sample's fraction of the sky, in 255ths, with what `occluders`
    /// standing on the ground beside it take of it.
    pub fn occlusion_by(&self, occluders: &[Bounds]) -> Vec<u8> {
        let end = self.end();
        // Only those within the tile or the widest reach of it.
        let near: Vec<&Bounds> = occluders
            .iter()
            .filter(|b| {
                b.max[0] >= self.origin[0] - CONTACT_REACH
                    && b.max[2] >= self.origin[1] - CONTACT_REACH
                    && b.min[0] <= end[0] + CONTACT_REACH
                    && b.min[2] <= end[1] + CONTACT_REACH
            })
            .collect();
        let mut out = self.occlusion.clone();
        if near.is_empty() {
            return out;
        }
        // Each box over only the samples within its reach, in turn, so each
        // sample takes the same product as from all of them.
        let mut open = vec![1.0f32; out.len()];
        let span = |lo: f32, hi: f32, origin: f32, n: u32| {
            let a = ((lo - CONTACT_REACH - origin) / self.spacing)
                .floor()
                .max(0.0) as u32;
            let b = (((hi + CONTACT_REACH - origin) / self.spacing).ceil() as i64)
                .min(i64::from(n) - 1);
            (a, b)
        };
        for b in &near {
            let (i0, i1) = span(b.min[0], b.max[0], self.origin[0], self.columns);
            let (j0, j1) = span(b.min[2], b.max[2], self.origin[1], self.rows);
            for j in i64::from(j0)..=j1 {
                for i in i64::from(i0)..=i1 {
                    let (i, j) = (i as u32, j as u32);
                    open[(j * self.columns + i) as usize] *=
                        contact_visibility(self.point(i, j), b);
                }
            }
        }
        for (o, v) in out.iter_mut().zip(open) {
            *o = (f32::from(*o) * v + 0.5) as u8;
        }
        out
    }

    /// The color of sample `(i, j)`: its layers' colors by its weights.
    pub fn color(&self, i: u32, j: u32) -> [f32; 4] {
        let w = self.splat[(j * self.columns + i) as usize];
        let mut c = [0.0; 4];
        for (k, layer) in self.layers.iter().enumerate() {
            let t = f32::from(w[k]) / 255.0;
            for (out, v) in c.iter_mut().zip(layer) {
                *out += v * t;
            }
        }
        c
    }

    /// The box holding it.
    pub fn bounds(&self) -> Bounds {
        let (lo, hi) = self
            .heights
            .iter()
            .fold((f32::INFINITY, f32::NEG_INFINITY), |(lo, hi), &h| {
                (lo.min(h), hi.max(h))
            });
        let end = self.end();
        Bounds {
            min: [self.origin[0], lo, self.origin[1]],
            max: [end[0], hi, end[1]],
        }
    }

    pub(crate) fn write(&self, enc: &mut Encoder) {
        enc.write_f32(self.origin[0]);
        enc.write_f32(self.origin[1]);
        enc.write_f32(self.spacing);
        enc.write_varint(u64::from(self.columns));
        enc.write_varint(u64::from(self.rows));
        self.heights.iter().for_each(|&h| enc.write_f32(h));
        self.splat.iter().flatten().for_each(|&w| enc.write_u8(w));
        self.normals
            .iter()
            .flatten()
            .for_each(|&v| enc.write_u8(v as u8));
        self.occlusion.iter().for_each(|&v| enc.write_u8(v));
        self.layers.iter().flatten().for_each(|&v| enc.write_f32(v));
        match &self.sun {
            None => enc.write_u8(0),
            Some(map) => {
                enc.write_u8(1);
                map.toward.iter().for_each(|&v| enc.write_f32(v));
                map.texels.iter().for_each(|&v| enc.write_u8(v));
            }
        }
    }

    pub(super) fn read(dec: &mut Decoder<'_>) -> Result<HeightTile, DecodeError> {
        let at = dec.position();
        let origin = [dec.read_f32()?, dec.read_f32()?];
        let spacing = dec.read_f32()?;
        let side = |dec: &mut Decoder<'_>| -> Result<u32, DecodeError> {
            u32::try_from(dec.read_varint()?)
                .ok()
                .filter(|&n| (2..=4097).contains(&n))
                .ok_or(DecodeError::Malformed { offset: at })
        };
        let (columns, rows) = (side(dec)?, side(dec)?);
        if !(spacing > 0.0 && spacing.is_finite()) {
            return Err(DecodeError::Malformed { offset: at });
        }
        let n = (columns * rows) as usize;
        let mut heights = Vec::with_capacity(n);
        for _ in 0..n {
            heights.push(dec.read_f32()?);
        }
        let mut splat = Vec::with_capacity(n);
        for _ in 0..n {
            let mut w = [0u8; LAYERS];
            for x in &mut w {
                *x = dec.read_u8()?;
            }
            splat.push(w);
        }
        let mut normals = Vec::with_capacity(n);
        for _ in 0..n {
            normals.push([dec.read_u8()? as i8, dec.read_u8()? as i8]);
        }
        let mut occlusion = Vec::with_capacity(n);
        for _ in 0..n {
            occlusion.push(dec.read_u8()?);
        }
        let mut layers = [[0.0; 4]; LAYERS];
        for v in layers.iter_mut().flatten() {
            *v = dec.read_f32()?;
        }
        let mut tile = HeightTile {
            origin,
            spacing,
            columns,
            rows,
            heights,
            splat,
            normals,
            occlusion,
            layers,
            sun: None,
        };
        match dec.read_u8()? {
            0 => {}
            1 => {
                let toward = [dec.read_f32()?, dec.read_f32()?, dec.read_f32()?];
                let [w, h] = tile.sun_size();
                let mut texels = Vec::with_capacity((w * h) as usize);
                for _ in 0..w * h {
                    texels.push(dec.read_u8()?);
                }
                tile.sun = Some(SunMap { toward, texels });
            }
            _ => return Err(DecodeError::Malformed { offset: at }),
        }
        Ok(tile)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn boxes_shade_the_texels_each_ray_of_theirs_meets_and_no_others() {
        use super::super::light::{SUN_LIFT, hits, sun_rays};
        let side = 33u32;
        let heights: Vec<f32> = (0..side * side)
            .map(|k| ((k % side) as f32 * 0.3).sin() * 2.0 + ((k / side) as f32 * 0.2).cos())
            .collect();
        let toward = [-0.6, 0.5, 0.3];
        let tile = HeightTile::of_field_lit(
            &heights,
            side,
            1.0,
            [4.0, -2.0],
            0..side,
            0..side,
            4.0,
            Some(unit_of(toward)),
        );
        let boxes: Vec<Bounds> = (0..24u32)
            .map(|k| {
                let x = 4.0 + (k * 7 % 31) as f32 + 0.3;
                let z = -2.0 + (k * 13 % 29) as f32 + 0.7;
                Bounds {
                    min: [x - 0.8, -1.0, z - 1.1],
                    max: [x + 0.8, 1.0 + (k % 4) as f32 * 1.5, z + 1.1],
                }
            })
            .collect();
        let shaded = tile.sun_by(&boxes).expect("a sun map");
        let map = tile.sun.as_ref().unwrap();
        let rays = sun_rays(map.toward);
        let [w, h] = tile.sun_size();
        let mut differ = 0;
        for b in 0..h {
            for a in 0..w {
                let k = (b * w + a) as usize;
                let p = tile.texel_point(a, b);
                let from = [p[0], p[1] + SUN_LIFT, p[2]];
                let open = rays
                    .iter()
                    .filter(|d| d[1] > 0.0 && boxes.iter().all(|bx| !hits(from, **d, bx)))
                    .count() as u32;
                let want = (u32::from(map.texels[k]) * open / 4) as u8;
                differ += usize::from(shaded[k] != want);
            }
        }
        assert_eq!(differ, 0);
        assert!(
            shaded.iter().zip(&map.texels).any(|(s, t)| s < t),
            "the boxes shade"
        );
    }

    fn unit_of(v: [f32; 3]) -> [f32; 3] {
        let len = (v[0] * v[0] + v[1] * v[1] + v[2] * v[2]).sqrt();
        v.map(|c| c / len)
    }

    #[test]
    fn a_sun_map_comes_back_as_it_was_written() {
        let side = 9u32;
        let heights: Vec<f32> = (0..side * side).map(|k| (k % side) as f32 * 0.5).collect();
        for toward in [None, Some([0.6, 0.8, 0.0])] {
            let tile = HeightTile::of_field_lit(
                &heights,
                side,
                1.0,
                [0.0, 0.0],
                0..side,
                0..side,
                4.0,
                toward,
            );
            assert_eq!(tile.sun.is_some(), toward.is_some());
            let mut enc = Encoder::new();
            tile.write(&mut enc);
            let bytes = enc.into_bytes();
            let back = HeightTile::read(&mut Decoder::new(&bytes)).unwrap();
            assert_eq!(back.sun, tile.sun);
            assert_eq!(back.occlusion, tile.occlusion);
        }
    }
}
