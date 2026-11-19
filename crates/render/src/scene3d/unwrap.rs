//! A mesh laid out over a lightmap: its triangles grown into charts of
//! neighbours whose normals keep within a cone of the chart's, each chart
//! flattened by least-squares conformal maps (its angles kept, its area
//! the surface's), checked for folds and overlaps and halved where it has
//! them, turned to its smallest box and packed against a skyline.
//!
//! Neighbours are found by position, so a mesh whose vertices split for
//! their normals or texture coordinates still charts across the split; a
//! chart's vertices at one position share a point of the layout.

use std::collections::{BinaryHeap, HashMap};

use super::group::SceneMesh;

type V3 = [f32; 3];

fn sub(a: V3, b: V3) -> V3 {
    [a[0] - b[0], a[1] - b[1], a[2] - b[2]]
}

fn dot(a: V3, b: V3) -> f32 {
    a[0] * b[0] + a[1] * b[1] + a[2] * b[2]
}

fn cross(a: V3, b: V3) -> V3 {
    [
        a[1] * b[2] - a[2] * b[1],
        a[2] * b[0] - a[0] * b[2],
        a[0] * b[1] - a[1] * b[0],
    ]
}

fn unit(a: V3) -> V3 {
    let l = dot(a, a).sqrt();
    if l > 0.0 { a.map(|c| c / l) } else { [0.0; 3] }
}

/// A mesh laid out over a lightmap by [`SceneMesh::unwrap`]: the mesh, its
/// vertices split where charts part, each vertex's second texture
/// coordinates on its chart, and the lightmap's size in texels.
#[derive(Debug, Clone, PartialEq)]
pub struct Unwrapped {
    pub mesh: SceneMesh,
    pub size: [u32; 2],
    /// The charts it was laid out in.
    pub charts: usize,
}

/// The texels around each chart, so a bilinear read stays on it.
pub(crate) const GUTTER: f32 = 2.0;

/// The cosine of the widest a triangle's normal may turn from its chart's.
const CONE: f32 = 0.5;

/// How many times a chart that folds or overlaps is halved before each of
/// its triangles is a chart of its own.
const MOST_SPLITS: u32 = 12;

/// The most texels a chart's overlap test looks at along a side.
const OVERLAP_SIDE: f32 = 1024.0;

/// A chart laid out: its triangles, and the point of the layout of each of
/// its positions, in the mesh's units.
struct Chart {
    tris: Vec<u32>,
    at: HashMap<u32, [f32; 2]>,
}

/// The mesh's triangles as the unwrap sees them: each one's corners'
/// positions' ids (alike positions one id), unit normal and area.
struct Faces<'a> {
    mesh: &'a SceneMesh,
    weld: Vec<u32>,
    normal: Vec<V3>,
    area: Vec<f32>,
    /// The triangles beside each edge, by its ends' ids.
    edges: HashMap<(u32, u32), Vec<u32>>,
}

impl SceneMesh {
    /// The mesh laid out over a lightmap of about a texel each `texel` of
    /// its own units (coarser where that would pass `most` texels a side,
    /// unless its charts' gutters alone do): its triangles grown into
    /// charts of neighbours (by position) whose normals keep within 60° of
    /// the chart's, each flattened keeping its angles and its area (a flat
    /// chart as it lies), halved where that folds or overlaps it, turned
    /// to its smallest box and packed with a gutter between.
    pub fn unwrap(&self, texel: f32, most: u32) -> Unwrapped {
        let faces = Faces::of(self);
        let texel = texel.max(1e-6);
        let mut charts = Vec::new();
        let mut queue: Vec<(Vec<u32>, u32)> = faces.charts().into_iter().map(|c| (c, 0)).collect();
        while let Some((tris, depth)) = queue.pop() {
            if let Some(chart) = faces.flatten(&tris, texel) {
                charts.push(chart);
            } else if depth >= MOST_SPLITS || tris.len() == 1 {
                for &t in &tris {
                    charts.push(faces.flatten(&[t], texel).unwrap_or_else(|| faces.alone(t)));
                }
            } else {
                for half in faces.halves(&tris) {
                    queue.push((half, depth + 1));
                }
            }
        }
        // Each chart turned to its smallest box, its points from the box's
        // low corner.
        let boxes: Vec<[f32; 2]> = charts.iter_mut().map(turn).collect();
        let most = most.max(8);
        let mut texel = texel;
        let mut tries = 0;
        let (places, size) = loop {
            let (places, size) = pack(&boxes, texel);
            let side = size[0].max(size[1]);
            // So many charts their gutters alone pass it: as small as it goes.
            tries += 1;
            if side <= most || tries == 32 {
                break (places, size);
            }
            texel *= side as f32 / most as f32 * 1.02;
        };
        // Each vertex split once a chart it is in.
        let mut vertices = Vec::new();
        let mut extras = Vec::new();
        let mut indices = Vec::with_capacity(self.indices.len());
        let mut seen: HashMap<(u32, u32), u32> = HashMap::new();
        for (c, chart) in charts.iter().enumerate() {
            let (at, turned) = places[c];
            let ext = boxes[c];
            for &t in &chart.tris {
                for k in 0..3 {
                    let v = self.indices[t as usize * 3 + k];
                    let i = *seen.entry((c as u32, v)).or_insert_with(|| {
                        let q = chart.at[&faces.weld[v as usize]];
                        // A turned chart's points a quarter turn about.
                        let q = if turned { [ext[1] - q[1], q[0]] } else { q };
                        let mut extra = self.extras[v as usize];
                        extra.uv1 = [
                            (q[0] / texel + at[0]) / size[0] as f32,
                            (q[1] / texel + at[1]) / size[1] as f32,
                        ];
                        vertices.push(self.vertices[v as usize]);
                        extras.push(extra);
                        vertices.len() as u32 - 1
                    });
                    indices.push(i);
                }
            }
        }
        Unwrapped {
            mesh: SceneMesh {
                vertices,
                extras,
                indices,
                lightmap: None,
                occlusion: None,
            },
            size,
            charts: charts.len(),
        }
    }
}

impl<'a> Faces<'a> {
    fn of(mesh: &'a SceneMesh) -> Faces<'a> {
        let mut ids: HashMap<[u32; 3], u32> = HashMap::new();
        let weld: Vec<u32> = mesh
            .vertices
            .iter()
            .map(|v| {
                let key = v.position.map(|c| (c + 0.0).to_bits());
                let next = ids.len() as u32;
                *ids.entry(key).or_insert(next)
            })
            .collect();
        let tris = mesh.indices.as_chunks::<3>().0;
        let mut normal = Vec::with_capacity(tris.len());
        let mut area = Vec::with_capacity(tris.len());
        let mut edges: HashMap<(u32, u32), Vec<u32>> = HashMap::new();
        for (i, t) in tris.iter().enumerate() {
            let p = t.map(|v| mesh.vertices[v as usize].position);
            let n = cross(sub(p[1], p[0]), sub(p[2], p[0]));
            area.push(0.5 * dot(n, n).sqrt());
            normal.push(unit(n));
            for k in 0..3 {
                let (a, b) = (weld[t[k] as usize], weld[t[(k + 1) % 3] as usize]);
                if a != b {
                    edges
                        .entry((a.min(b), a.max(b)))
                        .or_default()
                        .push(i as u32);
                }
            }
        }
        Faces {
            mesh,
            weld,
            normal,
            area,
            edges,
        }
    }

    fn corner(&self, t: u32, k: usize) -> u32 {
        self.mesh.indices[t as usize * 3 + k]
    }

    fn position(&self, t: u32, k: usize) -> V3 {
        self.mesh.vertices[self.corner(t, k) as usize].position
    }

    /// The triangles across `t`'s edges.
    fn beside(&self, t: u32) -> impl Iterator<Item = u32> + '_ {
        (0..3).flat_map(move |k| {
            let a = self.weld[self.corner(t, k) as usize];
            let b = self.weld[self.corner(t, (k + 1) % 3) as usize];
            self.edges
                .get(&(a.min(b), a.max(b)))
                .into_iter()
                .flatten()
                .copied()
                .filter(move |&u| u != t)
        })
    }

    /// The charts: from the largest triangle not yet in one, its neighbours
    /// taken nearest in normal first while they keep within [`CONE`] of the
    /// chart's mean normal so far.
    fn charts(&self) -> Vec<Vec<u32>> {
        let n = self.normal.len();
        let mut seeds: Vec<u32> = (0..n as u32).collect();
        seeds.sort_by(|&a, &b| {
            self.area[b as usize]
                .total_cmp(&self.area[a as usize])
                .then(a.cmp(&b))
        });
        let mut taken = vec![false; n];
        let mut charts = Vec::new();
        let mut heap = BinaryHeap::new();
        for seed in seeds {
            if taken[seed as usize] {
                continue;
            }
            let mut chart = Vec::new();
            let mut sum = [0.0f32; 3];
            heap.clear();
            heap.push(core::cmp::Reverse((0u32, seed)));
            while let Some(core::cmp::Reverse((_, t))) = heap.pop() {
                if taken[t as usize] {
                    continue;
                }
                let tn = self.normal[t as usize];
                let mean = unit(sum);
                if !chart.is_empty() && tn != [0.0; 3] && dot(tn, mean) < CONE {
                    continue;
                }
                taken[t as usize] = true;
                chart.push(t);
                let a = self.area[t as usize];
                sum = [sum[0] + tn[0] * a, sum[1] + tn[1] * a, sum[2] + tn[2] * a];
                let mean = unit(sum);
                for u in self.beside(t) {
                    if !taken[u as usize] {
                        let turn = 1.0 - dot(self.normal[u as usize], mean);
                        heap.push(core::cmp::Reverse((turn.max(0.0).to_bits(), u)));
                    }
                }
            }
            charts.push(chart);
        }
        charts
    }

    /// `tris` halved across the middle of their longest extent, each half
    /// in its parts joined by edges.
    fn halves(&self, tris: &[u32]) -> Vec<Vec<u32>> {
        let centre = |t: u32| {
            let p = [0, 1, 2].map(|k| self.position(t, k));
            [0, 1, 2].map(|i| (p[0][i] + p[1][i] + p[2][i]) / 3.0)
        };
        let (mut lo, mut hi) = ([f32::MAX; 3], [f32::MIN; 3]);
        for &t in tris {
            let c = centre(t);
            for i in 0..3 {
                lo[i] = lo[i].min(c[i]);
                hi[i] = hi[i].max(c[i]);
            }
        }
        let axis = (0..3)
            .max_by(|&a, &b| (hi[a] - lo[a]).total_cmp(&(hi[b] - lo[b])))
            .unwrap_or(0);
        let mut sorted = tris.to_vec();
        sorted.sort_by(|&a, &b| centre(a)[axis].total_cmp(&centre(b)[axis]).then(a.cmp(&b)));
        let (a, b) = sorted.split_at(sorted.len() / 2);
        let mut out = self.parts(a);
        out.extend(self.parts(b));
        out
    }

    /// `tris` in their parts joined by edges.
    fn parts(&self, tris: &[u32]) -> Vec<Vec<u32>> {
        let inside: HashMap<u32, usize> = tris.iter().enumerate().map(|(i, &t)| (t, i)).collect();
        let mut part = vec![usize::MAX; tris.len()];
        let mut out = Vec::new();
        for start in 0..tris.len() {
            if part[start] != usize::MAX {
                continue;
            }
            let id = out.len();
            let mut members = vec![tris[start]];
            part[start] = id;
            let mut k = 0;
            while k < members.len() {
                for u in self.beside(members[k]) {
                    if let Some(&j) = inside.get(&u)
                        && part[j] == usize::MAX
                    {
                        part[j] = id;
                        members.push(u);
                    }
                }
                k += 1;
            }
            out.push(members);
        }
        out
    }

    /// A triangle laid out alone, as it lies.
    fn alone(&self, t: u32) -> Chart {
        let p = [0, 1, 2].map(|k| self.position(t, k));
        let e1 = sub(p[1], p[0]);
        let x = unit(e1);
        let y = unit(cross(cross(e1, sub(p[2], p[0])), e1));
        let at = (0..3)
            .map(|k| {
                let d = sub(p[k], p[0]);
                (
                    self.weld[self.corner(t, k) as usize],
                    [dot(d, x), dot(d, y)],
                )
            })
            .collect();
        Chart { tris: vec![t], at }
    }

    /// The chart of `tris` flattened: projected along its mean normal,
    /// then (unless it is flat) the conformal map nearest it, pinned at
    /// the projection's two farthest points, scaled to the surface's area.
    /// `None` where both fold a triangle, or the layout overlaps itself at
    /// `texel`.
    fn flatten(&self, tris: &[u32], texel: f32) -> Option<Chart> {
        let mut sum = [0.0f32; 3];
        for &t in tris {
            let (n, a) = (self.normal[t as usize], self.area[t as usize]);
            sum = [sum[0] + n[0] * a, sum[1] + n[1] * a, sum[2] + n[2] * a];
        }
        let n = unit(sum);
        if n == [0.0; 3] {
            return None;
        }
        // Across and up the chart: for one facing along an axis, the
        // world's, so a wall or a floor lies square in the lightmap.
        let k = (0..3)
            .max_by(|&a, &b| n[a].abs().total_cmp(&n[b].abs()))
            .unwrap_or(1);
        let across = match (k, n[k] > 0.0) {
            (0, true) => [0.0, 0.0, -1.0],
            (0, false) => [0.0, 0.0, 1.0],
            (2, false) => [-1.0, 0.0, 0.0],
            _ => [1.0, 0.0, 0.0],
        };
        let x = unit(sub(across, n.map(|c| c * dot(across, n))));
        let y = cross(n, x);
        // The chart's positions, each a point to place.
        let mut index: HashMap<u32, usize> = HashMap::new();
        let mut points: Vec<V3> = Vec::new();
        let mut corners: Vec<[usize; 3]> = Vec::with_capacity(tris.len());
        for &t in tris {
            corners.push([0, 1, 2].map(|k| {
                let id = self.weld[self.corner(t, k) as usize];
                *index.entry(id).or_insert_with(|| {
                    points.push(self.position(t, k));
                    points.len() - 1
                })
            }));
        }
        let projected: Vec<[f64; 2]> = points
            .iter()
            .map(|&p| [f64::from(dot(p, x)), f64::from(dot(p, y))])
            .collect();
        let live: Vec<bool> = tris
            .iter()
            .map(|&t| self.area[t as usize] > 1e-12)
            .collect();
        let folds = |q: &[[f64; 2]]| {
            corners.iter().zip(&live).any(|(c, &live)| {
                let (a, b, d) = (q[c[0]], q[c[1]], q[c[2]]);
                live && (b[0] - a[0]) * (d[1] - a[1]) - (b[1] - a[1]) * (d[0] - a[0]) <= 0.0
            })
        };
        let flat = tris.iter().all(|&t| {
            self.normal[t as usize] == [0.0; 3] || dot(self.normal[t as usize], n) > 0.99999
        });
        let mut layout = if flat {
            projected.clone()
        } else {
            conformal(&points, &corners, &live, &projected)
        };
        if folds(&layout) {
            if folds(&projected) {
                return None;
            }
            layout = projected;
        }
        // Its area the surface's.
        let (mut a3, mut a2) = (0.0f64, 0.0f64);
        for (c, &t) in corners.iter().zip(tris) {
            let (a, b, d) = (layout[c[0]], layout[c[1]], layout[c[2]]);
            a2 += 0.5 * ((b[0] - a[0]) * (d[1] - a[1]) - (b[1] - a[1]) * (d[0] - a[0]));
            a3 += f64::from(self.area[t as usize]);
        }
        let s = if a2 > 0.0 { (a3 / a2).sqrt() } else { 1.0 };
        let layout: Vec<[f32; 2]> = layout
            .iter()
            .map(|q| [(q[0] * s) as f32, (q[1] * s) as f32])
            .collect();
        if overlaps(&layout, &corners, texel) {
            return None;
        }
        let at = index.into_iter().map(|(id, i)| (id, layout[i])).collect();
        Some(Chart {
            tris: tris.to_vec(),
            at,
        })
    }
}

/// The least-squares conformal map of the triangles `corners` over
/// `points`, from `start`, its two points farthest apart along its longer
/// side pinned where `start` has them; conjugate gradients on the normal
/// equations (preconditioned by their diagonal), each triangle's two rows
/// weighed by its area.
fn conformal(
    points: &[V3],
    corners: &[[usize; 3]],
    live: &[bool],
    start: &[[f64; 2]],
) -> Vec<[f64; 2]> {
    let n = points.len();
    // Each triangle's corners in its own plane, as complex weights.
    let mut rows: Vec<([usize; 3], [[f64; 2]; 3])> = Vec::with_capacity(corners.len());
    for (c, &live) in corners.iter().zip(live) {
        if !live {
            continue;
        }
        let p = c.map(|i| points[i]);
        let e1 = sub(p[1], p[0]);
        let e2 = sub(p[2], p[0]);
        let l1 = dot(e1, e1).sqrt();
        let normal = cross(e1, e2);
        let twice = dot(normal, normal).sqrt();
        if l1 <= 0.0 || twice <= 0.0 {
            continue;
        }
        let q = [
            [0.0, 0.0],
            [f64::from(l1), 0.0],
            [f64::from(dot(e2, e1) / l1), f64::from(twice / l1)],
        ];
        let k = 1.0 / f64::from(twice).sqrt();
        let w = |a: usize, b: usize| [(q[a][0] - q[b][0]) * k, (q[a][1] - q[b][1]) * k];
        rows.push((*c, [w(2, 1), w(0, 2), w(1, 0)]));
    }
    // The pins: along the projection's longer side, its least and most.
    let (mut lo, mut hi) = ([f64::MAX; 2], [f64::MIN; 2]);
    for q in start {
        for k in 0..2 {
            lo[k] = lo[k].min(q[k]);
            hi[k] = hi[k].max(q[k]);
        }
    }
    let axis = usize::from(hi[1] - lo[1] > hi[0] - lo[0]);
    let first = (0..n)
        .min_by(|&a, &b| start[a][axis].total_cmp(&start[b][axis]))
        .unwrap_or(0);
    let last = (0..n)
        .max_by(|&a, &b| start[a][axis].total_cmp(&start[b][axis]))
        .unwrap_or(0);
    if first == last {
        return start.to_vec();
    }
    let pinned = |i: usize| i == first || i == last;
    // `out` = AᵀA `x`, the pins' rows left out.
    let apply = |x: &[[f64; 2]], out: &mut [[f64; 2]]| {
        out.fill([0.0; 2]);
        for (c, w) in &rows {
            let (mut re, mut im) = (0.0, 0.0);
            for j in 0..3 {
                let u = x[c[j]];
                re += w[j][0] * u[0] - w[j][1] * u[1];
                im += w[j][1] * u[0] + w[j][0] * u[1];
            }
            for j in 0..3 {
                let o = &mut out[c[j]];
                o[0] += w[j][0] * re + w[j][1] * im;
                o[1] += -w[j][1] * re + w[j][0] * im;
            }
        }
        out[first] = [0.0; 2];
        out[last] = [0.0; 2];
    };
    let dot2 = |a: &[[f64; 2]], b: &[[f64; 2]]| -> f64 {
        a.iter()
            .zip(b)
            .map(|(a, b)| a[0] * b[0] + a[1] * b[1])
            .sum()
    };
    // Each point's diagonal of AᵀA (alike for its two coordinates), the
    // preconditioner.
    let mut diagonal = vec![0.0f64; n];
    for (c, w) in &rows {
        for j in 0..3 {
            diagonal[c[j]] += w[j][0] * w[j][0] + w[j][1] * w[j][1];
        }
    }
    let inverse: Vec<f64> = diagonal
        .iter()
        .enumerate()
        .map(|(i, &d)| if pinned(i) || d <= 0.0 { 0.0 } else { 1.0 / d })
        .collect();
    let mut x = start.to_vec();
    let mut r = vec![[0.0; 2]; n];
    apply(&x, &mut r);
    for v in &mut r {
        *v = [-v[0], -v[1]];
    }
    let precondition = |r: &[[f64; 2]], z: &mut Vec<[f64; 2]>| {
        z.clear();
        z.extend(r.iter().zip(&inverse).map(|(v, k)| [v[0] * k, v[1] * k]));
    };
    let mut z = Vec::with_capacity(n);
    precondition(&r, &mut z);
    let mut p = z.clone();
    let mut ap = vec![[0.0; 2]; n];
    let mut rz = dot2(&r, &z);
    let goal = dot2(&r, &r) * 1e-10;
    // Stopped short of the conformal map: from the projection, the steps
    // first even out its angles, while the last ones mostly trade its
    // texels' evenness for theirs.
    let most = (n / 2).clamp(50, 400);
    for _ in 0..most {
        if dot2(&r, &r) <= goal || rz == 0.0 {
            break;
        }
        apply(&p, &mut ap);
        let pap = dot2(&p, &ap);
        if pap <= 0.0 {
            break;
        }
        let alpha = rz / pap;
        for i in 0..n {
            if pinned(i) {
                continue;
            }
            x[i][0] += alpha * p[i][0];
            x[i][1] += alpha * p[i][1];
            r[i][0] -= alpha * ap[i][0];
            r[i][1] -= alpha * ap[i][1];
        }
        precondition(&r, &mut z);
        let next = dot2(&r, &z);
        let beta = next / rz;
        rz = next;
        for i in 0..n {
            p[i] = if pinned(i) {
                [0.0; 2]
            } else {
                [z[i][0] + beta * p[i][0], z[i][1] + beta * p[i][1]]
            };
        }
    }
    if x.iter().any(|q| !q[0].is_finite() || !q[1].is_finite()) {
        return start.to_vec();
    }
    x
}

/// Whether two of the triangles `corners` over `layout` cover one point
/// of a grid of `texel` (or as fine as [`OVERLAP_SIDE`] a side allows).
fn overlaps(layout: &[[f32; 2]], corners: &[[usize; 3]], texel: f32) -> bool {
    if corners.len() < 2 {
        return false;
    }
    let (mut lo, mut hi) = ([f32::MAX; 2], [f32::MIN; 2]);
    for q in layout {
        for k in 0..2 {
            lo[k] = lo[k].min(q[k]);
            hi[k] = hi[k].max(q[k]);
        }
    }
    let step = texel.max((hi[0] - lo[0]).max(hi[1] - lo[1]) / OVERLAP_SIDE);
    let w = ((hi[0] - lo[0]) / step).ceil() as usize + 1;
    let h = ((hi[1] - lo[1]) / step).ceil() as usize + 1;
    let mut owner = vec![u32::MAX; w * h];
    for (t, c) in corners.iter().enumerate() {
        let q = c.map(|i| [(layout[i][0] - lo[0]) / step, (layout[i][1] - lo[1]) / step]);
        let area =
            (q[1][0] - q[0][0]) * (q[2][1] - q[0][1]) - (q[1][1] - q[0][1]) * (q[2][0] - q[0][0]);
        if area.abs() < 1e-12 {
            continue;
        }
        let x0 = q
            .iter()
            .map(|v| v[0])
            .fold(f32::MAX, f32::min)
            .floor()
            .max(0.0) as usize;
        let x1 = (q.iter().map(|v| v[0]).fold(f32::MIN, f32::max).ceil() as usize).min(w);
        let y0 = q
            .iter()
            .map(|v| v[1])
            .fold(f32::MAX, f32::min)
            .floor()
            .max(0.0) as usize;
        let y1 = (q.iter().map(|v| v[1]).fold(f32::MIN, f32::max).ceil() as usize).min(h);
        for y in y0..y1 {
            for x in x0..x1 {
                let (px, py) = (x as f32 + 0.5, y as f32 + 0.5);
                let e = |a: [f32; 2], b: [f32; 2]| {
                    ((b[0] - a[0]) * (py - a[1]) - (b[1] - a[1]) * (px - a[0])) / area
                };
                if e(q[0], q[1]) > 1e-4 && e(q[1], q[2]) > 1e-4 && e(q[2], q[0]) > 1e-4 {
                    let cell = &mut owner[y * w + x];
                    if *cell != u32::MAX && *cell != t as u32 {
                        return true;
                    }
                    *cell = t as u32;
                }
            }
        }
    }
    false
}

/// `chart` turned to the smallest box about it (of those along an edge of
/// its hull, the least turned of the smallest), its points moved so the
/// box's low corner is the origin; the box's size.
fn turn(chart: &mut Chart) -> [f32; 2] {
    let points: Vec<[f32; 2]> = chart.at.values().copied().collect();
    let hull = hull(points);
    // Area, then the turn's sine and cosine.
    let mut best = (f32::MAX, 0.0f32, 1.0f32);
    for i in 0..hull.len() {
        let (a, b) = (hull[i], hull[(i + 1) % hull.len()]);
        let (dx, dy) = (b[0] - a[0], b[1] - a[1]);
        if dx == 0.0 && dy == 0.0 {
            continue;
        }
        // The edge's angle folded to within an eighth turn of an axis.
        let quarter = core::f32::consts::FRAC_PI_2;
        let mut angle = dy.atan2(dx).rem_euclid(quarter);
        if angle > quarter * 0.5 {
            angle -= quarter;
        }
        let (s, c) = angle.sin_cos();
        let (mut lo, mut hi) = ([f32::MAX; 2], [f32::MIN; 2]);
        for p in &hull {
            let q = [p[0] * c + p[1] * s, -p[0] * s + p[1] * c];
            for k in 0..2 {
                lo[k] = lo[k].min(q[k]);
                hi[k] = hi[k].max(q[k]);
            }
        }
        let area = (hi[0] - lo[0]) * (hi[1] - lo[1]);
        if area < best.0 * (1.0 - 1e-4) || (area <= best.0 * (1.0 + 1e-4) && s.abs() < best.1.abs())
        {
            best = (area, s, c);
        }
    }
    let (_, s, c) = best;
    let (mut lo, mut hi) = ([f32::MAX; 2], [f32::MIN; 2]);
    for q in chart.at.values_mut() {
        *q = [q[0] * c + q[1] * s, -q[0] * s + q[1] * c];
        for k in 0..2 {
            lo[k] = lo[k].min(q[k]);
            hi[k] = hi[k].max(q[k]);
        }
    }
    for q in chart.at.values_mut() {
        *q = [q[0] - lo[0], q[1] - lo[1]];
    }
    [hi[0] - lo[0], hi[1] - lo[1]]
}

/// The convex hull of `points`, counter-clockwise.
fn hull(mut points: Vec<[f32; 2]>) -> Vec<[f32; 2]> {
    points.sort_by(|a, b| a[0].total_cmp(&b[0]).then(a[1].total_cmp(&b[1])));
    points.dedup();
    if points.len() < 3 {
        return points;
    }
    let turn = |o: [f32; 2], a: [f32; 2], b: [f32; 2]| {
        (a[0] - o[0]) * (b[1] - o[1]) - (a[1] - o[1]) * (b[0] - o[0])
    };
    let mut out: Vec<[f32; 2]> = Vec::with_capacity(points.len() * 2);
    for pass in 0..2 {
        let start = out.len();
        let walk = |p: [f32; 2], out: &mut Vec<[f32; 2]>| {
            while out.len() >= start + 2 && turn(out[out.len() - 2], out[out.len() - 1], p) <= 0.0 {
                out.pop();
            }
            out.push(p);
        };
        if pass == 0 {
            for &p in &points {
                walk(p, &mut out);
            }
        } else {
            for &p in points.iter().rev() {
                walk(p, &mut out);
            }
        }
        out.pop();
    }
    out
}

/// Where each chart of the sizes `boxes` lands at `texel` units a texel, in
/// texels (its box's low corner, past the gutter), and whether it is turned
/// a quarter; and the size they take. Against a skyline, widest first, each
/// where it rises least (turned where that rises less), the width about the
/// root of their area.
fn pack(boxes: &[[f32; 2]], texel: f32) -> (Vec<([f32; 2], bool)>, [u32; 2]) {
    let sizes: Vec<[u32; 2]> = boxes
        .iter()
        .map(|b| b.map(|s| (s / texel).ceil() as u32 + 1 + 2 * GUTTER as u32))
        .collect();
    let area: u64 = sizes
        .iter()
        .map(|s| u64::from(s[0]) * u64::from(s[1]))
        .sum();
    let narrowest = sizes.iter().map(|s| s[0].min(s[1])).max().unwrap_or(1);
    let width = ((area as f64 * 1.05).sqrt().ceil() as u32).max(narrowest);
    let mut order: Vec<usize> = (0..sizes.len()).collect();
    order.sort_by(|&a, &b| {
        let (sa, sb) = (sizes[a], sizes[b]);
        sb[0]
            .max(sb[1])
            .cmp(&sa[0].max(sa[1]))
            .then((sb[0] * sb[1]).cmp(&(sa[0] * sa[1])))
            .then(a.cmp(&b))
    });
    // The skyline: runs of `(x, top, width)`, left to right.
    let mut sky: Vec<(u32, u32, u32)> = vec![(0, 0, width)];
    let mut places = vec![([0.0; 2], false); sizes.len()];
    let mut height = 0;
    for i in order {
        let mut best: Option<(u32, u32, usize, bool)> = None;
        for turned in [false, true] {
            let [w, h] = if turned {
                [sizes[i][1], sizes[i][0]]
            } else {
                sizes[i]
            };
            if w > width || (turned && sizes[i][0] == sizes[i][1]) {
                continue;
            }
            for start in 0..sky.len() {
                let x = sky[start].0;
                if x + w > width {
                    break;
                }
                // The highest run under it.
                let mut top = 0;
                let mut k = start;
                while k < sky.len() && sky[k].0 < x + w {
                    top = top.max(sky[k].1);
                    k += 1;
                }
                let rise = top + h;
                if best.is_none_or(|b| rise < b.0 || (rise == b.0 && x < b.1)) {
                    best = Some((rise, x, start, turned));
                }
            }
        }
        let Some((rise, x, _, turned)) = best else {
            continue;
        };
        let [w, h] = if turned {
            [sizes[i][1], sizes[i][0]]
        } else {
            sizes[i]
        };
        let y = rise - h;
        places[i] = ([x as f32 + GUTTER + 0.5, y as f32 + GUTTER + 0.5], turned);
        height = height.max(rise);
        // The skyline raised over `x..x + w`.
        let mut next = Vec::with_capacity(sky.len() + 2);
        for &(sx, top, sw) in &sky {
            let end = sx + sw;
            if end <= x || sx >= x + w {
                next.push((sx, top, sw));
                continue;
            }
            if sx < x {
                next.push((sx, top, x - sx));
            }
            if end > x + w {
                next.push((x + w, top, end - x - w));
            }
        }
        next.push((x, rise, w));
        next.sort_by_key(|r| r.0);
        // Alike neighbours merged.
        sky.clear();
        for r in next {
            match sky.last_mut() {
                Some(last) if last.1 == r.1 && last.0 + last.2 == r.0 => last.2 += r.2,
                _ => sky.push(r),
            }
        }
    }
    (places, [width.max(1), height.max(1)])
}

#[cfg(test)]
mod tests;
