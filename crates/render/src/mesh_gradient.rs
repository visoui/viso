//! Mesh gradients: a grid of colored points over a box, the colors running
//! smoothly between them.
//!
//! The surface through the points is a bicubic (Catmull-Rom) patch grid, so
//! moving a point bends the color field around it without a crease; the
//! colors run through the points bicubically too, or straight between
//! neighbours, in the gradient's interpolation space. The renderer cuts the
//! surface into a triangle mesh whose vertices carry the colors, about one
//! cell per [`CELL_PX`] device pixels, keeps the cut for as long as the
//! gradient and its size stay, and draws it dithered on a byte target.

use std::collections::HashMap;
use std::sync::Arc;

use viso_math::{
    InterpolationSpace, linear_srgb_to_oklab, linear_to_srgb, oklab_to_linear_srgb, srgb_to_linear,
};

use crate::primitive::{Mesh, MeshPlace, MeshVertex, Point, Rect, Rgba};

/// About how many device pixels one cell of the cut spans.
pub const CELL_PX: f32 = 16.0;

/// The most cells a patch is cut into along either side.
const MAX_SEGMENTS: u32 = 32;

/// The most vertices one cut holds; past it the cells grow.
const MAX_VERTICES: usize = 1 << 16;

/// A grid of `columns` × `rows` colored points placed in `rect`, the colors
/// running smoothly between them.
#[derive(Debug, Clone, PartialEq)]
pub struct MeshGradient {
    /// The box the points are placed in.
    pub rect: Rect,
    /// Points across, at least 2.
    pub columns: u16,
    /// Points down, at least 2.
    pub rows: u16,
    /// Where each point sits in `rect`, `(0, 0)` its top-left corner and
    /// `(1, 1)` its bottom-right, row by row from the top: `columns × rows` of
    /// them. Points on the box's edges keep the gradient to the box.
    pub points: Arc<[Point]>,
    /// Each point's color, straight linear, in the order of `points`.
    pub colors: Arc<[Rgba]>,
    /// Whether the colors run smoothly through the points (bicubic) or
    /// straight between neighbours (bilinear).
    pub smooth: bool,
    /// The space the colors blend in.
    pub interp: InterpolationSpace,
}

impl MeshGradient {
    /// `columns` × `rows` points evenly over `rect`, colored `colors` row by
    /// row from the top-left, blending smoothly in OkLab.
    pub fn grid(rect: Rect, columns: u16, rows: u16, colors: impl Into<Arc<[Rgba]>>) -> Self {
        let (c, r) = (columns.max(2), rows.max(2));
        let points = (0..r)
            .flat_map(|j| {
                (0..c).map(move |i| {
                    Point::new(
                        f32::from(i) / f32::from(c - 1),
                        f32::from(j) / f32::from(r - 1),
                    )
                })
            })
            .collect();
        MeshGradient {
            rect,
            columns,
            rows,
            points,
            colors: colors.into(),
            smooth: true,
            interp: InterpolationSpace::OkLab,
        }
    }

    /// Whether it describes a grid: at least 2 × 2 points, one color each,
    /// over a box with area.
    pub fn is_valid(&self) -> bool {
        let n = usize::from(self.columns) * usize::from(self.rows);
        self.columns >= 2
            && self.rows >= 2
            && self.points.len() == n
            && self.colors.len() == n
            && self.rect.w > 0.0
            && self.rect.h > 0.0
    }

    /// The mesh drawing it at `scale` device pixels a point: cut into cells
    /// of about [`CELL_PX`] pixels, its outline smoothed by a fringe a pixel
    /// wide, dithered. Empty when it is not [valid](Self::is_valid).
    pub fn mesh(&self, scale: f32) -> Mesh {
        let (vertices, indices) = if self.is_valid() {
            cut(self, scale)
        } else {
            (Vec::new(), Vec::new())
        };
        self.placed(vertices.into(), indices.into())
    }

    /// The local cut `vertices` and `indices` placed at the box.
    fn placed(&self, vertices: Arc<[MeshVertex]>, indices: Arc<[u32]>) -> Mesh {
        Mesh::new(vertices, indices)
            .placed(MeshPlace {
                scale: [1.0, 1.0],
                offset: [self.rect.x, self.rect.y],
            })
            .dithered()
    }
}

/// How many cells a patch `len` device pixels long is cut into: a power of
/// two, so a box resized a little keeps its cut.
fn segments(len: f32) -> u32 {
    let cells = (len / CELL_PX).ceil().max(1.0) as u32;
    cells.next_power_of_two().clamp(2, MAX_SEGMENTS)
}

/// Catmull-Rom weights at `t` of the way from the second of four points to
/// the third.
fn smooth_weights(t: f32) -> [f32; 4] {
    let (t2, t3) = (t * t, t * t * t);
    [
        (-t3 + 2.0 * t2 - t) * 0.5,
        (3.0 * t3 - 5.0 * t2 + 2.0) * 0.5,
        (-3.0 * t3 + 4.0 * t2 + t) * 0.5,
        (t3 - t2) * 0.5,
    ]
}

/// The weights of a straight blend at `t`, over the same four points.
fn straight_weights(t: f32) -> [f32; 4] {
    [0.0, 1.0 - t, t, 0.0]
}

/// A color in `space`'s coordinates, alpha last.
fn to_space(c: Rgba, space: InterpolationSpace) -> [f32; 4] {
    let rgb = match space {
        InterpolationSpace::LinearRgb => [c.r, c.g, c.b],
        InterpolationSpace::Srgb => [c.r, c.g, c.b].map(linear_to_srgb),
        InterpolationSpace::OkLab => linear_srgb_to_oklab([c.r, c.g, c.b]),
    };
    [rgb[0], rgb[1], rgb[2], c.a]
}

/// Coordinates in `space` back as a straight linear color, clamped.
fn from_space(v: [f32; 4], space: InterpolationSpace) -> [f32; 4] {
    let rgb = [v[0], v[1], v[2]];
    let rgb = match space {
        InterpolationSpace::LinearRgb => rgb,
        InterpolationSpace::Srgb => rgb.map(|c| srgb_to_linear(c.clamp(0.0, 1.0))),
        InterpolationSpace::OkLab => oklab_to_linear_srgb(rgb),
    };
    let unit = |c: f32| if c.is_nan() { 0.0 } else { c.clamp(0.0, 1.0) };
    [unit(rgb[0]), unit(rgb[1]), unit(rgb[2]), unit(v[3])]
}

/// The grid's points (in the box's points) and colors (in the blend
/// space), with one more ring about it carried on straight from the edge,
/// so every patch reads four by four.
struct Grid {
    columns: usize,
    values: Vec<[f32; 6]>,
}

impl Grid {
    fn new(g: &MeshGradient) -> Grid {
        let (c, r) = (usize::from(g.columns), usize::from(g.rows));
        let columns = c + 2;
        let mut values = vec![[0.0; 6]; columns * (r + 2)];
        for j in 0..r {
            for i in 0..c {
                let p = g.points[j * c + i];
                let k = to_space(g.colors[j * c + i], g.interp);
                values[(j + 1) * columns + i + 1] =
                    [p.x * g.rect.w, p.y * g.rect.h, k[0], k[1], k[2], k[3]];
            }
        }
        let beyond = |a: [f32; 6], b: [f32; 6]| std::array::from_fn(|k| 2.0 * a[k] - b[k]);
        for j in 1..=r {
            let row = j * columns;
            values[row] = beyond(values[row + 1], values[row + 2]);
            values[row + c + 1] = beyond(values[row + c], values[row + c - 1]);
        }
        for i in 0..columns {
            values[i] = beyond(values[columns + i], values[2 * columns + i]);
            let last = (r + 1) * columns + i;
            values[last] = beyond(values[last - columns], values[last - 2 * columns]);
        }
        Grid { columns, values }
    }

    /// The four rows about patch row `j` blended into one, points by `points`
    /// and colors by `colors`: a value for each column of the ring.
    fn down(&self, j: usize, points: [f32; 4], colors: [f32; 4], out: &mut Vec<[f32; 6]>) {
        out.clear();
        for a in 0..self.columns {
            let mut v = [0.0; 6];
            for (b, (&wp, &wc)) in points.iter().zip(&colors).enumerate() {
                let x = &self.values[(j + b) * self.columns + a];
                v[0] += wp * x[0];
                v[1] += wp * x[1];
                for k in 2..6 {
                    v[k] += wc * x[k];
                }
            }
            out.push(v);
        }
    }
}

/// Four values about column `i` of a blended row, points by `points` and
/// colors by `colors`: the place and the color there.
#[inline]
fn across(row: &[[f32; 6]], i: usize, points: [f32; 4], colors: [f32; 4]) -> ([f32; 2], [f32; 4]) {
    let (mut pos, mut col) = ([0.0; 2], [0.0; 4]);
    for (x, (&wp, &wc)) in row[i..i + 4].iter().zip(points.iter().zip(&colors)) {
        pos[0] += wp * x[0];
        pos[1] += wp * x[1];
        for k in 0..4 {
            col[k] += wc * x[k + 2];
        }
    }
    (pos, col)
}

/// `g` cut into a mesh at `scale` device pixels a point, in the box's own
/// points: `(vertices, indices)`.
fn cut(g: &MeshGradient, scale: f32) -> (Vec<MeshVertex>, Vec<u32>) {
    let (c, r) = (usize::from(g.columns), usize::from(g.rows));
    let scale = scale.max(1e-3);
    let mut sx = segments(g.rect.w * scale / (c - 1) as f32);
    let mut sy = segments(g.rect.h * scale / (r - 1) as f32);
    let count = |sx: u32, sy: u32| ((c - 1) * sx as usize + 1) * ((r - 1) * sy as usize + 1);
    while count(sx, sy) > MAX_VERTICES && (sx > 1 || sy > 1) {
        if sx >= sy {
            sx = (sx / 2).max(1);
        } else {
            sy = (sy / 2).max(1);
        }
    }
    let (nx, ny) = ((c - 1) * sx as usize + 1, (r - 1) * sy as usize + 1);
    let grid = Grid::new(g);
    // Each column of the cut: its patch, and the weights there.
    let axis = |n: usize, s: u32, patches: usize| -> Vec<(usize, [f32; 4], [f32; 4])> {
        (0..n)
            .map(|k| {
                let patch = (k / s as usize).min(patches - 1);
                let t = (k - patch * s as usize) as f32 / s as f32;
                (patch, smooth_weights(t), straight_weights(t))
            })
            .collect()
    };
    let columns = axis(nx, sx, c - 1);
    let down = axis(ny, sy, r - 1);
    let boundary = 2 * (nx + ny) - 4;
    let mut vertices = Vec::with_capacity(nx * ny + boundary);
    let mut row = Vec::with_capacity(grid.columns);
    for &(j, sv, lv) in &down {
        grid.down(j, sv, if g.smooth { sv } else { lv }, &mut row);
        for &(i, su, lu) in &columns {
            let (pos, col) = across(&row, i, su, if g.smooth { su } else { lu });
            vertices.push(MeshVertex::new(pos, from_space(col, g.interp), 1.0));
        }
    }
    let mut indices = Vec::with_capacity((nx - 1) * (ny - 1) * 6 + boundary * 6);
    for y in 0..ny - 1 {
        for x in 0..nx - 1 {
            let a = (y * nx + x) as u32;
            let (b, d) = (a + 1, a + nx as u32);
            indices.extend_from_slice(&[a, b, d + 1, a, d + 1, d]);
        }
    }
    fringe(&mut vertices, &mut indices, nx, ny, 0.5 / scale);
    (vertices, indices)
}

/// The cut's outline drawn soft: each vertex on it moved `half` points in,
/// and a copy moved `half` out at no coverage, a strip between them.
fn fringe(vertices: &mut Vec<MeshVertex>, indices: &mut Vec<u32>, nx: usize, ny: usize, half: f32) {
    // The outline clockwise on screen for an unmirrored grid: the top row,
    // the right column, the bottom row back, the left column up.
    let mut ring: Vec<u32> = Vec::with_capacity(2 * (nx + ny) - 4);
    ring.extend((0..nx).map(|x| x as u32));
    ring.extend((1..ny).map(|y| (y * nx + nx - 1) as u32));
    ring.extend((0..nx - 1).rev().map(|x| ((ny - 1) * nx + x) as u32));
    ring.extend((1..ny - 1).rev().map(|y| (y * nx) as u32));
    let at = |i: u32, v: &[MeshVertex]| v[i as usize].pos;
    let area: f32 = (0..ring.len())
        .map(|k| {
            let (p, q) = (
                at(ring[k], vertices),
                at(ring[(k + 1) % ring.len()], vertices),
            );
            p[0] * q[1] - q[0] * p[1]
        })
        .sum();
    // Clockwise on screen (y down) has a positive area; a mirrored grid's
    // outline turns the other way, and so do its normals.
    let way = if area >= 0.0 { 1.0 } else { -1.0 };
    let normal = |p: [f32; 2], q: [f32; 2]| {
        let (dx, dy) = (q[0] - p[0], q[1] - p[1]);
        let len = (dx * dx + dy * dy).sqrt();
        if len > 1e-6 {
            [way * dy / len, -way * dx / len]
        } else {
            [0.0, 0.0]
        }
    };
    let n = ring.len();
    let first = vertices.len() as u32;
    for k in 0..n {
        let prev = at(ring[(k + n - 1) % n], vertices);
        let here = at(ring[k], vertices);
        let next = at(ring[(k + 1) % n], vertices);
        let (a, b) = (normal(prev, here), normal(here, next));
        let sum = [a[0] + b[0], a[1] + b[1]];
        let len = (sum[0] * sum[0] + sum[1] * sum[1]).sqrt();
        // The mean of the two sides' normals, long enough at a corner to
        // reach both sides' offsets, never more than twice.
        let out = if len > 1e-6 {
            let m = [sum[0] / len, sum[1] / len];
            let reach = 1.0 / (m[0] * a[0] + m[1] * a[1]).max(0.5);
            [m[0] * reach * half, m[1] * reach * half]
        } else {
            [0.0, 0.0]
        };
        let v = &mut vertices[ring[k] as usize];
        v.extrude = [-out[0], -out[1]];
        let mut soft = *v;
        soft.extrude = out;
        soft.edge = 0.0;
        vertices.push(soft);
    }
    for k in 0..n {
        let (a, b) = (ring[k], ring[(k + 1) % n]);
        let (fa, fb) = (first + k as u32, first + ((k + 1) % n) as u32);
        indices.extend_from_slice(&[a, b, fb, a, fb, fa]);
    }
}

/// What a cut is cut from: the gradient's shape and colors at a size and a
/// scale, its place left out.
#[derive(Debug, Clone)]
struct CutKey {
    columns: u16,
    rows: u16,
    points: Arc<[Point]>,
    colors: Arc<[Rgba]>,
    smooth: bool,
    interp: InterpolationSpace,
    size: [u32; 2],
    scale: u32,
}

impl CutKey {
    fn of(g: &MeshGradient, scale: f32) -> CutKey {
        CutKey {
            columns: g.columns,
            rows: g.rows,
            points: g.points.clone(),
            colors: g.colors.clone(),
            smooth: g.smooth,
            interp: g.interp,
            size: [g.rect.w.to_bits(), g.rect.h.to_bits()],
            scale: scale.to_bits(),
        }
    }

    /// A hash of the key, its colors and points by their bits.
    fn hash(&self) -> u64 {
        let mut h = Fold::default();
        h.add(u32::from(self.columns) | u32::from(self.rows) << 16);
        h.add(u32::from(self.smooth) | (self.interp as u32) << 1);
        h.add(self.size[0]);
        h.add(self.size[1]);
        h.add(self.scale);
        for p in self.points.iter() {
            h.add(p.x.to_bits());
            h.add(p.y.to_bits());
        }
        for c in self.colors.iter() {
            for v in [c.r, c.g, c.b, c.a] {
                h.add(v.to_bits());
            }
        }
        h.0
    }

    fn matches(&self, other: &CutKey) -> bool {
        let same_points =
            Arc::ptr_eq(&self.points, &other.points) || self.points[..] == other.points[..];
        let same_colors =
            Arc::ptr_eq(&self.colors, &other.colors) || self.colors[..] == other.colors[..];
        self.columns == other.columns
            && self.rows == other.rows
            && self.smooth == other.smooth
            && self.interp == other.interp
            && self.size == other.size
            && self.scale == other.scale
            && same_points
            && same_colors
    }
}

/// A multiply-rotate fold of 32-bit words.
#[derive(Default)]
struct Fold(u64);

impl Fold {
    fn add(&mut self, v: u32) {
        self.0 = (self.0 ^ u64::from(v))
            .wrapping_mul(0x9E37_79B9_7F4A_7C15)
            .rotate_left(29);
    }
}

/// A cut the cache holds, and the upload that last used it.
#[derive(Debug)]
struct Cut {
    key: CutKey,
    vertices: Arc<[MeshVertex]>,
    indices: Arc<[u32]>,
    used: u64,
}

impl Cut {
    fn bytes(&self) -> usize {
        std::mem::size_of_val(&*self.vertices) + std::mem::size_of_val(&*self.indices)
    }
}

/// How many uploads a cut no upload used is kept for.
const KEEP_UPLOADS: u64 = 120;

/// The bytes of cuts kept past those the last upload used: an animated
/// gradient makes a new cut each frame, and its old ones go.
const KEEP_BYTES: usize = 8 << 20;

/// The renderer's cuts of the mesh gradients it draws, by what they are
/// cut from, so a gradient that stays (or only moves) is cut once.
#[derive(Debug, Default)]
pub(crate) struct MeshGradientCuts {
    cuts: HashMap<u64, Cut>,
    /// The bytes the cuts hold.
    bytes: usize,
    upload: u64,
    made: u64,
}

impl MeshGradientCuts {
    /// Start an upload: cuts the last [`KEEP_UPLOADS`] uploads did not use go.
    /// Past [`KEEP_BYTES`], only the cuts the last upload used stay.
    pub(crate) fn begin_upload(&mut self) {
        self.upload += 1;
        let over = self.bytes > KEEP_BYTES;
        if over || self.cuts.len() > 8 {
            let upload = self.upload;
            let keep = if over { 1 } else { KEEP_UPLOADS };
            let bytes = &mut self.bytes;
            self.cuts.retain(|_, cut| {
                let kept = upload.saturating_sub(cut.used) <= keep;
                if !kept {
                    *bytes -= cut.bytes();
                }
                kept
            });
        }
    }

    /// The mesh drawing `g` at `scale`, cut now or before.
    pub(crate) fn mesh(&mut self, g: &MeshGradient, scale: f32) -> Mesh {
        if !g.is_valid() {
            return g.mesh(scale);
        }
        let key = CutKey::of(g, scale);
        let hash = key.hash();
        let upload = self.upload;
        if let Some(cut) = self.cuts.get_mut(&hash)
            && cut.key.matches(&key)
        {
            cut.used = upload;
            return g.placed(cut.vertices.clone(), cut.indices.clone());
        }
        let (vertices, indices) = cut(g, scale);
        let (vertices, indices): (Arc<[MeshVertex]>, Arc<[u32]>) =
            (vertices.into(), indices.into());
        self.made += 1;
        let cut = Cut {
            key,
            vertices: vertices.clone(),
            indices: indices.clone(),
            used: upload,
        };
        self.bytes += cut.bytes();
        if let Some(old) = self.cuts.insert(hash, cut) {
            self.bytes -= old.bytes();
        }
        g.placed(vertices, indices)
    }

    /// How many cuts it has made.
    #[cfg(test)]
    pub(crate) fn made(&self) -> u64 {
        self.made
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn rgba(r: f32, g: f32, b: f32) -> Rgba {
        Rgba::new(r, g, b, 1.0)
    }

    fn corners() -> MeshGradient {
        MeshGradient::grid(
            Rect::new(10.0, 20.0, 100.0, 50.0),
            2,
            2,
            vec![
                rgba(1.0, 0.0, 0.0),
                rgba(0.0, 1.0, 0.0),
                rgba(0.0, 0.0, 1.0),
                rgba(1.0, 1.0, 1.0),
            ],
        )
    }

    /// The vertex of the cut nearest to `p`, among those at full coverage.
    fn near(mesh: &Mesh, p: [f32; 2]) -> MeshVertex {
        *mesh
            .vertices
            .iter()
            .filter(|v| v.edge == 1.0)
            .min_by(|a, b| {
                let d = |v: &MeshVertex| (v.pos[0] - p[0]).powi(2) + (v.pos[1] - p[1]).powi(2);
                d(a).total_cmp(&d(b))
            })
            .unwrap()
    }

    #[test]
    fn the_corners_take_their_points_colors_and_the_mesh_sits_on_the_box() {
        for interp in [
            InterpolationSpace::LinearRgb,
            InterpolationSpace::Srgb,
            InterpolationSpace::OkLab,
        ] {
            let g = MeshGradient {
                interp,
                ..corners()
            };
            let mesh = g.mesh(1.0);
            assert_eq!(mesh.place.offset, [10.0, 20.0]);
            assert!(mesh.dither);
            for (p, c) in [
                ([0.0, 0.0], [1.0, 0.0, 0.0]),
                ([100.0, 0.0], [0.0, 1.0, 0.0]),
                ([0.0, 50.0], [0.0, 0.0, 1.0]),
                ([100.0, 50.0], [1.0, 1.0, 1.0]),
            ] {
                let v = near(&mesh, p);
                assert!((v.pos[0] - p[0]).abs() < 1e-3 && (v.pos[1] - p[1]).abs() < 1e-3);
                for k in 0..3 {
                    assert!((v.color[k] - c[k]).abs() < 1e-3, "{interp:?} {p:?}: {v:?}");
                }
            }
        }
    }

    #[test]
    fn an_even_grid_cuts_into_even_cells_whatever_the_blend() {
        let mut g = MeshGradient::grid(
            Rect::new(0.0, 0.0, 64.0, 64.0),
            3,
            3,
            vec![rgba(0.5, 0.5, 0.5); 9],
        );
        for smooth in [true, false] {
            g.smooth = smooth;
            let mesh = g.mesh(1.0);
            // 64 px over two patches: two 16 px cells each.
            let inner: Vec<_> = mesh.vertices.iter().filter(|v| v.edge == 1.0).collect();
            assert_eq!(inner.len(), 5 * 5);
            for (k, v) in inner.iter().enumerate() {
                let (x, y) = ((k % 5) as f32 * 16.0, (k / 5) as f32 * 16.0);
                assert!((v.pos[0] - x).abs() < 1e-3 && (v.pos[1] - y).abs() < 1e-3);
                assert!((v.color[0] - 0.5).abs() < 1e-4);
            }
        }
    }

    #[test]
    fn a_smooth_blend_runs_through_a_middle_point_without_a_crease() {
        // Dark at the middle point, light about it: straight between the
        // points the middle row's colors turn sharply at the middle, smooth
        // they turn round.
        let mut colors = vec![rgba(1.0, 1.0, 1.0); 9];
        colors[4] = rgba(0.0, 0.0, 0.0);
        let mut g = MeshGradient::grid(Rect::new(0.0, 0.0, 256.0, 256.0), 3, 3, colors);
        g.interp = InterpolationSpace::LinearRgb;
        let row = |g: &MeshGradient| -> Vec<f32> {
            let mesh = g.mesh(1.0);
            (0..=16)
                .map(|k| near(&mesh, [k as f32 * 16.0, 128.0]).color[0])
                .collect()
        };
        let (smooth, straight) = (row(&g), row(&MeshGradient { smooth: false, ..g }));
        // Straight: a line down to the middle and back up.
        for (k, v) in straight.iter().enumerate() {
            let want = (k as f32 - 8.0).abs() / 8.0;
            assert!((v - want).abs() < 1e-3, "{k}: {v}");
        }
        // Smooth: as dark at the middle, and level there.
        assert!(smooth[8] < 1e-3);
        assert!((smooth[7] - smooth[9]).abs() < 1e-4);
        assert!(smooth[7] < straight[7], "{smooth:?}");
    }

    #[test]
    fn a_moved_point_bends_the_cut_and_the_outline_keeps_its_fringe() {
        let mut g = corners();
        g.columns = 3;
        g.rows = 3;
        g.points = (0..9)
            .map(|k| {
                let (i, j) = ((k % 3) as f32 * 0.5, (k / 3) as f32 * 0.5);
                if k == 4 {
                    Point::new(0.7, 0.3)
                } else {
                    Point::new(i, j)
                }
            })
            .collect();
        g.colors = vec![rgba(0.2, 0.4, 0.6); 9].into();
        let mesh = g.mesh(2.0);
        // The middle point is where it was moved to.
        let v = near(&mesh, [70.0, 15.0]);
        assert!((v.pos[0] - 70.0).abs() < 1e-3 && (v.pos[1] - 15.0).abs() < 1e-3);
        // The fringe: as many soft vertices as the outline has, each moved
        // out from its box by half a pixel at this scale.
        let soft: Vec<_> = mesh.vertices.iter().filter(|v| v.edge == 0.0).collect();
        let inner = mesh.vertices.len() - soft.len();
        let side = (inner as f32).sqrt();
        assert!(!soft.is_empty());
        for v in &soft {
            let [ex, ey] = v.extrude;
            let reach = (ex * ex + ey * ey).sqrt();
            assert!(reach > 0.24 && reach < 0.51, "{v:?}");
            // Outward: away from the box's middle.
            let (dx, dy) = (v.pos[0] - 50.0, v.pos[1] - 25.0);
            assert!(dx * ex + dy * ey > 0.0, "{v:?}");
        }
        assert!(side > 2.0);
        assert_eq!(mesh.indices.len() % 3, 0);
        assert!(
            mesh.indices
                .iter()
                .all(|&i| (i as usize) < mesh.vertices.len())
        );
    }

    #[test]
    fn the_cut_grows_finer_with_the_box_and_stays_within_bounds() {
        let small = corners().mesh(1.0);
        let large = MeshGradient {
            rect: Rect::new(0.0, 0.0, 4000.0, 3000.0),
            ..corners()
        }
        .mesh(2.0);
        assert!(large.vertices.len() > small.vertices.len());
        // One patch: at most 32 cells a side.
        assert!(large.vertices.len() <= 33 * 33 + 4 * 33);
        let many = MeshGradient::grid(
            Rect::new(0.0, 0.0, 8000.0, 8000.0),
            40,
            40,
            vec![rgba(0.1, 0.2, 0.3); 1600],
        )
        .mesh(2.0);
        let inner = many.vertices.iter().filter(|v| v.edge == 1.0).count();
        assert!(inner <= MAX_VERTICES, "{inner}");
    }

    #[test]
    fn an_invalid_grid_draws_nothing() {
        let mut g = corners();
        g.colors = vec![rgba(1.0, 0.0, 0.0); 3].into();
        assert!(!g.is_valid());
        assert!(g.mesh(1.0).vertices.is_empty());
        g = corners();
        g.columns = 1;
        assert!(g.mesh(1.0).indices.is_empty());
    }

    #[test]
    fn the_cuts_keep_a_cut_while_the_gradient_stays_or_moves() {
        let mut cuts = MeshGradientCuts::default();
        cuts.begin_upload();
        let g = corners();
        let a = cuts.mesh(&g, 2.0);
        let moved = MeshGradient {
            rect: Rect::new(300.0, 400.0, 100.0, 50.0),
            colors: g.colors.iter().copied().collect(),
            ..g.clone()
        };
        cuts.begin_upload();
        let b = cuts.mesh(&moved, 2.0);
        assert!(Arc::ptr_eq(&a.vertices, &b.vertices));
        assert_eq!(b.place.offset, [300.0, 400.0]);
        assert_eq!(cuts.made(), 1);
        // A new color, size or scale is a new cut.
        let recolored = MeshGradient {
            colors: vec![rgba(0.0, 0.0, 0.0); 4].into(),
            ..g.clone()
        };
        cuts.mesh(&recolored, 2.0);
        cuts.mesh(&g, 1.0);
        assert_eq!(cuts.made(), 3);
        // Unused, a cut goes after a while.
        for _ in 0..=KEEP_UPLOADS + 1 {
            cuts.begin_upload();
            cuts.mesh(&recolored, 2.0);
        }
        for k in 0..8 {
            cuts.mesh(
                &MeshGradient {
                    rect: Rect::new(0.0, 0.0, 10.0 + k as f32, 10.0),
                    ..g.clone()
                },
                2.0,
            );
        }
        cuts.begin_upload();
        let made = cuts.made();
        cuts.mesh(&g, 2.0);
        assert_eq!(cuts.made(), made + 1);
    }

    #[test]
    fn an_animated_gradient_keeps_only_its_latest_cuts_past_the_budget() {
        let mut cuts = MeshGradientCuts::default();
        let big = MeshGradient::grid(
            Rect::new(0.0, 0.0, 2000.0, 2000.0),
            5,
            5,
            vec![rgba(0.3, 0.3, 0.3); 25],
        );
        for frame in 0..200 {
            cuts.begin_upload();
            let mut points: Vec<Point> = big.points.iter().copied().collect();
            points[12].x += frame as f32 * 1e-3;
            cuts.mesh(
                &MeshGradient {
                    points: points.into(),
                    ..big.clone()
                },
                2.0,
            );
            assert!(cuts.bytes <= KEEP_BYTES + KEEP_BYTES / 2, "{}", cuts.bytes);
        }
        assert_eq!(cuts.made(), 200);
    }
}
