//! Solid meshes from flat outlines: an outline's area as a front and a back
//! cap joined by walls, with an optional chamfer round both edges. 3D text
//! is a line's glyph outlines ([`viso_text::line_outline`]) extruded; a logo
//! or an icon is its path's.
//!
//! The outline is filled by the nonzero rule and turned into loops that do
//! not cross ([`path::boolean`](crate::path::boolean)); each outer loop is
//! triangulated with the holes it holds ([`Earcut`]). The caps face along
//! `+z` and `-z`, `depth` apart about `z = 0`; the walls face out of the
//! solid, smooth across a turn gentler than 30° and creased at a
//! sharper one, so a flattened curve reads round and a corner stays sharp.
//! A chamfer moves each cap's loops `bevel` into the solid and slopes a band
//! down to the full outline `bevel` back from the face.

use super::SceneMesh;
use crate::path::{BoolOp, Earcut, FillRule, boolean};
use crate::primitive::{PathCmd, Point, flatten_polylines};
use viso_gpu::scene::SceneVertex;

/// The sharpest turn between two wall segments shaded as one smooth wall:
/// the cosine of 30°.
const SMOOTH_TURN: f32 = 0.866;

/// The most a chamfer moves a corner, as a multiple of `bevel`, so a sharp
/// corner's inset stays near it.
const MITER_CAP: f32 = 2.0;

type V2 = [f32; 2];

fn sub(a: V2, b: V2) -> V2 {
    [a[0] - b[0], a[1] - b[1]]
}

fn unit(v: V2) -> V2 {
    let l = v[0].hypot(v[1]);
    if l > 0.0 {
        [v[0] / l, v[1] / l]
    } else {
        [0.0, 0.0]
    }
}

/// The side of edge `a → b` the solid lies on, as a unit normal: the
/// boolean's loops keep their inside to `(dy, -dx)`.
fn inward(a: V2, b: V2) -> V2 {
    let d = sub(b, a);
    unit([d[1], -d[0]])
}

fn signed_area(ring: &[V2]) -> f32 {
    (0..ring.len())
        .map(|i| {
            let (a, b) = (ring[i], ring[(i + 1) % ring.len()]);
            a[0] * b[1] - b[0] * a[1]
        })
        .sum::<f32>()
        * 0.5
}

fn contains(ring: &[V2], p: V2) -> bool {
    let mut inside = false;
    let n = ring.len();
    for i in 0..n {
        let (a, b) = (ring[i], ring[(i + n - 1) % n]);
        if (a[1] > p[1]) != (b[1] > p[1])
            && p[0] < (b[0] - a[0]) * (p[1] - a[1]) / (b[1] - a[1]) + a[0]
        {
            inside = !inside;
        }
    }
    inside
}

/// `ring` with every vertex moved `by` into the solid along its corner's
/// bisector.
fn inset(ring: &[V2], by: f32) -> Vec<V2> {
    let n = ring.len();
    (0..n)
        .map(|i| {
            let (p, c, q) = (ring[(i + n - 1) % n], ring[i], ring[(i + 1) % n]);
            let (a, b) = (inward(p, c), inward(c, q));
            let m = unit([a[0] + b[0], a[1] + b[1]]);
            let cos = (m[0] * a[0] + m[1] * a[1]).max(1.0 / MITER_CAP);
            let d = by / cos;
            [c[0] + m[0] * d, c[1] + m[1] * d]
        })
        .collect()
}

/// The mesh builder: vertices and triangles, and the outline's extent for
/// its texture coordinates.
struct Build {
    vertices: Vec<SceneVertex>,
    indices: Vec<u32>,
    lo: V2,
    size: f32,
}

impl Build {
    fn vertex(&mut self, p: [f32; 3], normal: [f32; 3], uv: V2, tangent: [f32; 4]) -> u32 {
        self.vertices.push(SceneVertex {
            position: p,
            normal,
            uv,
            tangent,
        });
        self.vertices.len() as u32 - 1
    }

    fn cap_uv(&self, p: V2) -> V2 {
        [
            (p[0] - self.lo[0]) / self.size,
            1.0 - (p[1] - self.lo[1]) / self.size,
        ]
    }

    /// Triangle `a b c`, turned to face along `normal`.
    fn tri(&mut self, [a, b, c]: [u32; 3], normal: [f32; 3]) {
        let at = |i: u32| self.vertices[i as usize].position;
        let (p, q, r) = (at(a), at(b), at(c));
        let u = [q[0] - p[0], q[1] - p[1], q[2] - p[2]];
        let v = [r[0] - p[0], r[1] - p[1], r[2] - p[2]];
        let n = [
            u[1] * v[2] - u[2] * v[1],
            u[2] * v[0] - u[0] * v[2],
            u[0] * v[1] - u[1] * v[0],
        ];
        if n[0] * normal[0] + n[1] * normal[1] + n[2] * normal[2] >= 0.0 {
            self.indices.extend([a, b, c]);
        } else {
            self.indices.extend([a, c, b]);
        }
    }

    /// The cap of `outer` with `holes`, at `z`, facing `dir` (`1` or `-1`).
    fn cap(&mut self, earcut: &mut Earcut, outer: &[V2], holes: &[&[V2]], z: f32, dir: f32) {
        let mut points: Vec<V2> = outer.to_vec();
        let mut starts = Vec::new();
        for h in holes {
            starts.push(points.len() as u32);
            points.extend_from_slice(h);
        }
        let mut tris = Vec::new();
        earcut.triangulate(&points, &starts, 0, &mut tris);
        let normal = [0.0, 0.0, dir];
        let tangent = [dir, 0.0, 0.0, 1.0];
        let base = self.vertices.len() as u32;
        for &p in &points {
            let uv = self.cap_uv(p);
            self.vertex([p[0], p[1], z], normal, uv, tangent);
        }
        for t in tris.as_chunks::<3>().0 {
            self.tri([base + t[0], base + t[1], base + t[2]], normal);
        }
    }

    /// A band round `ring` from `low` (at `z0`) to `high` (at `z1`), the
    /// two rings of matching vertices, each segment's normal leaning by
    /// `lean` toward `+z` (a chamfer's slope) or `-z`.
    fn band(&mut self, low: &[V2], high: &[V2], z0: f32, z1: f32, lean: f32) {
        let n = low.len();
        let out_of = |i: usize| {
            let k = inward(low[i], low[(i + 1) % n]);
            [-k[0], -k[1]]
        };
        let normal = |o: V2| {
            let v = [o[0], o[1], lean];
            let l = (v[0] * v[0] + v[1] * v[1] + v[2] * v[2]).sqrt();
            [v[0] / l, v[1] / l, v[2] / l]
        };
        let mut along = 0.0f32;
        for i in 0..n {
            let j = (i + 1) % n;
            let o = out_of(i);
            // Each end smooth with its neighbour's segment when they turn
            // gently, creased otherwise.
            let blend = |other: V2| {
                if o[0] * other[0] + o[1] * other[1] > SMOOTH_TURN {
                    unit([o[0] + other[0], o[1] + other[1]])
                } else {
                    o
                }
            };
            let (ni, nj) = (blend(out_of((i + n - 1) % n)), blend(out_of(j)));
            let edge = sub(low[j], low[i]);
            let len = edge[0].hypot(edge[1]);
            let d = unit(edge);
            let tangent = [d[0], d[1], 0.0, 1.0];
            let (u0, u1) = (along / self.size, (along + len) / self.size);
            along += len;
            let (v0, v1) = (z0 / self.size, z1 / self.size);
            let a = self.vertex([low[i][0], low[i][1], z0], normal(ni), [u0, v0], tangent);
            let b = self.vertex([low[j][0], low[j][1], z0], normal(nj), [u1, v0], tangent);
            let c = self.vertex([high[j][0], high[j][1], z1], normal(nj), [u1, v1], tangent);
            let e = self.vertex([high[i][0], high[i][1], z1], normal(ni), [u0, v1], tangent);
            let face = normal(o);
            self.tri([a, b, c], face);
            self.tri([a, c, e], face);
        }
    }
}

impl SceneMesh {
    /// The solid `depth` deep of the outline `contours` (closed polygons
    /// filled by the nonzero rule, y up), its edges chamfered `bevel` deep
    /// (0 for square edges; held under a third of the depth). See the
    /// [module docs](self).
    pub fn extruded(contours: &[Vec<[f32; 2]>], depth: f32, bevel: f32) -> SceneMesh {
        let mut cmds = Vec::new();
        for c in contours.iter().filter(|c| c.len() >= 3) {
            cmds.push(PathCmd::MoveTo(Point::new(c[0][0], c[0][1])));
            cmds.extend(
                c[1..]
                    .iter()
                    .map(|p| PathCmd::LineTo(Point::new(p[0], p[1]))),
            );
            cmds.push(PathCmd::Close);
        }
        let extent =
            contours
                .iter()
                .flatten()
                .fold([f32::MAX, f32::MAX, f32::MIN, f32::MIN], |e, p| {
                    [
                        e[0].min(p[0]),
                        e[1].min(p[1]),
                        e[2].max(p[0]),
                        e[3].max(p[1]),
                    ]
                });
        let size = (extent[2] - extent[0]).max(extent[3] - extent[1]).max(1e-6);
        // Cut at a scale where the outline spans a thousand units, so the
        // boolean's tolerance is the same fraction of any outline's extent.
        let scale = 1000.0 / size;
        let scaled: Vec<PathCmd> = cmds
            .iter()
            .map(|c| match *c {
                PathCmd::MoveTo(p) => PathCmd::MoveTo(Point::new(p.x * scale, p.y * scale)),
                PathCmd::LineTo(p) => PathCmd::LineTo(Point::new(p.x * scale, p.y * scale)),
                other => other,
            })
            .collect();
        let loops = boolean(
            &scaled,
            FillRule::NonZero,
            &[],
            FillRule::NonZero,
            BoolOp::Union,
            0.25,
        );
        let rings: Vec<Vec<V2>> = flatten_polylines(&loops, 0.25)
            .into_iter()
            .map(|l| {
                let mut r: Vec<V2> = Vec::with_capacity(l.len());
                for p in l {
                    let p = [p.x / scale, p.y / scale];
                    if r.last() != Some(&p) {
                        r.push(p);
                    }
                }
                // The loop's closing point repeats its first.
                while r.len() > 1 && r.last() == r.first() {
                    r.pop();
                }
                r
            })
            .filter(|r: &Vec<V2>| r.len() >= 3)
            .collect();
        // Outer loops wind one way, holes the other.
        let outer_sign = rings
            .iter()
            .map(|r| signed_area(r))
            .max_by(|a, b| a.abs().total_cmp(&b.abs()))
            .map_or(1.0, f32::signum);
        let (outers, holes): (Vec<usize>, Vec<usize>) =
            (0..rings.len()).partition(|&i| signed_area(&rings[i]).signum() == outer_sign);
        // Each hole in the smallest outer loop round it.
        let mut held: Vec<Vec<usize>> = vec![Vec::new(); outers.len()];
        for &h in &holes {
            let at = rings[h][0];
            let owner = outers
                .iter()
                .enumerate()
                .filter(|&(_, &o)| contains(&rings[o], at))
                .min_by(|a, b| {
                    signed_area(&rings[*a.1])
                        .abs()
                        .total_cmp(&signed_area(&rings[*b.1]).abs())
                });
            if let Some((k, _)) = owner {
                held[k].push(h);
            }
        }
        let depth = depth.max(0.0);
        let bevel = bevel.clamp(0.0, depth / 3.0);
        let half = depth * 0.5;
        let mut b = Build {
            vertices: Vec::new(),
            indices: Vec::new(),
            lo: [extent[0], extent[1]],
            size,
        };
        let insets: Vec<Vec<V2>> = rings
            .iter()
            .map(|r| {
                if bevel > 0.0 {
                    inset(r, bevel)
                } else {
                    r.clone()
                }
            })
            .collect();
        let mut earcut = Earcut::default();
        for (k, &o) in outers.iter().enumerate() {
            let hs: Vec<&[V2]> = held[k].iter().map(|&h| insets[h].as_slice()).collect();
            b.cap(&mut earcut, &insets[o], &hs, half, 1.0);
            b.cap(&mut earcut, &insets[o], &hs, -half, -1.0);
        }
        for (ring, inner) in rings.iter().zip(&insets) {
            if bevel > 0.0 {
                b.band(ring, inner, half - bevel, half, 1.0);
                b.band(inner, ring, -half, bevel - half, -1.0);
            }
            b.band(ring, ring, bevel - half, half - bevel, 0.0);
        }
        SceneMesh::new(b.vertices, &[], &b.indices)
    }

    /// `text` as one line of solid type: the face in `sfnt` at `index` and
    /// `variations`, an em high, the pen from 0 along `+x`, the baseline at
    /// `y = 0`, `depth` and `bevel` in ems as in [`extruded`](Self::extruded).
    /// `None` when the face does not parse or has no outlines to read.
    pub fn text(
        sfnt: &std::sync::Arc<[u8]>,
        index: u32,
        variations: viso_text::Variations,
        text: &str,
        depth: f32,
        bevel: f32,
    ) -> Option<SceneMesh> {
        let contours = viso_text::line_outline(sfnt, index, variations, text, 0.002)?;
        Some(SceneMesh::extruded(&contours, depth, bevel))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn square(x: f32, y: f32, s: f32) -> Vec<V2> {
        vec![[x, y], [x + s, y], [x + s, y + s], [x, y + s]]
    }

    /// The mesh's volume by the divergence theorem: positive only when its
    /// triangles face out.
    fn volume(m: &SceneMesh) -> f32 {
        let p = |i: u32| m.vertices[i as usize].position;
        m.indices
            .as_chunks::<3>()
            .0
            .iter()
            .map(|t| {
                let (a, b, c) = (p(t[0]), p(t[1]), p(t[2]));
                (a[0] * (b[1] * c[2] - b[2] * c[1]) - a[1] * (b[0] * c[2] - b[2] * c[0])
                    + a[2] * (b[0] * c[1] - b[1] * c[0]))
                    / 6.0
            })
            .sum()
    }

    #[test]
    fn a_square_with_a_hole_extrudes_to_its_volume() {
        let mut hole = square(3.0, 3.0, 4.0);
        hole.reverse();
        let mesh = SceneMesh::extruded(&[square(0.0, 0.0, 10.0), hole], 2.0, 0.0);
        let v = volume(&mesh);
        assert!((v - (100.0 - 16.0) * 2.0).abs() < 1e-2, "{v}");
        // Two caps of eight triangles; eight wall segments of two.
        assert_eq!(mesh.indices.len() / 3, 8 * 2 + 8 * 2);
    }

    #[test]
    fn a_chamfer_takes_its_edges_off() {
        let square = square(0.0, 0.0, 10.0);
        let sharp = volume(&SceneMesh::extruded(
            std::slice::from_ref(&square),
            3.0,
            0.0,
        ));
        let beveled = volume(&SceneMesh::extruded(&[square], 3.0, 0.5));
        assert!((sharp - 300.0).abs() < 1e-2, "{sharp}");
        assert!(beveled < sharp && beveled > sharp - 30.0, "{beveled}");
        // The overlapping nonzero contours of a glyph merge before extruding.
        let twice = SceneMesh::extruded(
            &[self::square(0.0, 0.0, 4.0), self::square(2.0, 0.0, 4.0)],
            1.0,
            0.0,
        );
        assert!((volume(&twice) - 24.0).abs() < 1e-2);
    }

    #[test]
    fn a_glyph_with_a_counter_extrudes_solid_round_its_hole() {
        let font: std::sync::Arc<[u8]> = crate::TEST_FONT.into();
        let o = SceneMesh::text(&font, 0, Default::default(), "o", 0.2, 0.02).unwrap();
        let v = volume(&o);
        // An "o" covers some tenths of its em square; extruded 0.2 deep it
        // holds a few hundredths, all facing out.
        assert!(v > 0.01 && v < 0.1, "{v}");
        let solid = SceneMesh::text(&font, 0, Default::default(), "o", 0.2, 0.0).unwrap();
        assert!(volume(&solid) > v, "the chamfer takes some off");
        assert!(o.vertices.iter().all(|p| p.position[2].abs() <= 0.1 + 1e-6));
    }
}
