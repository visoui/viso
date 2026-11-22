//! Area operations on paths: union, intersection, difference and exclusive
//! or of two filled outlines, and an outline grown or shrunk by a distance.
//!
//! Both outlines are flattened within a tolerance and snapped to a grid of
//! [`GRID`] steps a point, so every vertex is exact. Every edge is split
//! where it meets another (crossings, a vertex touching an edge, a shared
//! run), which leaves edges that meet only at their ends. Each edge then
//! keeps or drops by what lies either side of it: the winding of each
//! outline just left and just right of its middle, read by the outline's
//! fill rule, and the operation of the two. An edge with the result inside
//! on one side only is kept, turned so the inside is on its left, and the
//! kept edges are linked into closed loops, turning as sharply toward the
//! inside as they can at each vertex, so touching pieces come out as loops
//! of their own.
//! The result fills alike under either rule: its loops never cross, outer
//! ones run counterclockwise in a y-down space and holes the other way.
//!
//! Growing an outline is the union of it and a band round every edge (a
//! quad each side, the joins filled round, mitered or beveled); shrinking it
//! is the outline less those bands. Curves come out as their flattened
//! polygons.

use std::collections::HashMap;

use super::FillRule;
use crate::primitive::{LineCap, PathCmd, Point, flatten_polylines, flatten_subpaths};

/// Grid steps a point: vertices snap to 1/256 point.
const GRID: f64 = 256.0;

/// An operation on two filled outlines.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum BoolOp {
    /// What either covers.
    Union,
    /// What both cover.
    Intersect,
    /// What the first covers and the second does not.
    Difference,
    /// What exactly one covers.
    Xor,
}

impl BoolOp {
    fn keeps(self, a: bool, b: bool) -> bool {
        match self {
            BoolOp::Union => a || b,
            BoolOp::Intersect => a && b,
            BoolOp::Difference => a && !b,
            BoolOp::Xor => a != b,
        }
    }
}

/// How a grown or shrunk outline turns its corners.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum OffsetJoin {
    /// An arc round the corner.
    Round,
    /// A straight cut across it.
    Bevel,
    /// The two sides run on to meet, cut as a bevel where they would reach
    /// farther than `limit` times the distance.
    Miter(f32),
}

/// A vertex on the grid.
type P = (i64, i64);

fn snap(p: Point) -> P {
    (
        (f64::from(p.x) * GRID).round() as i64,
        (f64::from(p.y) * GRID).round() as i64,
    )
}

fn unsnap((x, y): P) -> Point {
    Point::new((x as f64 / GRID) as f32, (y as f64 / GRID) as f32)
}

/// An edge of one of the two outlines (`b` false for the first).
#[derive(Debug, Clone, Copy)]
struct Edge {
    from: P,
    to: P,
    b: bool,
}

/// The edges of the closed polygons of `cmds`, flattened within `tolerance`.
fn edges_of(cmds: &[PathCmd], tolerance: f32, b: bool, out: &mut Vec<Edge>) {
    for line in flatten_polylines(cmds, tolerance) {
        let points: Vec<P> = line.into_iter().map(snap).collect();
        let n = points.len();
        if n < 3 {
            continue;
        }
        for i in 0..n {
            let (from, to) = (points[i], points[(i + 1) % n]);
            if from != to {
                out.push(Edge { from, to, b });
            }
        }
    }
}

/// Where segment `a` meets segment `b`: the grid points of each to split
/// at (a crossing, an end of one on the other, or the ends of a shared
/// run).
fn meet(a: (P, P), b: (P, P), on_a: &mut Vec<P>, on_b: &mut Vec<P>) {
    let (p, p2) = a;
    let (q, q2) = b;
    let r = ((p2.0 - p.0) as f64, (p2.1 - p.1) as f64);
    let s = ((q2.0 - q.0) as f64, (q2.1 - q.1) as f64);
    let qp = ((q.0 - p.0) as f64, (q.1 - p.1) as f64);
    let cross = |u: (f64, f64), v: (f64, f64)| u.0 * v.1 - u.1 * v.0;
    let rxs = cross(r, s);
    let on = |x: P, (u, v): (P, P)| {
        // Whether grid point `x` lies on segment `u v`, strictly inside.
        let c =
            (v.0 - u.0) as i128 * (x.1 - u.1) as i128 - (v.1 - u.1) as i128 * (x.0 - u.0) as i128;
        if c != 0 || x == u || x == v {
            return false;
        }
        let dot =
            (x.0 - u.0) as i128 * (v.0 - u.0) as i128 + (x.1 - u.1) as i128 * (v.1 - u.1) as i128;
        let len =
            (v.0 - u.0) as i128 * (v.0 - u.0) as i128 + (v.1 - u.1) as i128 * (v.1 - u.1) as i128;
        dot > 0 && dot < len
    };
    if rxs == 0.0 {
        // Parallel: a shared run splits each at the other's ends on it.
        for x in [q, q2] {
            if on(x, a) {
                on_a.push(x);
            }
        }
        for x in [p, p2] {
            if on(x, b) {
                on_b.push(x);
            }
        }
        return;
    }
    let t = cross(qp, s) / rxs;
    let u = cross(qp, r) / rxs;
    if !(0.0..=1.0).contains(&t) || !(0.0..=1.0).contains(&u) {
        return;
    }
    let x = (
        (p.0 as f64 + t * r.0).round() as i64,
        (p.1 as f64 + t * r.1).round() as i64,
    );
    if x != p && x != p2 {
        on_a.push(x);
    }
    if x != q && x != q2 {
        on_b.push(x);
    }
}

/// `edges` split wherever two meet, so the pieces meet only at their ends.
/// A crossing rounded to the grid can land on a third edge, so the pieces
/// are split again until none is (a pass or two).
fn split(edges: &[Edge]) -> Vec<Edge> {
    let mut pieces = split_once(edges);
    for _ in 0..3 {
        let again = split_once(&pieces);
        if again.len() == pieces.len() {
            break;
        }
        pieces = again;
    }
    pieces
}

/// `edges` split once wherever two meet.
fn split_once(edges: &[Edge]) -> Vec<Edge> {
    let n = edges.len();
    let mut cuts: Vec<Vec<P>> = vec![Vec::new(); n];
    // Swept by their left ends: a pair is looked at only while their x
    // ranges overlap.
    let lo = |e: &Edge| e.from.0.min(e.to.0);
    let hi = |e: &Edge| e.from.0.max(e.to.0);
    let mut order: Vec<usize> = (0..n).collect();
    order.sort_unstable_by_key(|&i| lo(&edges[i]));
    let (mut on_a, mut on_b) = (Vec::new(), Vec::new());
    for (k, &i) in order.iter().enumerate() {
        let a = edges[i];
        let (ay0, ay1) = (a.from.1.min(a.to.1), a.from.1.max(a.to.1));
        for &j in &order[k + 1..] {
            let b = edges[j];
            if lo(&b) > hi(&a) {
                break;
            }
            let (by0, by1) = (b.from.1.min(b.to.1), b.from.1.max(b.to.1));
            if by0 > ay1 || by1 < ay0 {
                continue;
            }
            on_a.clear();
            on_b.clear();
            meet((a.from, a.to), (b.from, b.to), &mut on_a, &mut on_b);
            cuts[i].extend_from_slice(&on_a);
            cuts[j].extend_from_slice(&on_b);
        }
    }
    let mut out = Vec::with_capacity(n * 2);
    for (e, mut at) in edges.iter().zip(cuts) {
        if at.is_empty() {
            out.push(*e);
            continue;
        }
        let d = (e.to.0 - e.from.0, e.to.1 - e.from.1);
        let along =
            |x: &P| (x.0 - e.from.0) as i128 * d.0 as i128 + (x.1 - e.from.1) as i128 * d.1 as i128;
        at.sort_unstable_by_key(along);
        at.dedup();
        let mut from = e.from;
        for x in at.into_iter().chain(Some(e.to)) {
            if x != from {
                out.push(Edge {
                    from,
                    to: x,
                    b: e.b,
                });
                from = x;
            }
        }
    }
    out
}

/// The edges by horizontal band, for winding reads that look only at those
/// a band spans.
struct Bands {
    y0: f64,
    step: f64,
    rows: Vec<Vec<usize>>,
}

impl Bands {
    fn new(edges: &[Edge]) -> Bands {
        let (mut y0, mut y1) = (i64::MAX, i64::MIN);
        for e in edges {
            y0 = y0.min(e.from.1.min(e.to.1));
            y1 = y1.max(e.from.1.max(e.to.1));
        }
        let count = ((edges.len() as f64).sqrt().ceil() as usize).clamp(1, 1024);
        let span = (y1 - y0).max(1) as f64;
        let step = span / count as f64;
        let mut rows = vec![Vec::new(); count];
        for (i, e) in edges.iter().enumerate() {
            let (a, b) = (e.from.1.min(e.to.1) as f64, e.from.1.max(e.to.1) as f64);
            let r0 = (((a - y0 as f64) / step).floor() as usize).min(count - 1);
            let r1 = (((b - y0 as f64) / step).floor() as usize).min(count - 1);
            for row in &mut rows[r0..=r1] {
                row.push(i);
            }
        }
        Bands {
            y0: y0 as f64,
            step,
            rows,
        }
    }

    /// The winding of each outline just beside the piece `p q`, an
    /// infinitesimal step off its middle along `s·n` (`n` its normal
    /// `(-dy, dx)`): the signed crossings of a ray from there toward +x,
    /// each read exactly, so no other edge passing however near the piece
    /// misreads it.
    fn winding_beside(&self, edges: &[Edge], p: P, q: P, s: i64) -> (i32, i32) {
        let (dx, dy) = (q.0 - p.0, q.1 - p.1);
        // The middle, doubled to stay on integers.
        let (mx, my) = (p.0 + q.0, p.1 + q.1);
        // The middle lies on an edge, so within the bands; one at their
        // very bottom reads the last.
        let row = ((my as f64 * 0.5 - self.y0) / self.step).floor().max(0.0) as usize;
        let row = row.min(self.rows.len() - 1);
        // Which way the step moves off the middle's height.
        let lift = (s * dx).signum();
        let key = if p <= q { (p, q) } else { (q, p) };
        let (mut wa, mut wb) = (0, 0);
        for &i in &self.rows[row] {
            let e = edges[i];
            let (y0, y1) = (2 * e.from.1, 2 * e.to.1);
            let up = y0 < y1;
            let (lo, hi) = if up { (y0, y1) } else { (y1, y0) };
            if lo == hi {
                continue;
            }
            let own = if e.from <= e.to {
                (e.from, e.to)
            } else {
                (e.to, e.from)
            };
            let counted = if own == key {
                // The piece itself (or a run on it) lies right of the step
                // as `s·dy` is positive.
                s * dy > 0
            } else {
                let spans = match lift {
                    1 => lo <= my && my < hi,
                    -1 => lo < my && my <= hi,
                    _ => lo <= my && my < hi,
                };
                if !spans {
                    continue;
                }
                // Right of the middle where it crosses the middle's height.
                let (x0, x1) = (2 * e.from.0, 2 * e.to.0);
                let ahead =
                    (x1 - x0) as i128 * (my - y0) as i128 + (x0 - mx) as i128 * (y1 - y0) as i128;
                if up { ahead > 0 } else { ahead < 0 }
            };
            if !counted {
                continue;
            }
            let dir = if up { 1 } else { -1 };
            if e.b {
                wb += dir;
            } else {
                wa += dir;
            }
        }
        (wa, wb)
    }
}

fn inside(rule: FillRule, w: i32) -> bool {
    match rule {
        FillRule::NonZero => w != 0,
        FillRule::EvenOdd => w % 2 != 0,
    }
}

/// The loops `edges` link into, each a closed run of vertices.
fn link(edges: &[(P, P)]) -> Vec<Vec<P>> {
    let mut out_of: HashMap<P, Vec<usize>> = HashMap::new();
    for (i, &(from, _)) in edges.iter().enumerate() {
        out_of.entry(from).or_default().push(i);
    }
    let mut used = vec![false; edges.len()];
    let mut loops = Vec::new();
    for start in 0..edges.len() {
        if used[start] {
            continue;
        }
        used[start] = true;
        let mut ring = vec![edges[start].0];
        let (mut at, mut last) = (edges[start].1, edges[start]);
        while at != edges[start].0 {
            ring.push(at);
            let came = ((last.1.0 - last.0.0) as f64, (last.1.1 - last.0.1) as f64);
            // The unused edge out of `at` turning farthest toward the inside,
            // which lies to the left on screen: a negative cross in y-down.
            let next = out_of.get(&at).and_then(|outs| {
                outs.iter().copied().filter(|&k| !used[k]).min_by(|&x, &y| {
                    let turn = |k: usize| {
                        let (f, t) = edges[k];
                        let go = ((t.0 - f.0) as f64, (t.1 - f.1) as f64);
                        let cross = came.0 * go.1 - came.1 * go.0;
                        let dot = came.0 * go.0 + came.1 * go.1;
                        cross.atan2(dot)
                    };
                    turn(x).total_cmp(&turn(y))
                })
            });
            let Some(k) = next else { break };
            used[k] = true;
            last = edges[k];
            at = last.1;
        }
        // Collinear runs merged.
        let n = ring.len();
        let mut clean = Vec::with_capacity(n);
        for i in 0..n {
            let (a, b, c) = (ring[(i + n - 1) % n], ring[i], ring[(i + 1) % n]);
            let cross = (b.0 - a.0) as i128 * (c.1 - b.1) as i128
                - (b.1 - a.1) as i128 * (c.0 - b.0) as i128;
            if cross != 0 {
                clean.push(b);
            }
        }
        if clean.len() >= 3 {
            loops.push(clean);
        }
    }
    loops
}

fn commands(loops: &[Vec<P>]) -> Vec<PathCmd> {
    let mut out = Vec::with_capacity(loops.iter().map(|l| l.len() + 2).sum());
    for ring in loops {
        out.push(PathCmd::MoveTo(unsnap(ring[0])));
        out.extend(ring[1..].iter().map(|&p| PathCmd::LineTo(unsnap(p))));
        out.push(PathCmd::Close);
    }
    out
}

/// `op` of the outlines `a` (filled by `a_rule`) and `b` (by `b_rule`),
/// their curves flattened within `tolerance` points: closed polygons with no
/// two crossing, which fill alike under either rule. See the [module
/// docs](self).
pub fn boolean(
    a: &[PathCmd],
    a_rule: FillRule,
    b: &[PathCmd],
    b_rule: FillRule,
    op: BoolOp,
    tolerance: f32,
) -> Vec<PathCmd> {
    let tolerance = if tolerance > 0.0 { tolerance } else { 0.25 };
    let mut edges = Vec::new();
    edges_of(a, tolerance, false, &mut edges);
    edges_of(b, tolerance, true, &mut edges);
    commands(&link(&kept(&edges, a_rule, b_rule, op)))
}

/// The pieces of `edges` the result keeps, each turned with the result's
/// inside on its left.
fn kept(edges: &[Edge], a_rule: FillRule, b_rule: FillRule, op: BoolOp) -> Vec<(P, P)> {
    if edges.is_empty() {
        return Vec::new();
    }
    let pieces = split(edges);
    let bands = Bands::new(&pieces);
    // One look at each run of pieces between the same two vertices.
    let mut seen: HashMap<(P, P), ()> = HashMap::with_capacity(pieces.len());
    let mut out = Vec::new();
    for e in &pieces {
        let key = if e.from <= e.to {
            (e.from, e.to)
        } else {
            (e.to, e.from)
        };
        if seen.insert(key, ()).is_some() {
            continue;
        }
        let (p, q) = key;
        let side = |s: i64| {
            let (wa, wb) = bands.winding_beside(&pieces, p, q, s);
            op.keeps(inside(a_rule, wa), inside(b_rule, wb))
        };
        // The inside is kept on the screen-left of each edge, `-n` of it in
        // a y-down space: an outer loop runs counterclockwise on screen.
        let (left, right) = (side(-1), side(1));
        match (left, right) {
            (true, false) => out.push((p, q)),
            (false, true) => out.push((q, p)),
            _ => {}
        }
    }
    out
}

/// The outline `path` (filled by `rule`) grown by `distance` points, or
/// shrunk where `distance` is negative, its corners turned as `join` says
/// and its curves flattened within `tolerance`. See the [module docs](self).
pub fn offset(
    path: &[PathCmd],
    rule: FillRule,
    distance: f32,
    join: OffsetJoin,
    tolerance: f32,
) -> Vec<PathCmd> {
    let tolerance = if tolerance > 0.0 { tolerance } else { 0.25 };
    let d = distance.abs();
    if !(d > 0.0 && d.is_finite()) {
        return boolean(path, rule, &[], FillRule::NonZero, BoolOp::Union, tolerance);
    }
    let mut band = Vec::new();
    for mut line in flatten_polylines(path, tolerance) {
        // A closed loop ends on its start: that corner is joined once.
        if line.len() > 2 && line.first() == line.last() {
            line.pop();
        }
        let n = line.len();
        if n < 2 {
            continue;
        }
        for i in 0..n {
            let (a, b) = (line[i], line[(i + 1) % n]);
            let (dx, dy) = (b.x - a.x, b.y - a.y);
            let len = dx.hypot(dy);
            if len == 0.0 {
                continue;
            }
            let (nx, ny) = (-dy / len * d, dx / len * d);
            quad(
                &mut band,
                [
                    Point::new(a.x + nx, a.y + ny),
                    Point::new(b.x + nx, b.y + ny),
                    Point::new(b.x - nx, b.y - ny),
                    Point::new(a.x - nx, a.y - ny),
                ],
            );
            corner(&mut band, line[(i + n - 1) % n], a, b, d, join, tolerance);
        }
    }
    let op = if distance > 0.0 {
        BoolOp::Union
    } else {
        BoolOp::Difference
    };
    boolean(path, rule, &band, FillRule::NonZero, op, tolerance)
}

/// The area a stroke `width` wide along `path` covers, as an outline: its
/// edges' bands, `join` at each corner and `cap` at each open end, unioned
/// into loops that fill alike under either rule. Dashes are not applied.
pub fn stroke_outline(
    path: &[PathCmd],
    width: f32,
    cap: LineCap,
    join: OffsetJoin,
    tolerance: f32,
) -> Vec<PathCmd> {
    let tolerance = if tolerance > 0.0 { tolerance } else { 0.25 };
    let d = width * 0.5;
    if !(d > 0.0 && d.is_finite()) {
        return Vec::new();
    }
    let mut band = Vec::new();
    for (mut line, closed) in flatten_subpaths(path, tolerance) {
        if closed && line.len() > 2 && line.first() == line.last() {
            line.pop();
        }
        let n = line.len();
        if n < 2 {
            continue;
        }
        if !closed && cap == LineCap::Square {
            // The ends run on by half the width.
            for (end, next) in [(0, 1), (n - 1, n - 2)] {
                let (p, q) = (line[end], line[next]);
                let l = (p.x - q.x).hypot(p.y - q.y);
                if l > 0.0 {
                    line[end] = Point::new(p.x + (p.x - q.x) / l * d, p.y + (p.y - q.y) / l * d);
                }
            }
        }
        let edges = if closed { n } else { n - 1 };
        for i in 0..edges {
            let (a, b) = (line[i], line[(i + 1) % n]);
            let (dx, dy) = (b.x - a.x, b.y - a.y);
            let len = dx.hypot(dy);
            if len == 0.0 {
                continue;
            }
            let (nx, ny) = (-dy / len * d, dx / len * d);
            quad(
                &mut band,
                [
                    Point::new(a.x + nx, a.y + ny),
                    Point::new(b.x + nx, b.y + ny),
                    Point::new(b.x - nx, b.y - ny),
                    Point::new(a.x - nx, a.y - ny),
                ],
            );
        }
        let corners = if closed { 0..n } else { 1..n - 1 };
        for i in corners {
            corner(
                &mut band,
                line[(i + n - 1) % n],
                line[i],
                line[(i + 1) % n],
                d,
                join,
                tolerance,
            );
        }
        if !closed && cap == LineCap::Round {
            for end in [line[0], line[n - 1]] {
                disc(&mut band, end, d, tolerance);
            }
        }
    }
    boolean(
        &band,
        FillRule::NonZero,
        &[],
        FillRule::NonZero,
        BoolOp::Union,
        tolerance,
    )
}

/// Adds polygon `points` turned to wind the same way as every other piece
/// of a band, so overlapping pieces add up under the nonzero rule.
fn polygon(out: &mut Vec<PathCmd>, mut points: Vec<Point>) {
    let area: f32 = (0..points.len())
        .map(|i| {
            let (a, b) = (points[i], points[(i + 1) % points.len()]);
            a.x * b.y - b.x * a.y
        })
        .sum();
    if area == 0.0 {
        return;
    }
    if area < 0.0 {
        points.reverse();
    }
    out.push(PathCmd::MoveTo(points[0]));
    out.extend(points[1..].iter().map(|&p| PathCmd::LineTo(p)));
    out.push(PathCmd::Close);
}

/// A circle of radius `d` round `at`, its chords within `tolerance`.
fn disc(out: &mut Vec<PathCmd>, at: Point, d: f32, tolerance: f32) {
    let step = (1.0 - (tolerance / d).min(1.0)).acos().max(0.05) * 2.0;
    let count = ((std::f32::consts::TAU / step).ceil() as usize).clamp(8, 256);
    let points = (0..count)
        .map(|k| {
            let t = k as f32 / count as f32 * std::f32::consts::TAU;
            Point::new(at.x + d * t.cos(), at.y + d * t.sin())
        })
        .collect();
    polygon(out, points);
}

fn quad(out: &mut Vec<PathCmd>, points: [Point; 4]) {
    polygon(out, points.to_vec());
}

/// The join at `at` between the edge from `prev` and the edge to `next`,
/// `d` out on both sides.
fn corner(
    out: &mut Vec<PathCmd>,
    prev: Point,
    at: Point,
    next: Point,
    d: f32,
    join: OffsetJoin,
    tolerance: f32,
) {
    let unit = |x: f32, y: f32| {
        let l = x.hypot(y);
        if l > 0.0 { Some((x / l, y / l)) } else { None }
    };
    let (Some(u), Some(v)) = (
        unit(at.x - prev.x, at.y - prev.y),
        unit(next.x - at.x, next.y - at.y),
    ) else {
        return;
    };
    match join {
        OffsetJoin::Round => disc(out, at, d, tolerance),
        OffsetJoin::Bevel | OffsetJoin::Miter(_) => {
            // Both sides of the corner: the outer one is filled, the inner
            // one already lies under the two quads.
            for s in [1.0f32, -1.0] {
                let a = Point::new(at.x - u.1 * d * s, at.y + u.0 * d * s);
                let b = Point::new(at.x - v.1 * d * s, at.y + v.0 * d * s);
                let mut piece = vec![at, a];
                if let OffsetJoin::Miter(limit) = join {
                    // Where the two sides run on to meet: along the corner's
                    // bisector, `d` over the cosine of half its turn out.
                    let cos = u.0 * v.0 + u.1 * v.1;
                    let half = ((1.0 + cos) * 0.5).max(0.0).sqrt();
                    let bisector = unit((-u.1 - v.1) * s, (u.0 + v.0) * s);
                    if let Some(m) = bisector.filter(|_| half > 0.0 && 1.0 / half <= limit.max(1.0))
                    {
                        let along = d / half;
                        piece.push(Point::new(at.x + m.0 * along, at.y + m.1 * along));
                    }
                }
                piece.push(b);
                polygon(out, piece);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn rect(x: f32, y: f32, w: f32, h: f32) -> Vec<PathCmd> {
        vec![
            PathCmd::MoveTo(Point::new(x, y)),
            PathCmd::LineTo(Point::new(x + w, y)),
            PathCmd::LineTo(Point::new(x + w, y + h)),
            PathCmd::LineTo(Point::new(x, y + h)),
            PathCmd::Close,
        ]
    }

    /// The area `cmds` fill under the nonzero rule, by the loops' signed
    /// areas (theirs never cross).
    fn area(cmds: &[PathCmd]) -> f32 {
        let mut total = 0.0;
        for line in flatten_polylines(cmds, 0.01) {
            let n = line.len();
            for i in 0..n {
                let (a, b) = (line[i], line[(i + 1) % n]);
                total += a.x * b.y - b.x * a.y;
            }
        }
        (total * 0.5).abs()
    }

    fn loops(cmds: &[PathCmd]) -> usize {
        cmds.iter()
            .filter(|c| matches!(c, PathCmd::MoveTo(_)))
            .count()
    }

    #[test]
    fn two_overlapping_squares_combine_four_ways() {
        let (a, b) = (rect(0.0, 0.0, 10.0, 10.0), rect(5.0, 5.0, 10.0, 10.0));
        let of = |op| boolean(&a, FillRule::NonZero, &b, FillRule::NonZero, op, 0.25);
        let union = of(BoolOp::Union);
        assert!((area(&union) - 175.0).abs() < 1e-3, "{}", area(&union));
        assert_eq!(loops(&union), 1);
        // An L of eight corners: a move, a line to each other one, a close.
        assert_eq!(union.len(), 8 + 1);
        let both = of(BoolOp::Intersect);
        assert!((area(&both) - 25.0).abs() < 1e-3);
        let less = of(BoolOp::Difference);
        assert!((area(&less) - 75.0).abs() < 1e-3);
        let either = of(BoolOp::Xor);
        assert!((area(&either) - 150.0).abs() < 1e-3);
        assert_eq!(loops(&either), 2);
    }

    #[test]
    fn a_hole_a_shared_edge_and_a_touching_corner() {
        // A square less one inside it: a ring of two loops, wound apart.
        let ring = boolean(
            &rect(0.0, 0.0, 10.0, 10.0),
            FillRule::NonZero,
            &rect(3.0, 3.0, 4.0, 4.0),
            FillRule::NonZero,
            BoolOp::Difference,
            0.25,
        );
        assert_eq!(loops(&ring), 2);
        let signed: Vec<f32> = flatten_polylines(&ring, 0.01)
            .iter()
            .map(|l| {
                (0..l.len())
                    .map(|i| {
                        let (a, b) = (l[i], l[(i + 1) % l.len()]);
                        a.x * b.y - b.x * a.y
                    })
                    .sum::<f32>()
            })
            .collect();
        assert!(signed[0] * signed[1] < 0.0, "{signed:?}");
        assert!((area(&ring) - 84.0).abs() < 1e-3);
        // Side by side, sharing an edge: one rectangle.
        let joined = boolean(
            &rect(0.0, 0.0, 5.0, 5.0),
            FillRule::NonZero,
            &rect(5.0, 0.0, 5.0, 5.0),
            FillRule::NonZero,
            BoolOp::Union,
            0.25,
        );
        assert_eq!(loops(&joined), 1);
        assert_eq!(joined.len(), 4 + 1);
        // Touching at a corner alone: two loops.
        let apart = boolean(
            &rect(0.0, 0.0, 5.0, 5.0),
            FillRule::NonZero,
            &rect(5.0, 5.0, 5.0, 5.0),
            FillRule::NonZero,
            BoolOp::Union,
            0.25,
        );
        assert_eq!(loops(&apart), 2);
        assert!((area(&apart) - 50.0).abs() < 1e-3);
    }

    #[test]
    fn a_self_crossing_outline_reads_by_its_rule() {
        // A bow tie's two halves and a doubled square under each rule.
        let mut twice = rect(0.0, 0.0, 10.0, 10.0);
        twice.extend(rect(2.0, 2.0, 6.0, 6.0));
        let solid = boolean(
            &twice,
            FillRule::NonZero,
            &[],
            FillRule::NonZero,
            BoolOp::Union,
            0.25,
        );
        assert!((area(&solid) - 100.0).abs() < 1e-3);
        let holed = boolean(
            &twice,
            FillRule::EvenOdd,
            &[],
            FillRule::NonZero,
            BoolOp::Union,
            0.25,
        );
        assert!((area(&holed) - 64.0).abs() < 1e-3);
        let bow = vec![
            PathCmd::MoveTo(Point::new(0.0, 0.0)),
            PathCmd::LineTo(Point::new(10.0, 10.0)),
            PathCmd::LineTo(Point::new(10.0, 0.0)),
            PathCmd::LineTo(Point::new(0.0, 10.0)),
            PathCmd::Close,
        ];
        let tie = boolean(
            &bow,
            FillRule::NonZero,
            &[],
            FillRule::NonZero,
            BoolOp::Union,
            0.25,
        );
        assert_eq!(loops(&tie), 2);
        assert!((area(&tie) - 50.0).abs() < 1e-3);
    }

    #[test]
    fn a_stroke_outlines_its_band_with_its_caps() {
        let line = vec![
            PathCmd::MoveTo(Point::new(0.0, 0.0)),
            PathCmd::LineTo(Point::new(10.0, 0.0)),
        ];
        let butt = stroke_outline(&line, 2.0, LineCap::Butt, OffsetJoin::Miter(4.0), 0.05);
        assert!((area(&butt) - 20.0).abs() < 1e-3, "{}", area(&butt));
        let square = stroke_outline(&line, 2.0, LineCap::Square, OffsetJoin::Miter(4.0), 0.05);
        assert!((area(&square) - 24.0).abs() < 1e-3, "{}", area(&square));
        let round = stroke_outline(&line, 2.0, LineCap::Round, OffsetJoin::Round, 0.01);
        let pi = std::f32::consts::PI;
        assert!(
            (area(&round) - (20.0 + pi)).abs() < 0.05,
            "{}",
            area(&round)
        );
        // A closed square's stroke is a ring: twelve outside, eight inside.
        let ring = stroke_outline(
            &rect(0.0, 0.0, 10.0, 10.0),
            2.0,
            LineCap::Butt,
            OffsetJoin::Miter(4.0),
            0.05,
        );
        assert_eq!(loops(&ring), 2);
        assert!(
            (area(&ring) - (144.0 - 64.0)).abs() < 1e-2,
            "{}",
            area(&ring)
        );
    }

    #[test]
    fn an_outline_grows_and_shrinks_by_its_join() {
        let square = rect(0.0, 0.0, 10.0, 10.0);
        let miter = offset(
            &square,
            FillRule::NonZero,
            1.0,
            OffsetJoin::Miter(4.0),
            0.05,
        );
        assert!((area(&miter) - 144.0).abs() < 1e-2, "{}", area(&miter));
        let bevel = offset(&square, FillRule::NonZero, 1.0, OffsetJoin::Bevel, 0.05);
        assert!((area(&bevel) - 142.0).abs() < 1e-2, "{}", area(&bevel));
        let round = offset(&square, FillRule::NonZero, 1.0, OffsetJoin::Round, 0.01);
        let pi = std::f32::consts::PI;
        assert!(
            (area(&round) - (140.0 + pi)).abs() < 0.05,
            "{}",
            area(&round)
        );
        let less = offset(
            &square,
            FillRule::NonZero,
            -1.0,
            OffsetJoin::Miter(4.0),
            0.05,
        );
        assert!((area(&less) - 64.0).abs() < 1e-2, "{}", area(&less));
        assert_eq!(loops(&less), 1);
        // Shrunk past its middle, nothing is left.
        let gone = offset(&square, FillRule::NonZero, -6.0, OffsetJoin::Round, 0.05);
        assert!(gone.is_empty(), "{gone:?}");
    }

    /// The winding of the closed polygons of `cmds` round `p`.
    fn winding_at(cmds: &[PathCmd], p: (f64, f64)) -> i32 {
        let mut w = 0;
        for line in flatten_polylines(cmds, 0.25) {
            let n = line.len();
            for i in 0..n {
                let (a, b) = (line[i], line[(i + 1) % n]);
                let (ax, ay, bx, by) = (
                    f64::from(a.x),
                    f64::from(a.y),
                    f64::from(b.x),
                    f64::from(b.y),
                );
                let side = (bx - ax) * (p.1 - ay) - (p.0 - ax) * (by - ay);
                if ay <= p.1 && by > p.1 && side > 0.0 {
                    w += 1;
                } else if by <= p.1 && ay > p.1 && side < 0.0 {
                    w -= 1;
                }
            }
        }
        w
    }

    /// Whether `p` lies within `by` of an edge of `cmds`.
    fn near(cmds: &[PathCmd], p: (f64, f64), by: f64) -> bool {
        flatten_polylines(cmds, 0.25).iter().any(|line| {
            let n = line.len();
            (0..n).any(|i| {
                let (a, b) = (line[i], line[(i + 1) % n]);
                let (ax, ay) = (f64::from(a.x), f64::from(a.y));
                let (dx, dy) = (f64::from(b.x) - ax, f64::from(b.y) - ay);
                let t = (((p.0 - ax) * dx + (p.1 - ay) * dy) / (dx * dx + dy * dy)).clamp(0.0, 1.0);
                (p.0 - ax - t * dx).hypot(p.1 - ay - t * dy) < by
            })
        })
    }

    /// Random outlines crossing themselves many times over resolve into
    /// loops filling what their rule fills, however near their edges pass.
    #[test]
    fn crossing_outlines_resolve_to_what_their_rule_fills() {
        let mut state = 0x2545_f491_4f6c_dd1du64;
        let mut next = || {
            state ^= state << 13;
            state ^= state >> 7;
            state ^= state << 17;
            (state >> 40) as f32 / (1u64 << 24) as f32 * 100.0
        };
        // An outline a winding read a fixed step off each piece's middle
        // misjudged.
        let star = [
            (17.40744, 62.744667),
            (64.12878, 18.196482),
            (40.715664, 64.17047),
            (45.916634, 25.061243),
            (71.579155, 73.54707),
            (29.098516, 90.67567),
            (55.378376, 30.722893),
        ];
        for case in 0..=200 {
            let n = 5 + case % 9;
            let mut cmds = Vec::new();
            for k in 0..n {
                let (x, y) = if case == 200 {
                    star[k % star.len()]
                } else {
                    (next(), next())
                };
                if case == 200 && k >= star.len() {
                    break;
                }
                cmds.push(if k == 0 {
                    PathCmd::MoveTo(Point::new(x, y))
                } else {
                    PathCmd::LineTo(Point::new(x, y))
                });
            }
            cmds.push(PathCmd::Close);
            for rule in [FillRule::NonZero, FillRule::EvenOdd] {
                let out = boolean(&cmds, rule, &[], FillRule::NonZero, BoolOp::Union, 0.25);
                for sy in 0..60 {
                    for sx in 0..60 {
                        let p = (f64::from(sx) * 1.667 + 0.371, f64::from(sy) * 1.667 + 0.613);
                        // A sample within a few grid steps of an edge may
                        // read either way.
                        if near(&cmds, p, 0.02) {
                            continue;
                        }
                        let want = inside(rule, winding_at(&cmds, p));
                        assert_eq!(
                            want,
                            winding_at(&out, p) != 0,
                            "{p:?} for {rule:?} {cmds:?}"
                        );
                    }
                }
            }
        }
    }
}
