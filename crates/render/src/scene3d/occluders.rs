//! Occlusion culling: a frame's nearest large opaque instances drawn into a
//! coarse depth map on the CPU, and the boxes wholly behind it left
//! undrawn.
//!
//! The map holds, at each of its pixels, how near the occluders are at
//! least over the whole pixel, and only where their triangles cover the
//! whole pixel: a pixel counts as covered where its centre is inside a
//! triangle and no edge of the occluder's outline (an edge without a
//! neighbour across it, or one where it folds over) passes through it; its
//! depth is the farthest any triangle touching it reaches inside it. So a
//! box is culled only when everything in front of it covers it, nothing of
//! it left showing: the map is conservative, at any resolution, and never
//! hides what the frame would show.
//!
//! An occluder is a mesh's own triangles where it has few, welded so its
//! triangles know their neighbours; a mesh with more occludes by one given
//! for it, or not at all.

use std::collections::HashMap;

use viso_math::Mat4;

/// The most triangles a mesh occludes by on its own.
pub(crate) const OCCLUDER_TRIANGLES: usize = 1024;

/// The most instances a frame occludes by: the largest on screen.
pub(crate) const OCCLUDERS: usize = 32;

/// How large on screen, as a share of its height, an instance must be to
/// occlude.
pub(crate) const OCCLUDER_SHARE: f32 = 0.1;

/// The map's width in pixels; its height keeps the view's shape.
const WIDTH: u32 = 256;

/// The side of the tiles whose least depth a box is first tested by.
const TILE: u32 = 8;

/// No triangle across an edge, or more than one.
const NONE: u32 = u32::MAX;

/// What a box's nearest point must lie behind a pixel's occluders by, for
/// the pixel to hide it: the rounding of the map's depths.
const SLACK: f32 = 1e-4;

/// A mesh's triangles, as an occluder.
#[derive(Debug, Clone, PartialEq)]
pub(crate) struct Occluder {
    positions: Box<[[f32; 3]]>,
    triangles: Box<[[u32; 3]]>,
    /// Across each triangle's edge `k`, from its corner `k` to `k + 1`, the
    /// one other triangle sharing it, or [`NONE`].
    across: Box<[[u32; 3]]>,
}

impl Occluder {
    /// The occluder of a mesh of `positions` and triangle `indices`; `None`
    /// without a triangle or with more than [`OCCLUDER_TRIANGLES`] unless
    /// `any`, or with an index past the positions.
    pub(crate) fn new(positions: &[[f32; 3]], indices: &[u32], any: bool) -> Option<Occluder> {
        if (!any && indices.len() / 3 > OCCLUDER_TRIANGLES)
            || indices.iter().any(|&i| i as usize >= positions.len())
        {
            return None;
        }
        // Corners at the same place are one: a cube's faces, cut apart by
        // their normals, are neighbours.
        let mut welded: HashMap<[u32; 3], u32> = HashMap::new();
        let mut kept: Vec<[f32; 3]> = Vec::new();
        let mut at = |i: u32| {
            let p = positions[i as usize];
            *welded.entry(p.map(f32::to_bits)).or_insert_with(|| {
                kept.push(p);
                kept.len() as u32 - 1
            })
        };
        let mut triangles: Vec<[u32; 3]> = Vec::with_capacity(indices.len() / 3);
        for t in indices.as_chunks::<3>().0 {
            let tri = [at(t[0]), at(t[1]), at(t[2])];
            if tri[0] != tri[1] && tri[1] != tri[2] && tri[2] != tri[0] {
                triangles.push(tri);
            }
        }
        if triangles.is_empty() {
            return None;
        }
        // Each edge's first two triangles and how many share it, by its
        // corners in order.
        let mut edges: HashMap<(u32, u32), (u32, u32, u32)> = HashMap::new();
        for (t, tri) in triangles.iter().enumerate() {
            for k in 0..3 {
                let (a, b) = (tri[k], tri[(k + 1) % 3]);
                let e = edges.entry((a.min(b), a.max(b))).or_insert((NONE, NONE, 0));
                match e.2 {
                    0 => e.0 = t as u32,
                    1 => e.1 = t as u32,
                    _ => {}
                }
                e.2 += 1;
            }
        }
        let across = triangles
            .iter()
            .enumerate()
            .map(|(t, tri)| {
                core::array::from_fn(|k| {
                    let (a, b) = (tri[k], tri[(k + 1) % 3]);
                    match edges[&(a.min(b), a.max(b))] {
                        (first, second, 2) if first as usize == t => second,
                        (first, _, 2) => first,
                        _ => NONE,
                    }
                })
            })
            .collect::<Vec<[u32; 3]>>();
        Some(Occluder {
            positions: kept.into_boxed_slice(),
            triangles: triangles.into_boxed_slice(),
            across: across.into_boxed_slice(),
        })
    }

    #[cfg(test)]
    pub(crate) fn triangles(&self) -> usize {
        self.triangles.len()
    }
}

/// Which faces of an occluder show.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Faces {
    /// Those wound counter-clockwise in the view.
    Front,
    /// Those wound clockwise: a mirroring placement's front faces.
    Back,
    Both,
}

/// An instance offered to occlude: how large on screen, its mesh's index
/// and its placement.
#[derive(Debug, Clone, Copy)]
pub(crate) struct Offer {
    pub size: f32,
    /// Its box in the world.
    pub centre: [f32; 3],
    pub half: [f32; 3],
    pub mesh: u32,
    pub rows: [[f32; 4]; 3],
    pub faces: Faces,
}

/// The coarse depth map of a view's occluders, and the scratch they are
/// drawn with.
#[derive(Debug, Default)]
pub(crate) struct OcclusionMap {
    size: [u32; 2],
    view_proj: [f32; 16],
    /// Each pixel's nearness (`1` at the near plane, `0` at the far one)
    /// its occluders cover it at least to, `0` uncovered.
    near: Vec<f32>,
    /// The least of each tile's.
    tiles: Vec<f32>,
    tiles_x: u32,
    /// The occluders drawn into it.
    drawn: u32,
    /// The instances offered, the largest first.
    pub offers: Vec<Offer>,
    // One occluder's scratch: its corners on the map (`x`, `y`, nearness,
    // NaN off the clip volume), its triangles shown, and over its pixels
    // the farthest any triangle touching each reaches and whether one
    // covers its centre (`1`) or an outline crosses it (`2`).
    screen: Vec<[f32; 3]>,
    shown: Vec<bool>,
    flats: Vec<Option<Flat>>,
    depth: Vec<f32>,
    cover: Vec<u8>,
}

/// A triangle's edges and depth on the map.
#[derive(Debug)]
struct Flat {
    /// `a`, `b`, `c` of each edge, `a x + b y + c >= 0` inside.
    edges: [[f32; 3]; 3],
    /// Nearness at `(0, 0)` and its slopes along `x` and `y`.
    plane: [f32; 3],
    /// The least and most nearness of its corners.
    range: [f32; 2],
    /// Its pixels: `x0`, `y0`, `x1`, `y1`, inclusive.
    rect: [u32; 4],
}

impl OcclusionMap {
    /// Starts a frame's map for a view through `view_proj`, `used` pixels
    /// across.
    pub(crate) fn begin(&mut self, view_proj: &Mat4, used: [u32; 2]) {
        let h = (WIDTH as f32 * used[1] as f32 / used[0].max(1) as f32).round() as u32;
        self.size = [WIDTH, h.clamp(TILE * 4, WIDTH)];
        self.view_proj = view_proj.v;
        let n = (self.size[0] * self.size[1]) as usize;
        self.near.clear();
        self.near.resize(n, 0.0);
        self.depth.resize(n, f32::MAX);
        self.cover.resize(n, 0);
        self.tiles_x = self.size[0].div_ceil(TILE);
        self.drawn = 0;
        self.offers.clear();
    }

    /// Offers an instance to occlude, kept while among the
    /// [`OCCLUDERS`] largest.
    pub(crate) fn offer(&mut self, offer: Offer) {
        if self.offers.len() == OCCLUDERS
            && self.offers.last().is_some_and(|o| o.size >= offer.size)
        {
            return;
        }
        let at = self.offers.partition_point(|o| o.size >= offer.size);
        if self.offers.len() == OCCLUDERS {
            self.offers.pop();
        }
        self.offers.insert(at, offer);
    }

    /// How many occluders are drawn into it.
    pub(crate) fn occluders(&self) -> u32 {
        self.drawn
    }

    /// `p` of a mesh placed by `m` (the view's projection times the
    /// placement, row-major) on the map: `x`, `y` and nearness, NaN off the
    /// clip volume or far off screen.
    #[inline]
    fn project(&self, m: &[[f32; 4]; 4], p: [f32; 3]) -> [f32; 3] {
        let c: [f32; 4] =
            core::array::from_fn(|r| m[r][0] * p[0] + m[r][1] * p[1] + m[r][2] * p[2] + m[r][3]);
        if c[3] <= 1e-6 {
            return [f32::NAN; 3];
        }
        let inv = 1.0 / c[3];
        let (x, y, z) = (c[0] * inv, c[1] * inv, c[2] * inv);
        // Past the near or far plane, or so far off screen its edges
        // would round.
        if !(0.0..=1.0).contains(&z) || x.abs() > 16.0 || y.abs() > 16.0 {
            return [f32::NAN; 3];
        }
        [
            (x * 0.5 + 0.5) * self.size[0] as f32,
            (y * 0.5 + 0.5) * self.size[1] as f32,
            z,
        ]
    }

    /// The view's projection times placement `rows`, row-major.
    fn placed(&self, rows: &[[f32; 4]; 3]) -> [[f32; 4]; 4] {
        let v = &self.view_proj;
        core::array::from_fn(|r| {
            core::array::from_fn(|c| {
                let mut s = (0..3).map(|k| v[k * 4 + r] * rows[k][c]).sum::<f32>();
                if c == 3 {
                    s += v[12 + r];
                }
                s
            })
        })
    }

    /// Triangle `t`'s edges and depth, if it shows.
    fn flat(&self, tri: [u32; 3], faces: Faces) -> Option<Flat> {
        let [a, b, c] = tri.map(|i| self.screen[i as usize]);
        if [a, b, c].iter().any(|p| p[0].is_nan()) {
            return None;
        }
        let area = (b[0] - a[0]) * (c[1] - a[1]) - (b[1] - a[1]) * (c[0] - a[0]);
        let shows = match faces {
            Faces::Front => area > 0.0,
            Faces::Back => area < 0.0,
            Faces::Both => area != 0.0,
        };
        if !shows || area.abs() < 1e-8 {
            return None;
        }
        let s = area.signum();
        let p = [a, b, c];
        let edges = core::array::from_fn(|k| {
            let (p0, p1) = (p[k], p[(k + 1) % 3]);
            let ea = -(p1[1] - p0[1]) * s;
            let eb = (p1[0] - p0[0]) * s;
            [ea, eb, -(ea * p0[0] + eb * p0[1])]
        });
        let dx = ((b[2] - a[2]) * (c[1] - a[1]) - (c[2] - a[2]) * (b[1] - a[1])) / area;
        let dy = ((c[2] - a[2]) * (b[0] - a[0]) - (b[2] - a[2]) * (c[0] - a[0])) / area;
        let plane = [a[2] - dx * a[0] - dy * a[1], dx, dy];
        let range = [a[2].min(b[2]).min(c[2]), a[2].max(b[2]).max(c[2])];
        let (w, h) = (self.size[0] as f32, self.size[1] as f32);
        let lo = |v: f32, max: f32| v.floor().clamp(0.0, max - 1.0) as u32;
        let rect = [
            lo(a[0].min(b[0]).min(c[0]), w),
            lo(a[1].min(b[1]).min(c[1]), h),
            lo(a[0].max(b[0]).max(c[0]), w),
            lo(a[1].max(b[1]).max(c[1]), h),
        ];
        Some(Flat {
            edges,
            plane,
            range,
            rect,
        })
    }

    /// Draws the occluders of `offers`, the largest first, each by its
    /// mesh's occluder `of`; one wholly behind those drawn before it is
    /// passed over.
    pub(crate) fn draw_offers<'a>(&mut self, of: impl Fn(u32) -> Option<&'a Occluder>) {
        let offers = core::mem::take(&mut self.offers);
        for o in &offers {
            if self.drawn > 0 && self.behind(o.centre, o.half, false) {
                continue;
            }
            if let Some(occluder) = of(o.mesh) {
                self.draw(occluder, &o.rows, o.faces);
            }
        }
        self.offers = offers;
    }

    /// Draws `occluder` placed by `rows`, its `faces` showing.
    pub(crate) fn draw(&mut self, occluder: &Occluder, rows: &[[f32; 4]; 3], faces: Faces) {
        let m = self.placed(rows);
        let mut screen = core::mem::take(&mut self.screen);
        screen.clear();
        screen.extend(occluder.positions.iter().map(|&p| self.project(&m, p)));
        self.screen = screen;
        let mut flats = core::mem::take(&mut self.flats);
        flats.clear();
        flats.extend(occluder.triangles.iter().map(|&t| self.flat(t, faces)));
        self.shown.clear();
        self.shown.extend(flats.iter().map(Option::is_some));
        let Some(rect) = flats.iter().flatten().map(|f| f.rect).reduce(|a, b| {
            [
                a[0].min(b[0]),
                a[1].min(b[1]),
                a[2].max(b[2]),
                a[3].max(b[3]),
            ]
        }) else {
            self.flats = flats;
            return;
        };
        let w = self.size[0] as usize;
        for y in rect[1]..=rect[3] {
            let row = y as usize * w;
            self.depth[row + rect[0] as usize..=row + rect[2] as usize].fill(f32::MAX);
            self.cover[row + rect[0] as usize..=row + rect[2] as usize].fill(0);
        }
        for f in flats.iter().flatten() {
            self.raster(f);
        }
        // The outline: an edge no shown triangle shares from its other
        // side.
        for (t, f) in flats.iter_mut().enumerate() {
            let Some(f) = f.take() else {
                continue;
            };
            let tri = occluder.triangles[t];
            for k in 0..3 {
                let u = occluder.across[t][k];
                let (a, b) = (tri[k], tri[(k + 1) % 3]);
                let inner = u != NONE && self.shown[u as usize] && {
                    let other = occluder.triangles[u as usize]
                        .into_iter()
                        .find(|&v| v != a && v != b)
                        .unwrap_or(a);
                    let [ea, eb, ec] = f.edges[k];
                    let q = self.screen[other as usize];
                    // Its own third corner is inside, so on the edge's
                    // positive side; the other's must be on the negative.
                    ea * q[0] + eb * q[1] + ec < 0.0
                };
                if !inner {
                    self.outline(self.screen[a as usize], self.screen[b as usize]);
                }
            }
        }
        for y in rect[1]..=rect[3] {
            let row = y as usize * w;
            for i in row + rect[0] as usize..=row + rect[2] as usize {
                if self.cover[i] == 1 {
                    self.near[i] = self.near[i].max(self.depth[i]);
                }
            }
        }
        self.flats = flats;
        self.drawn += 1;
    }

    /// Triangle `f` into the scratch: the farthest it reaches into each
    /// pixel it touches, and the pixels whose centres it covers.
    fn raster(&mut self, f: &Flat) {
        let w = self.size[0] as usize;
        let reach = f.edges.map(|e| 0.5 * (e[0].abs() + e[1].abs()));
        let slope = 0.5 * (f.plane[1].abs() + f.plane[2].abs());
        let inside = |x: f32, cy: f32| f.edges.iter().all(|e| e[0] * x + e[1] * cy + e[2] >= 0.0);
        let (left, right) = (f.rect[0] as f32, f.rect[2] as f32);
        for y in f.rect[1]..=f.rect[3] {
            let cy = y as f32 + 0.5;
            // Along the row, the pixels each edge lets it touch (a pixel
            // wider either way, which only makes their depth farther) and
            // those whose centres are on its inner side.
            let (mut touch, mut cover) = ([left, right], [left, right]);
            for (e, r) in f.edges.iter().zip(reach) {
                let base = e[1] * cy + e[2];
                if e[0].abs() < 1e-12 {
                    if base + r < 0.0 {
                        touch = [1.0, 0.0];
                    }
                    if base < 0.0 {
                        cover = [1.0, 0.0];
                    }
                    continue;
                }
                let t = -(base + r) / e[0] - 0.5;
                let c = -base / e[0] - 0.5;
                if e[0] > 0.0 {
                    touch[0] = touch[0].max(t.ceil() - 1.0);
                    cover[0] = cover[0].max(c.ceil());
                } else {
                    touch[1] = touch[1].min(t.floor() + 1.0);
                    cover[1] = cover[1].min(c.floor());
                }
            }
            if touch[0] > touch[1] {
                continue;
            }
            let row = y as usize * w;
            let (x0, x1) = (touch[0] as usize, touch[1] as usize);
            let (dx, at) = (
                f.plane[1],
                f.plane[0] + f.plane[1] * (x0 as f32 + 0.5) + f.plane[2] * cy - slope,
            );
            for (k, d) in self.depth[row + x0..=row + x1].iter_mut().enumerate() {
                let far = (at + dx * k as f32).clamp(f.range[0], f.range[1]);
                *d = d.min(far);
            }
            // The covered span, its ends checked exactly: between two
            // centres inside, every one is.
            while cover[0] <= cover[1] && !inside(cover[0] + 0.5, cy) {
                cover[0] += 1.0;
            }
            while cover[1] >= cover[0] && !inside(cover[1] + 0.5, cy) {
                cover[1] -= 1.0;
            }
            if cover[0] <= cover[1] {
                for c in &mut self.cover[row + cover[0] as usize..=row + cover[1] as usize] {
                    *c |= 1;
                }
            }
        }
    }

    /// Marks every pixel the segment from `a` to `b` passes through.
    fn outline(&mut self, a: [f32; 3], b: [f32; 3]) {
        let (w, h) = (self.size[0], self.size[1]);
        let (lo, hi) = (a[1].min(b[1]), a[1].max(b[1]));
        if hi < 0.0 || lo >= h as f32 {
            return;
        }
        let (dy, dx) = (b[1] - a[1], b[0] - a[0]);
        let x_at = |y: f32| {
            if dy.abs() < 1e-12 {
                a[0]
            } else {
                a[0] + (y - a[1]) * dx / dy
            }
        };
        let first = lo.floor().max(0.0) as u32;
        let last = (hi.floor() as u32).min(h - 1);
        for y in first..=last {
            let (y0, y1) = ((y as f32).max(lo), ((y + 1) as f32).min(hi));
            let (mut x0, mut x1) = if dy.abs() < 1e-12 {
                (a[0].min(b[0]), a[0].max(b[0]))
            } else {
                let (p, q) = (x_at(y0), x_at(y1));
                (p.min(q), p.max(q))
            };
            x0 -= 1e-3;
            x1 += 1e-3;
            if x1 < 0.0 || x0 >= w as f32 {
                continue;
            }
            let row = (y * w) as usize;
            let from = x0.floor().max(0.0) as usize;
            let to = (x1.floor() as usize).min(w as usize - 1);
            for c in &mut self.cover[row + from..=row + to] {
                *c |= 2;
            }
        }
    }

    /// Ends the frame's drawing: each tile's least depth, which the tests
    /// read first.
    pub(crate) fn finish(&mut self) {
        let [w, h] = self.size;
        let tiles_y = h.div_ceil(TILE);
        self.tiles.clear();
        self.tiles
            .resize((self.tiles_x * tiles_y) as usize, f32::MAX);
        for y in 0..h {
            let row = (y * w) as usize;
            let trow = ((y / TILE) * self.tiles_x) as usize;
            for x in 0..w {
                let t = &mut self.tiles[trow + (x / TILE) as usize];
                *t = t.min(self.near[row + x as usize]);
            }
        }
    }

    /// Whether the box centred at `centre` with half extents `half` lies
    /// wholly behind the occluders, nothing of it showing.
    #[inline]
    pub(crate) fn hides(&self, centre: [f32; 3], half: [f32; 3]) -> bool {
        self.drawn > 0 && self.behind(centre, half, true)
    }

    /// Whether the box lies wholly behind what is drawn so far, tested
    /// tile by tile first where `tiled` (once [`finish`](Self::finish)ed).
    #[inline]
    fn behind(&self, centre: [f32; 3], half: [f32; 3], tiled: bool) -> bool {
        let v = &self.view_proj;
        let row = |r: usize| [v[r], v[4 + r], v[8 + r], v[12 + r]];
        let (rx, ry, rz, rw) = (row(0), row(1), row(2), row(3));
        let dot = |r: [f32; 4], p: [f32; 3]| r[0] * p[0] + r[1] * p[1] + r[2] * p[2] + r[3];
        let (mut lo, mut hi, mut nearest) = ([f32::MAX; 2], [f32::MIN; 2], 0.0f32);
        for k in 0..8 {
            let p: [f32; 3] = core::array::from_fn(|i| {
                if k >> i & 1 == 0 {
                    centre[i] - half[i]
                } else {
                    centre[i] + half[i]
                }
            });
            let w = dot(rw, p);
            if w <= 1e-6 {
                return false;
            }
            let z = dot(rz, p) / w;
            if z > 1.0 {
                return false;
            }
            let s = [
                (dot(rx, p) / w * 0.5 + 0.5) * self.size[0] as f32,
                (dot(ry, p) / w * 0.5 + 0.5) * self.size[1] as f32,
            ];
            for i in 0..2 {
                lo[i] = lo[i].min(s[i]);
                hi[i] = hi[i].max(s[i]);
            }
            nearest = nearest.max(z);
        }
        let [w, h] = self.size;
        if hi[0] < 0.0 || hi[1] < 0.0 || lo[0] >= w as f32 || lo[1] >= h as f32 {
            return false;
        }
        let x0 = lo[0].floor().max(0.0) as u32;
        let y0 = lo[1].floor().max(0.0) as u32;
        let x1 = (hi[0].floor() as u32).min(w - 1);
        let y1 = (hi[1].floor() as u32).min(h - 1);
        let behind = nearest + SLACK * nearest.max(1e-3);
        for ty in y0 / TILE..=y1 / TILE {
            for tx in x0 / TILE..=x1 / TILE {
                if tiled && self.tiles[(ty * self.tiles_x + tx) as usize] > behind {
                    continue;
                }
                for y in (ty * TILE).max(y0)..=((ty + 1) * TILE - 1).min(y1) {
                    let row = (y * w) as usize;
                    let from = row + (tx * TILE).max(x0) as usize;
                    let to = row + ((tx + 1) * TILE - 1).min(x1) as usize;
                    if self.near[from..=to].iter().any(|&n| n <= behind) {
                        return false;
                    }
                }
            }
        }
        true
    }
}

#[cfg(test)]
mod tests;
