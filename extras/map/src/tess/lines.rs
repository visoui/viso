//! Lines stroked into packed line meshes.
//!
//! A line is a strip of two vertices a station, one each side of it at the
//! width's edge plus half a point, each holding its signed offset across the
//! line and its distance along it; the line shader antialiases the sides
//! from the offset and cuts the dashes from the distance, so a dashed line
//! costs what a solid one does. Positions are quantized to unorm16 steps of
//! a frame around the lines a mesh holds, fine enough that a step is under
//! an eighth of a point at the zoom the tile is built for.

use std::sync::Arc;

use viso_render::{LineDash, LineMesh, LineVertex, Mesh, MeshVertex};

use super::clip::{self, Square};
use super::{AA, Cap, Join, LineStyle, SIMPLIFY, arc_steps, normalize, scale, simplify};

/// The finest a frame's step may be asked to be, in points.
const STEP: f32 = 1.0 / 8.0;

/// A vertex before its position is quantized.
#[derive(Debug, Clone, Copy)]
struct Loose {
    at: [f32; 2],
    vertex: LineVertex,
}

/// One stroked run: where its vertices and indices start, and the box of its
/// stations.
#[derive(Debug, Clone, Copy)]
struct Run {
    vertices: u32,
    indices: u32,
    lo: [f32; 2],
    hi: [f32; 2],
}

/// How the line being stroked looks, its vertices' shared fields.
#[derive(Debug, Clone, Copy)]
struct Look {
    color: [f32; 4],
    /// Half the width, points.
    half: f32,
    /// How far the strip reaches from the middle, points.
    outer: f32,
    /// Tile units a pattern unit.
    unit: f32,
    /// Tile units a point.
    units_per_point: f32,
    dash: LineDash,
    round: bool,
}

/// Packed line meshes being built, and the scratch the builder reuses.
#[derive(Debug, Default)]
pub struct LineBuilder {
    loose: Vec<Loose>,
    indices: Vec<u32>,
    runs: Vec<Run>,
    line: Vec<[f32; 2]>,
    scratch: Vec<[f32; 2]>,
    runs_scratch: Vec<Vec<[f32; 2]>>,
    along: Vec<f32>,
    /// The finest tile units a point any line built since the last finish
    /// was stroked at.
    finest: f32,
}

impl LineBuilder {
    /// An empty builder.
    pub fn new() -> Self {
        Self::default()
    }

    /// Whether nothing was stroked since the last finish.
    pub fn is_empty(&self) -> bool {
        self.indices.is_empty()
    }

    /// Stroke the polyline `line` (tile units), clipped to `square`.
    pub fn line(&mut self, line: &[[f32; 2]], square: Square, style: &LineStyle<'_>) {
        if style.width <= 0.0 || style.color[3] <= 0.0 {
            return;
        }
        let mut pts = std::mem::take(&mut self.line);
        simplify(line, SIMPLIFY * style.units_per_point, &mut pts);
        let mut scratch = std::mem::take(&mut self.scratch);
        let mut runs = std::mem::take(&mut self.runs_scratch);
        let mut used = 0;
        clip::clip_line(&pts, square, &mut scratch, |run| {
            if runs.len() <= used {
                runs.push(Vec::new());
            }
            runs[used].clear();
            runs[used].extend_from_slice(run);
            used += 1;
        });
        for run in &runs[..used] {
            self.stroke(run, style);
        }
        self.scratch = scratch;
        self.line = pts;
        self.runs_scratch = runs;
    }

    fn look(style: &LineStyle<'_>) -> (Look, f32) {
        let half = style.width / 2.0;
        let unit = style.width.max(1.0) * style.units_per_point;
        let (dash, shift) = dash_of(style.dashes, style.cap);
        (
            Look {
                color: style.color,
                half,
                outer: half.max(AA / 2.0) + AA / 2.0,
                unit,
                units_per_point: style.units_per_point,
                dash,
                round: style.cap == Cap::Round && !dash.is_solid(),
            },
            shift,
        )
    }

    fn push(&mut self, look: &Look, p: [f32; 2], extrude: [f32; 2], dist: f32, across: f32) -> u32 {
        self.push_colored(look, look.color, p, extrude, dist, across)
    }

    #[allow(clippy::too_many_arguments)]
    fn push_colored(
        &mut self,
        look: &Look,
        color: [f32; 4],
        p: [f32; 2],
        extrude: [f32; 2],
        dist: f32,
        across: f32,
    ) -> u32 {
        self.loose.push(Loose {
            at: p,
            vertex: LineVertex::new(
                [0, 0],
                extrude,
                color,
                dist,
                look.half,
                across,
                look.dash,
                look.round,
            ),
        });
        self.loose.len() as u32 - 1
    }

    /// A station at `p`: the vertices either side of unit normal `n`,
    /// pushed out by `k` (a miter's length), left first.
    fn station(&mut self, look: &Look, p: [f32; 2], n: [f32; 2], k: f32, dist: f32) -> [u32; 2] {
        let o = look.outer;
        let l = self.push(look, p, scale(n, o * k), dist, o);
        let r = self.push(look, p, scale(n, -o * k), dist, -o);
        [l, r]
    }

    fn strip(&mut self, a: [u32; 2], b: [u32; 2]) {
        self.indices.extend([a[0], b[0], b[1], a[0], b[1], a[1]]);
    }

    /// A fan about `p` from unit direction `from`, turning by `angle`.
    fn fan(&mut self, look: &Look, p: [f32; 2], from: [f32; 2], angle: f32, dist: f32) {
        let o = look.outer;
        let steps = arc_steps(o, angle);
        let center = self.push(look, p, [0.0, 0.0], dist, 0.0);
        let mut prev = None;
        for s in 0..=steps {
            let t = angle * s as f32 / steps as f32;
            let (sin, cos) = t.sin_cos();
            let d = [from[0] * cos - from[1] * sin, from[0] * sin + from[1] * cos];
            let rim = self.push(look, p, scale(d, o), dist, o);
            if let Some(prev) = prev {
                self.indices.extend([center, prev, rim]);
            }
            prev = Some(rim);
        }
    }

    /// A cap at `p` where the line runs along `d` (away from the line) with
    /// left normal `n`, joined to station `s` at distance `dist`; `sign` is
    /// which way along the line `d` points.
    #[allow(clippy::too_many_arguments)]
    fn cap(
        &mut self,
        look: &Look,
        p: [f32; 2],
        d: [f32; 2],
        n: [f32; 2],
        s: [u32; 2],
        cap: Cap,
        dist: f32,
        sign: f32,
    ) {
        let o = look.outer;
        // Points along the line in pattern units.
        let along = |points: f32| dist + sign * points * look.units_per_point / look.unit;
        match cap {
            Cap::Round => {
                let cross = n[0] * d[1] - n[1] * d[0];
                let angle = if cross >= 0.0 {
                    std::f32::consts::PI
                } else {
                    -std::f32::consts::PI
                };
                self.fan(look, p, n, angle, dist);
            }
            Cap::Butt | Cap::Square => {
                let reach = if cap == Cap::Square { look.half } else { 0.0 };
                let ends = if reach > 0.0 {
                    let push = scale(d, reach);
                    let at = along(reach);
                    let l = self.push(look, p, add(scale(n, o), push), at, o);
                    let r = self.push(look, p, add(scale(n, -o), push), at, -o);
                    self.strip(s, [l, r]);
                    [l, r]
                } else {
                    s
                };
                // The end's own fringe, a point past it, fading out.
                let push = scale(d, reach + AA);
                let at = along(reach + AA);
                let clear = [look.color[0], look.color[1], look.color[2], 0.0];
                let l = self.push_colored(look, clear, p, add(scale(n, o), push), at, o);
                let r = self.push_colored(look, clear, p, add(scale(n, -o), push), at, -o);
                self.strip(ends, [l, r]);
            }
        }
    }

    /// Stroke the deduplicated polyline `pts`.
    fn stroke(&mut self, pts: &[[f32; 2]], style: &LineStyle<'_>) {
        if pts.len() < 2 {
            return;
        }
        let dirs: Vec<[f32; 2]> = pts
            .windows(2)
            .filter_map(|w| normalize([w[1][0] - w[0][0], w[1][1] - w[0][1]]))
            .collect();
        if dirs.len() + 1 != pts.len() {
            return;
        }
        let (look, shift) = Self::look(style);
        self.finest = if self.finest > 0.0 {
            self.finest.min(style.units_per_point)
        } else {
            style.units_per_point
        };
        // Each station's distance along the line, in pattern units.
        self.along.clear();
        let mut d = shift;
        self.along.push(d);
        for w in pts.windows(2) {
            d += (w[1][0] - w[0][0]).hypot(w[1][1] - w[0][1]) / look.unit;
            self.along.push(d);
        }
        let run = Run {
            vertices: self.loose.len() as u32,
            indices: self.indices.len() as u32,
            lo: pts
                .iter()
                .fold([f32::MAX; 2], |m, p| [m[0].min(p[0]), m[1].min(p[1])]),
            hi: pts
                .iter()
                .fold([f32::MIN; 2], |m, p| [m[0].max(p[0]), m[1].max(p[1])]),
        };
        let left = |d: [f32; 2]| [-d[1], d[0]];
        let n0 = left(dirs[0]);
        let d0 = dirs[0];
        let a0 = self.along[0];
        let mut s = self.station(&look, pts[0], n0, 1.0, a0);
        self.cap(&look, pts[0], [-d0[0], -d0[1]], n0, s, style.cap, a0, -1.0);
        // Under four points wide a round join is indistinguishable from a
        // miter, which shares one station between the segments.
        let miter_limit = match style.join {
            Join::Miter => style.miter_limit.max(1.0),
            Join::Round if style.width < 4.0 => 2.0,
            Join::Bevel | Join::Round => 1.05,
        };
        for i in 1..pts.len() - 1 {
            let (da, db) = (dirs[i - 1], dirs[i]);
            let (na, nb) = (left(da), left(db));
            let p = pts[i];
            let at = self.along[i];
            let m = normalize(add(na, nb));
            let k = m.map(|m| 1.0 / (m[0] * nb[0] + m[1] * nb[1]).max(1e-6));
            match (m, k) {
                (Some(m), Some(k)) if k <= miter_limit => {
                    let next = self.station(&look, p, m, k, at);
                    self.strip(s, next);
                    s = next;
                }
                _ => {
                    let end = self.station(&look, p, na, 1.0, at);
                    self.strip(s, end);
                    let start = self.station(&look, p, nb, 1.0, at);
                    // The outer side is the one the line turns away from.
                    let cross = da[0] * db[1] - da[1] * db[0];
                    let (from, to) = if cross > 0.0 {
                        ([-na[0], -na[1]], [-nb[0], -nb[1]])
                    } else {
                        (na, nb)
                    };
                    if style.join == Join::Round {
                        let angle = (from[0] * to[1] - from[1] * to[0])
                            .atan2(from[0] * to[0] + from[1] * to[1]);
                        self.fan(&look, p, from, angle, at);
                    } else {
                        let o = look.outer;
                        let c = self.push(&look, p, [0.0, 0.0], at, 0.0);
                        let a = self.push(&look, p, scale(from, o), at, o);
                        let b = self.push(&look, p, scale(to, o), at, o);
                        self.indices.extend([c, a, b]);
                    }
                    s = start;
                }
            }
        }
        let last = pts.len() - 1;
        let dl = dirs[last - 1];
        let nl = left(dl);
        let at = self.along[last];
        let end = self.station(&look, pts[last], nl, 1.0, at);
        self.strip(s, end);
        self.cap(&look, pts[last], dl, nl, end, style.cap, at, 1.0);
        self.runs.push(run);
    }

    /// The lines stroked since the last finish, as line meshes in the order
    /// they were stroked, and the builder emptied for the next.
    pub fn finish(&mut self) -> Vec<LineMesh> {
        let mut out = Vec::new();
        if self.indices.is_empty() {
            self.clear();
            return out;
        }
        // A frame's extent at which its step is the finest asked for.
        let widest = 65535.0 * STEP * self.finest.max(1e-6);
        let n = self.runs.len();
        let mut first = 0;
        while first < n {
            let (mut lo, mut hi) = (self.runs[first].lo, self.runs[first].hi);
            let mut end = first + 1;
            while end < n {
                let r = self.runs[end];
                let l = [lo[0].min(r.lo[0]), lo[1].min(r.lo[1])];
                let h = [hi[0].max(r.hi[0]), hi[1].max(r.hi[1])];
                if (h[0] - l[0]).max(h[1] - l[1]) > widest {
                    break;
                }
                (lo, hi) = (l, h);
                end += 1;
            }
            let v0 = self.runs[first].vertices as usize;
            let i0 = self.runs[first].indices as usize;
            let (v1, i1) = match self.runs.get(end) {
                Some(r) => (r.vertices as usize, r.indices as usize),
                None => (self.loose.len(), self.indices.len()),
            };
            out.push(self.mesh(v0..v1, i0..i1, lo, hi));
            first = end;
        }
        self.clear();
        out
    }

    fn mesh(
        &self,
        vertices: std::ops::Range<usize>,
        indices: std::ops::Range<usize>,
        lo: [f32; 2],
        hi: [f32; 2],
    ) -> LineMesh {
        let frame = LineMesh::frame_over(lo, hi);
        let packed: Vec<LineVertex> = self.loose[vertices.clone()]
            .iter()
            .map(|l| {
                let [x, y] = LineMesh::quantize(frame, l.at);
                LineVertex {
                    pos: u32::from(x) | (u32::from(y) << 16),
                    ..l.vertex
                }
            })
            .collect();
        let base = vertices.start as u32;
        let idx: Vec<u32> = self.indices[indices].iter().map(|&i| i - base).collect();
        LineMesh::new(
            Arc::<[LineVertex]>::from(packed),
            Arc::<[u32]>::from(idx),
            frame,
        )
    }

    /// Drop what was stroked, keeping storage.
    pub fn clear(&mut self) {
        self.loose.clear();
        self.indices.clear();
        self.runs.clear();
        self.finest = 0.0;
    }
}

#[inline]
fn add(a: [f32; 2], b: [f32; 2]) -> [f32; 2] {
    [a[0] + b[0], a[1] + b[1]]
}

/// A style's dash lengths (in widths) as the pattern a vertex holds, and how
/// far along the pattern a line starts: square caps lengthen each dash by a
/// width and start half a width early; an odd count of lengths repeats.
fn dash_of(dashes: &[f32], cap: Cap) -> (LineDash, f32) {
    if dashes.len() < 2 {
        return (LineDash::SOLID, 0.0);
    }
    let mut lengths: Vec<f32> = dashes.iter().map(|d| d.max(0.0)).collect();
    if lengths.len() % 2 == 1 {
        lengths.extend_from_within(..);
    }
    lengths.truncate(4);
    if cap == Cap::Square {
        for (i, l) in lengths.iter_mut().enumerate() {
            *l = if i % 2 == 0 {
                *l + 1.0
            } else {
                (*l - 1.0).max(0.0)
            };
        }
        return (LineDash::new(&lengths), 0.5);
    }
    (LineDash::new(&lengths), 0.0)
}

/// A vertex of a line mesh unpacked, for cutting.
#[derive(Debug, Clone, Copy)]
struct Open {
    pos: [f32; 2],
    extrude: [f32; 2],
    color: [f32; 4],
    dist: f32,
    across: f32,
}

fn mix(a: Open, b: Open, t: f32) -> Open {
    let l = |x: f32, y: f32| x + (y - x) * t;
    Open {
        pos: [l(a.pos[0], b.pos[0]), l(a.pos[1], b.pos[1])],
        extrude: [l(a.extrude[0], b.extrude[0]), l(a.extrude[1], b.extrude[1])],
        color: std::array::from_fn(|i| l(a.color[i], b.color[i])),
        dist: l(a.dist, b.dist),
        across: l(a.across, b.across),
    }
}

/// `poly` cut where `f` crosses `at`: the part below and the part above.
fn split(poly: &[Open], f: impl Fn(&Open) -> f32, at: f32) -> (Vec<Open>, Vec<Open>) {
    let (mut below, mut above) = (Vec::new(), Vec::new());
    let n = poly.len();
    for i in 0..n {
        let (a, b) = (poly[i], poly[(i + 1) % n]);
        let (fa, fb) = (f(&a) - at, f(&b) - at);
        if fa <= 0.0 {
            below.push(a);
        }
        if fa >= 0.0 {
            above.push(a);
        }
        if (fa < 0.0 && fb > 0.0) || (fa > 0.0 && fb < 0.0) {
            let m = mix(a, b, fa / (fa - fb));
            below.push(m);
            above.push(m);
        }
    }
    (below, above)
}

/// `lines` as an ordinary mesh in the same units, for a reader that takes
/// [`MeshVertex`]es: each triangle cut where its coverage stops being
/// linear — down the line's middle and along the edge of its solid core — so
/// each piece's coverage is its vertices' `edge`, and, for a dashed line,
/// cut at its dash ends with the gaps left out.
pub fn to_mesh(lines: &LineMesh) -> Mesh {
    let mut vertices = Vec::new();
    let mut indices = Vec::new();
    let open = |v: &LineVertex| Open {
        pos: lines.position(v),
        extrude: v.extrude(),
        color: v.color(),
        dist: v.dist,
        across: v.across(),
    };
    let mut pieces: Vec<Vec<Open>> = Vec::new();
    let mut next: Vec<Vec<Open>> = Vec::new();
    for tri in lines.indices.as_chunks::<3>().0 {
        let first = &lines.vertices[tri[0] as usize];
        let half = first.half_width();
        let outer = half.max(AA / 2.0) + AA / 2.0;
        let core = half - AA / 2.0;
        let thin = (2.0 * half).min(1.0);
        let dash = first.dash();
        pieces.clear();
        pieces.push(
            tri.iter()
                .map(|&i| open(&lines.vertices[i as usize]))
                .collect(),
        );
        // Down the middle, then along each side's core.
        let mut cut = |pieces: &mut Vec<Vec<Open>>, f: &dyn Fn(&Open) -> f32, at: f32| {
            next.clear();
            for p in pieces.drain(..) {
                let (a, b) = split(&p, f, at);
                for q in [a, b] {
                    if q.len() >= 3 {
                        next.push(q);
                    }
                }
            }
            std::mem::swap(pieces, &mut next);
        };
        cut(&mut pieces, &|v| v.across, 0.0);
        if core > 0.0 {
            cut(&mut pieces, &|v| v.across.abs(), core);
        }
        if !dash.is_solid() {
            let lengths = dash.lengths();
            let period: f32 = lengths.iter().sum();
            let (lo, hi) = pieces
                .iter()
                .flatten()
                .fold((f32::MAX, f32::MIN), |(lo, hi), v| {
                    (lo.min(v.dist), hi.max(v.dist))
                });
            let mut start = (lo / period).floor() * period;
            while start <= hi {
                let mut at = start;
                for l in lengths {
                    at += l;
                    if at > lo && at < hi {
                        cut(&mut pieces, &|v| v.dist, at);
                    }
                }
                start += period;
            }
            pieces.retain(|p| {
                let mid = p.iter().map(|v| v.dist).sum::<f32>() / p.len() as f32;
                dash_outside(mid, lengths) <= 0.0
            });
        }
        for piece in &pieces {
            let base = vertices.len() as u32;
            for v in piece {
                let a = v.across.abs();
                let edge = if core > 0.0 {
                    ((outer - a) / AA).clamp(0.0, 1.0)
                } else {
                    ((outer - a) / outer).clamp(0.0, 1.0)
                };
                let mut color = v.color;
                color[3] *= thin;
                vertices.push(MeshVertex {
                    extrude: v.extrude,
                    ..MeshVertex::new(v.pos, color, edge)
                });
            }
            for i in 1..piece.len() as u32 - 1 {
                indices.extend([base, base + i, base + i + 1]);
            }
        }
    }
    Mesh::new(vertices, indices)
}

/// How far past the nearest dash of the pattern `lengths` the point `t`
/// lies, negative inside one, as the line shader measures it.
fn dash_outside(t: f32, lengths: [f32; 4]) -> f32 {
    let [d0, g0, d1, g1] = lengths;
    let period = (d0 + g0 + d1 + g1).max(1e-6);
    let p = t - (t / period).floor() * period;
    let o = d0 + g0;
    let mut s = (-p).max(p - d0).min((period - p).max(p - period - d0));
    if d1 > 0.0 {
        s = s.min(
            (o - p)
                .max(p - o - d1)
                .min((o - period - p).max(p + period - o - d1)),
        );
    }
    s
}

#[cfg(test)]
mod tests {
    use super::*;

    const SQ: Square = Square {
        lo: -256.0,
        hi: 4352.0,
    };

    fn style(width: f32, dashes: &'static [f32], cap: Cap) -> LineStyle<'static> {
        LineStyle {
            width,
            color: [0.2, 0.4, 0.6, 1.0],
            join: Join::Round,
            cap,
            miter_limit: 2.0,
            dashes,
            units_per_point: 8.0,
        }
    }

    fn valid(m: &LineMesh) {
        assert_eq!(m.indices.len() % 3, 0);
        assert!(m.indices.iter().all(|&i| (i as usize) < m.vertices.len()));
    }

    #[test]
    fn a_straight_line_is_two_vertices_a_station() {
        let mut b = LineBuilder::new();
        b.line(
            &[[0.0, 100.0], [800.0, 100.0], [1600.0, 100.0]],
            SQ,
            &style(4.0, &[], Cap::Butt),
        );
        let meshes = b.finish();
        assert_eq!(meshes.len(), 1);
        let m = &meshes[0];
        valid(m);
        // The middle point thinned away: two stations of two, and a fringe
        // pair at each end.
        assert_eq!(m.vertices.len(), 2 * 2 + 2 * 2);
        assert_eq!(m.indices.len(), 6 + 2 * 6);
        assert!(b.is_empty());
        // Positions come back within a step of where they were.
        for v in m.vertices.iter() {
            let p = m.position(v);
            assert!((p[1] - 100.0).abs() < 0.1, "{p:?}");
            assert!(v.half_width() == 2.0);
            assert!((v.across().abs() - 2.5).abs() < 1e-3);
        }
    }

    #[test]
    fn vertices_pack_and_unpack() {
        let frame = LineMesh::frame_over([-256.0, -256.0], [4352.0, 4352.0]);
        let q = LineMesh::quantize(frame, [1234.5, 4000.25]);
        let m = LineMesh::new(Vec::<LineVertex>::new(), Vec::<u32>::new(), frame);
        let v = LineVertex::new(
            q,
            [-3.25, 1.5],
            [0.25, 0.5, 1.0, 0.75],
            17.5,
            2.5,
            -3.0,
            LineDash::new(&[3.0, 2.0]),
            true,
        );
        assert_eq!(std::mem::size_of::<LineVertex>(), 24);
        let p = m.position(&v);
        assert!(
            (p[0] - 1234.5).abs() < 0.04 && (p[1] - 4000.25).abs() < 0.04,
            "{p:?}"
        );
        assert_eq!(v.extrude(), [-3.25, 1.5]);
        let c = v.color();
        for (a, b) in c.iter().zip([0.25, 0.5, 1.0, 0.75]) {
            assert!((a - b).abs() < 0.01, "{c:?}");
        }
        assert_eq!(v.dist, 17.5);
        assert_eq!(v.half_width(), 2.5);
        assert_eq!(v.across(), -3.0);
        assert!(v.round_ends());
        assert_eq!(v.dash().lengths(), [3.0, 2.0, 0.0, 0.0]);
        assert!(LineDash::new(&[0.0, 2.0]).is_solid());
        assert!(LineDash::new(&[2.0]).is_solid());
    }

    #[test]
    fn distance_runs_on_across_joins_in_pattern_units() {
        let mut b = LineBuilder::new();
        // Width 2 at 8 units a point: a pattern unit is 16 tile units.
        let pts = [[0.0, 0.0], [160.0, 0.0], [160.0, 320.0]];
        b.line(&pts, SQ, &style(2.0, &[3.0, 2.0], Cap::Butt));
        let m = &b.finish()[0];
        let at_corner: Vec<f32> = m
            .vertices
            .iter()
            .filter(|v| {
                let p = m.position(v);
                (p[0] - 160.0).abs() < 0.1 && p[1].abs() < 0.1
            })
            .map(|v| v.dist)
            .collect();
        assert!(!at_corner.is_empty());
        assert!(
            at_corner.iter().all(|&d| (d - 10.0).abs() < 1e-4),
            "{at_corner:?}"
        );
        let end = m.vertices.iter().map(|v| v.dist).fold(f32::MIN, f32::max);
        // 30 units along, and the fringe a point past (half a unit).
        assert!((end - 30.5).abs() < 1e-3, "{end}");
        assert!(
            m.vertices
                .iter()
                .all(|v| v.dash().lengths() == [3.0, 2.0, 0.0, 0.0])
        );
    }

    #[test]
    fn square_dashes_lengthen_and_start_early() {
        assert_eq!(
            dash_of(&[3.0, 2.0], Cap::Square).0.lengths(),
            [4.0, 1.0, 0.0, 0.0]
        );
        assert_eq!(dash_of(&[3.0, 2.0], Cap::Square).1, 0.5);
        assert_eq!(
            dash_of(&[1.0, 2.0, 3.0], Cap::Butt).0.lengths(),
            [1.0, 2.0, 3.0, 1.0]
        );
        assert!(dash_of(&[2.0, 1.0], Cap::Square).0.is_solid());
    }

    #[test]
    fn deep_zoom_frames_split_to_keep_their_step_fine() {
        let mut b = LineBuilder::new();
        let mut st = style(4.0, &[], Cap::Butt);
        // A sixteenth of a unit a point: a frame spans at most 512 units.
        st.units_per_point = 1.0 / 16.0;
        b.line(&[[0.0, 10.0], [100.0, 10.0]], SQ, &st);
        b.line(&[[3000.0, 10.0], [3100.0, 10.0]], SQ, &st);
        b.line(&[[3050.0, 20.0], [3150.0, 20.0]], SQ, &st);
        let meshes = b.finish();
        assert_eq!(meshes.len(), 2);
        assert!(meshes[0].frame.scale[0] * 65535.0 <= 512.0);
        for m in &meshes {
            valid(m);
        }
    }

    #[test]
    fn unpacked_lines_keep_their_dashes_and_coverage() {
        let mut b = LineBuilder::new();
        b.line(
            &[[0.0, 0.0], [800.0, 0.0]],
            SQ,
            &style(4.0, &[1.0, 1.0], Cap::Butt),
        );
        let m = to_mesh(&b.finish()[0]);
        assert_eq!(m.indices.len() % 3, 0);
        // Pattern units are 32 tile units: the gaps' middles are left out.
        let mids = m.vertices.iter().filter(|v| {
            let x = v.pos[0].rem_euclid(64.0);
            x > 40.0 && x < 56.0
        });
        assert_eq!(mids.count(), 0);
        assert!(m.vertices.iter().any(|v| v.edge == 1.0));
        assert!(m.vertices.iter().any(|v| v.edge == 0.0));
    }
}
