//! Polygon triangulation by a sweep line: the outlines are cut into
//! y-monotone pieces by diagonals from every vertex where the boundary turns
//! back (a split or merge vertex), then each piece is triangulated in one
//! pass down its two chains.
//!
//! The input is closed loops that never cross and meet only at their
//! vertices, with the filled side on the same hand of every edge — what
//! [`boolean`](super::boolean) returns, so any outline under either fill
//! rule triangulates once resolved. Holes are loops like any other.
//!
//! Every point sits on the 1/256 grid, so the predicates are exact integer
//! arithmetic. The sweep runs along `s = k·y + x` (a shear that leaves no two
//! distinct points level and no edge flat). Two loops touching at a point
//! hold it twice; each of the two is taken an infinitesimal `ε` into its own
//! loop's corner, which keeps the loops apart, and every predicate reads its
//! sign off the polynomial in `ε` it then is.

use std::ops::Range;

use crate::primitive::Point;

/// Grid steps a point, as the boolean snaps them.
const GRID: f64 = 256.0;

/// The sweep's shear: `s = SHEAR·y + x` on the grid, larger than twice any
/// `|x|` it is used with.
const SHEAR: i64 = 1 << 27;

/// The largest `|x|` or `|y|` on the grid the shear keeps exact.
const REACH: i64 = 1 << 25;

/// A point in sheared grid space.
#[derive(Clone, Copy, PartialEq, Eq)]
struct V {
    x: i64,
    s: i64,
}

fn cross(a: (i128, i128), b: (i128, i128)) -> i128 {
    a.0 * b.1 - a.1 * b.0
}

fn wide(d: (i64, i64)) -> (i128, i128) {
    (i128::from(d.0), i128::from(d.1))
}

fn dot(a: (i128, i128), b: (i128, i128)) -> i128 {
    a.0 * b.0 + a.1 * b.1
}

/// A direction between two points, one or both moved by `ε`: `r + ε·e`.
#[derive(Clone, Copy)]
struct D {
    r: (i128, i128),
    e: (i128, i128),
}

/// The sign of the polynomial in `ε` whose coefficients, lowest first, are
/// `terms`: of its first that is not zero.
fn sign(terms: [i128; 3]) -> i8 {
    terms
        .into_iter()
        .find(|&t| t != 0)
        .map_or(0, |t| t.signum() as i8)
}

// The lowest term decides almost always, so the rest are only worked out
// when it is zero.
fn cross_d(a: D, b: D) -> i8 {
    let first = cross(a.r, b.r);
    if first != 0 {
        return first.signum() as i8;
    }
    sign([0, cross(a.r, b.e) + cross(a.e, b.r), cross(a.e, b.e)])
}

fn dot_d(a: D, b: D) -> i8 {
    let first = dot(a.r, b.r);
    if first != 0 {
        return first.signum() as i8;
    }
    sign([0, dot(a.r, b.e) + dot(a.e, b.r), dot(a.e, b.e)])
}

/// The scratch a triangulation reuses.
#[derive(Default)]
pub(crate) struct Monotone {
    v: Vec<V>,
    /// How far `ε` moves each point: into its corner for one held twice,
    /// nowhere for the rest.
    nudge: Vec<(i64, i64)>,
    next: Vec<u32>,
    prev: Vec<u32>,
    order: Vec<u32>,
    /// Active edges (named by their upper vertex), and each one's helper.
    active: Vec<u32>,
    helper: Vec<u32>,
    merge: Vec<bool>,
    diagonals: Vec<(u32, u32)>,
    /// Per vertex, the half-edges leaving it, as `(target, id)`.
    out_start: Vec<u32>,
    out: Vec<(u32, u32)>,
    used: Vec<bool>,
    face: Vec<u32>,
    chain: Vec<bool>,
    /// A piece's vertices (as places round it) down the sweep.
    sorted: Vec<usize>,
    stack: Vec<u32>,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Kind {
    Start,
    Split,
    End,
    Merge,
    /// On a chain running down, the inside on its `+x` side.
    Down,
    /// On a chain running up, the inside on its `-x` side.
    Up,
}

impl Monotone {
    /// Triangulate the loops: `points` holds every loop's vertices back to
    /// back, loop `k` the range `loops[k]` (closed, its last point joined to
    /// its first). Triangles, as indices into `points`, are appended to
    /// `out`, each turning as the loops do round their filled side. `false`
    /// (with `out` as it was) when the points leave the grid's reach or the
    /// triangles do not cover the loops' area exactly.
    pub(crate) fn triangulate(
        &mut self,
        points: &[Point],
        loops: &[Range<usize>],
        out: &mut Vec<[u32; 3]>,
    ) -> bool {
        let n = points.len();
        if n < 3 || n >= u32::MAX as usize / 2 {
            return n < 3;
        }
        // Onto the grid, sheared.
        self.v.clear();
        for p in points {
            let x = (f64::from(p.x) * GRID).round() as i64;
            let y = (f64::from(p.y) * GRID).round() as i64;
            if x.abs() >= REACH || y.abs() >= REACH {
                return false;
            }
            self.v.push(V {
                x,
                s: y * SHEAR + x,
            });
        }
        // The filled side is the left one where the loop of most area runs
        // counterclockwise in `(x, s)`; turn every loop if it does not.
        let area = |r: &Range<usize>| -> i128 {
            let mut a = 0i128;
            for i in r.clone() {
                let j = if i + 1 == r.end { r.start } else { i + 1 };
                let (p, q) = (self.v[i], self.v[j]);
                a += i128::from(p.x) * i128::from(q.s) - i128::from(q.x) * i128::from(p.s);
            }
            a
        };
        let total: i128 = loops.iter().map(area).sum();
        let turn = loops
            .iter()
            .map(area)
            .max_by_key(|a| a.unsigned_abs())
            .is_some_and(|a| a < 0);
        let total = if turn { -total } else { total };
        if total <= 0 {
            return total == 0;
        }
        let zero = loops.iter().any(|r| {
            r.clone().any(|i| {
                let j = if i + 1 == r.end { r.start } else { i + 1 };
                self.v[i] == self.v[j]
            })
        });
        if zero {
            return false;
        }
        self.next.clear();
        self.next.resize(n, 0);
        self.prev.clear();
        self.prev.resize(n, 0);
        for r in loops {
            for i in r.clone() {
                let j = if i + 1 == r.end { r.start } else { i + 1 };
                let (a, b) = if turn { (j, i) } else { (i, j) };
                self.next[a] = b as u32;
                self.prev[b] = a as u32;
            }
        }

        if !self.nudge_touching() {
            return false;
        }

        let mark = out.len();
        self.decompose();
        self.split_faces(out);
        let covered: i128 = out[mark..]
            .iter()
            .map(|t| {
                let [a, b, c] = t.map(|i| self.v[i as usize]);
                cross(
                    (i128::from(b.x - a.x), i128::from(b.s - a.s)),
                    (i128::from(c.x - a.x), i128::from(c.s - a.s)),
                )
            })
            .sum();
        if covered != total {
            out.truncate(mark);
            return false;
        }
        if turn {
            for t in &mut out[mark..] {
                t.swap(1, 2);
            }
        }
        true
    }

    /// Move every point that touches another loop — held more than once, or
    /// on another edge (where snapping a crossing to the grid left it) —
    /// into its own corner: along the sum of the ways to its neighbours
    /// where the corner is convex, the other way where it is reflex, and
    /// square off the edge out where it runs straight on.
    fn nudge_touching(&mut self) -> bool {
        let n = self.v.len();
        self.nudge.clear();
        self.nudge.resize(n, (0, 0));
        self.merge.clear();
        self.merge.resize(n, false);
        let touching = &mut self.merge;
        self.order.clear();
        self.order.extend(0..n as u32);
        let v = &self.v;
        // Down the sweep; `s` alone tells points apart.
        self.order
            .sort_unstable_by_key(|&a| (std::cmp::Reverse(v[a as usize].s), a));
        // Points held more than once sit next to each other in that order;
        // each group's corners are paired anew so that each is a wedge of
        // the fill no other edge there enters.
        let mut k = 0;
        while k < n {
            let mut end = k + 1;
            while end < n && v[self.order[end] as usize] == v[self.order[k] as usize] {
                end += 1;
            }
            if end - k > 1 {
                for &i in &self.order[k..end] {
                    touching[i as usize] = true;
                }
                Self::pair_corners(v, &self.order[k..end], &mut self.next, &mut self.prev);
            }
            k = end;
        }
        // Points on an edge they do not end, and edges crossing (as
        // snapping a crossing to the grid can leave two, which no monotone
        // cut mends): down the sweep, the edges spanning it kept in order
        // across it, each one entering or leaving checked against the
        // neighbours it meets — the first crossing always meets so.
        self.active.clear();
        for k in 0..n {
            let i = self.order[k];
            let p = v[i as usize];
            let next = &self.next;
            // Edge `e` (from vertex `e` to its next) from its upper end down.
            let ends = |e: u32| {
                let (a, b) = (v[e as usize], v[next[e as usize] as usize]);
                if a.s > b.s { (a, b) } else { (b, a) }
            };
            // Which side of edge `e` point `c` lies: positive to its `+x`.
            let side = |e: u32, c: V| {
                let (a, b) = ends(e);
                cross(wide((b.x - a.x, b.s - a.s)), wide((c.x - a.x, c.s - a.s))).signum()
            };
            let crosses = |e: u32, f: u32| {
                let ((a, b), (c, d)) = (ends(e), ends(f));
                let turn = |p: V, q: V, r: V| {
                    cross(wide((q.x - p.x, q.s - p.s)), wide((r.x - p.x, r.s - p.s))).signum()
                };
                turn(a, b, c) * turn(a, b, d) < 0 && turn(c, d, a) * turn(c, d, b) < 0
            };
            let at = self.active.partition_point(|&f| side(f, p) > 0);
            let mut on = at;
            while on < self.active.len() && side(self.active[on], p) == 0 {
                let (a, b) = ends(self.active[on]);
                if a != p && b != p {
                    touching[i as usize] = true;
                }
                on += 1;
            }
            let (prev, nx) = (self.prev[i as usize], next[i as usize]);
            // The edges ending here leave, then those starting here enter.
            for (e, other) in [(i, nx), (prev, prev)] {
                if v[other as usize].s > p.s {
                    let Some(j) = self.active[at..on].iter().position(|&f| f == e) else {
                        return false;
                    };
                    let j = at + j;
                    self.active.remove(j);
                    on -= 1;
                    if j > 0 && j < self.active.len() && crosses(self.active[j - 1], self.active[j])
                    {
                        return false;
                    }
                }
            }
            for (e, other) in [(i, nx), (prev, prev)] {
                let q = v[other as usize];
                if q.s < p.s {
                    let mut j = at;
                    while j < on && side(self.active[j], q) > 0 {
                        j += 1;
                    }
                    self.active.insert(j, e);
                    on += 1;
                    let left = j > 0 && crosses(self.active[j - 1], e);
                    let right = j + 1 < self.active.len() && crosses(e, self.active[j + 1]);
                    if left || right {
                        return false;
                    }
                }
            }
        }
        for i in 0..n {
            if !touching[i] {
                continue;
            }
            let p = v[i];
            let (a, b) = (v[self.prev[i] as usize], v[self.next[i] as usize]);
            let to_prev = (a.x - p.x, a.s - p.s);
            let to_next = (b.x - p.x, b.s - p.s);
            // The corner runs counterclockwise from `to_next` round to
            // `to_prev`.
            let sum = (to_prev.0 + to_next.0, to_prev.1 + to_next.1);
            self.nudge[i] = match cross(wide(to_next), wide(to_prev)).signum() {
                1 => sum,
                -1 => (-sum.0, -sum.1),
                _ => (-to_next.1, to_next.0),
            };
        }
        true
    }

    /// Pair the edges into and out of `twins` (vertices at one point) so
    /// each vertex's corner, counterclockwise from its edge out to its edge
    /// in, holds no other edge there: each edge in takes the edge out first
    /// clockwise from it. Left as they were where that pairs no one-to-one.
    fn pair_corners(v: &[V], twins: &[u32], next: &mut [u32], prev: &mut [u32]) {
        let wide = |a: V, b: V| D {
            r: (i128::from(b.x - a.x), i128::from(b.s - a.s)),
            e: (0, 0),
        };
        let p = v[twins[0] as usize];
        let outs: Vec<u32> = twins.iter().map(|&t| next[t as usize]).collect();
        let mut taken = vec![false; outs.len()];
        let mut pick = Vec::with_capacity(twins.len());
        for &t in twins {
            let back = wide(p, v[prev[t as usize] as usize]);
            let mut best: Option<usize> = None;
            for (j, &w) in outs.iter().enumerate() {
                let d = wide(p, v[w as usize]);
                if best
                    .is_none_or(|b| Self::clockwise_before(back, d, wide(p, v[outs[b] as usize])))
                {
                    best = Some(j);
                }
            }
            let Some(j) = best else { return };
            if taken[j] {
                return;
            }
            taken[j] = true;
            pick.push(j);
        }
        for (&t, j) in twins.iter().zip(pick) {
            next[t as usize] = outs[j];
            prev[outs[j] as usize] = t;
        }
    }

    /// Whether vertex `a` comes before `b` along the sweep.
    fn before(&self, a: u32, b: u32) -> bool {
        let (p, q) = (self.v[a as usize], self.v[b as usize]);
        if p.s != q.s {
            return p.s > q.s;
        }
        let (u, w) = (self.nudge[a as usize], self.nudge[b as usize]);
        u.1 > w.1 || (u.1 == w.1 && a < b)
    }

    /// The direction from vertex `a` to vertex `b`.
    fn dir(&self, a: u32, b: u32) -> D {
        let (p, q) = (self.v[a as usize], self.v[b as usize]);
        let (u, w) = (self.nudge[a as usize], self.nudge[b as usize]);
        D {
            r: (i128::from(q.x - p.x), i128::from(q.s - p.s)),
            e: (i128::from(w.0 - u.0), i128::from(w.1 - u.1)),
        }
    }

    /// Which way `a`, `b`, `c` turn: positive counterclockwise.
    fn orient(&self, a: u32, b: u32, c: u32) -> i8 {
        cross_d(self.dir(a, b), self.dir(a, c))
    }

    /// Whether vertex `v` lies on the `+x` side of the active edge `e`
    /// (from `e` down to its next).
    fn right_of(&self, v: u32, e: u32) -> bool {
        self.orient(e, self.next[e as usize], v) > 0
    }

    /// Where vertex `v` falls among the active edges, kept in order across
    /// the sweep: how many lie on its `-x` side.
    fn partition(&self, v: u32) -> usize {
        self.active.partition_point(|&e| self.right_of(v, e))
    }

    /// The active edge nearest `v` on its `-x` side.
    fn left_of(&self, v: u32) -> Option<u32> {
        let k = self.partition(v);
        (k > 0).then(|| self.active[k - 1])
    }

    fn kind(&self, v: u32) -> Kind {
        let (p, n) = (self.prev[v as usize], self.next[v as usize]);
        let (p_below, n_below) = (self.before(v, p), self.before(v, n));
        let convex = cross_d(self.dir(p, v), self.dir(v, n)) > 0;
        match (p_below, n_below) {
            (true, true) if convex => Kind::Start,
            (true, true) => Kind::Split,
            (false, false) if convex => Kind::End,
            (false, false) => Kind::Merge,
            (false, true) => Kind::Down,
            (true, false) => Kind::Up,
        }
    }

    /// Take edge `e` off the sweep, at the vertex it ends at.
    fn deactivate(&mut self, e: u32) {
        let k = self.partition(self.next[e as usize]);
        let at = if self.active.get(k) == Some(&e) {
            Some(k)
        } else {
            self.active.iter().position(|&a| a == e)
        };
        if let Some(at) = at {
            self.active.remove(at);
        }
    }

    /// End `e` (the edge into `v`), joining `v` to a merge vertex it helps.
    fn close(&mut self, v: u32, e: u32) {
        let h = self.helper[e as usize];
        if self.merge[h as usize] {
            self.diagonals.push((v, h));
        }
        self.deactivate(e);
    }

    /// Start edge `e` on the sweep, in its place across it, its helper `e`.
    fn activate(&mut self, e: u32) {
        let k = self.partition(e);
        self.active.insert(k, e);
        self.helper[e as usize] = e;
    }

    /// The diagonals that cut the loops into monotone pieces.
    fn decompose(&mut self) {
        let n = self.v.len();
        // The touching pass left the vertices in sweep order but for those
        // at one point, which their nudges order.
        let mut order = std::mem::take(&mut self.order);
        let mut k = 0;
        while k < n {
            let p = self.v[order[k] as usize];
            let mut end = k + 1;
            while end < n && self.v[order[end] as usize] == p {
                end += 1;
            }
            if end - k > 1 {
                order[k..end].sort_unstable_by(|&a, &b| {
                    if a == b {
                        std::cmp::Ordering::Equal
                    } else if self.before(a, b) {
                        std::cmp::Ordering::Less
                    } else {
                        std::cmp::Ordering::Greater
                    }
                });
            }
            k = end;
        }
        self.order = order;
        self.active.clear();
        self.diagonals.clear();
        self.helper.clear();
        self.helper.resize(n, 0);
        self.merge.clear();
        self.merge.resize(n, false);
        for k in 0..n {
            let v = self.order[k];
            let kind = self.kind(v);
            self.merge[v as usize] = kind == Kind::Merge;
            let prev = self.prev[v as usize];
            match kind {
                Kind::Start => {
                    self.activate(v);
                }
                Kind::End => self.close(v, prev),
                Kind::Split => {
                    if let Some(e) = self.left_of(v) {
                        self.diagonals.push((v, self.helper[e as usize]));
                        self.helper[e as usize] = v;
                    }
                    self.activate(v);
                }
                Kind::Merge => {
                    self.close(v, prev);
                    if let Some(e) = self.left_of(v) {
                        let h = self.helper[e as usize];
                        if self.merge[h as usize] {
                            self.diagonals.push((v, h));
                        }
                        self.helper[e as usize] = v;
                    }
                }
                Kind::Down => {
                    self.close(v, prev);
                    self.activate(v);
                }
                Kind::Up => {
                    if let Some(e) = self.left_of(v) {
                        let h = self.helper[e as usize];
                        if self.merge[h as usize] {
                            self.diagonals.push((v, h));
                        }
                        self.helper[e as usize] = v;
                    }
                }
            }
        }
    }

    /// Whether, turning clockwise from `r`, direction `a` comes before `b`
    /// (`r` itself last).
    fn clockwise_before(r: D, a: D, b: D) -> bool {
        // 0: within half a turn clockwise of `r` (its opposite included);
        // 1: past it; `r`'s own direction last of all.
        let half = |d: D| match cross_d(r, d) {
            -1 => 0,
            1 => 1,
            _ if dot_d(r, d) < 0 => 0,
            _ => 2,
        };
        let (ha, hb) = (half(a), half(b));
        if ha != hb {
            return ha < hb;
        }
        cross_d(a, b) < 0
    }

    /// The monotone pieces the diagonals cut, each triangulated into `out`.
    fn split_faces(&mut self, out: &mut Vec<[u32; 3]>) {
        let n = self.v.len();
        // Half-edges: loop edge `i` is `i -> next[i]`; diagonal `k` is
        // `n + 2k` one way and `n + 2k + 1` the other.
        let count = n + 2 * self.diagonals.len();
        self.out_start.clear();
        self.out_start.resize(n + 1, 0);
        for i in 0..n {
            self.out_start[i + 1] += 1;
        }
        for &(a, b) in &self.diagonals {
            self.out_start[a as usize + 1] += 1;
            self.out_start[b as usize + 1] += 1;
        }
        for i in 0..n {
            self.out_start[i + 1] += self.out_start[i];
        }
        self.out.clear();
        self.out.resize(count, (0, 0));
        let mut fill: Vec<u32> = self.out_start[..n].to_vec();
        let mut put = |from: u32, to: u32, id: u32, out: &mut Vec<(u32, u32)>| {
            let at = &mut fill[from as usize];
            out[*at as usize] = (to, id);
            *at += 1;
        };
        for i in 0..n as u32 {
            put(i, self.next[i as usize], i, &mut self.out);
        }
        for (k, &(a, b)) in self.diagonals.iter().enumerate() {
            let id = (n + 2 * k) as u32;
            put(a, b, id, &mut self.out);
            put(b, a, id + 1, &mut self.out);
        }
        self.used.clear();
        self.used.resize(count, false);
        // The target and origin of each half-edge, by id.
        let mut origin = vec![0u32; count];
        for v in 0..n {
            for &(_, id) in &self.out[self.out_start[v] as usize..self.out_start[v + 1] as usize] {
                origin[id as usize] = v as u32;
            }
        }
        for first in 0..count {
            if self.used[first] {
                continue;
            }
            self.face.clear();
            let mut id = first as u32;
            let mut from = origin[first];
            loop {
                self.used[id as usize] = true;
                self.face.push(from);
                let to = self.target(id, from);
                // Leave `to` by the half-edge first clockwise from the way back.
                let back = self.dir(to, from);
                let span = &self.out[self.out_start[to as usize] as usize
                    ..self.out_start[to as usize + 1] as usize];
                let mut pick: Option<(u32, u32)> = None;
                for &(w, h) in span {
                    if w == from && self.twin_of(h) == Some(id) {
                        continue;
                    }
                    let d = self.dir(to, w);
                    if pick.is_none_or(|(pw, _)| Self::clockwise_before(back, d, self.dir(to, pw)))
                    {
                        pick = Some((w, h));
                    }
                }
                let Some((_, h)) = pick else { break };
                if self.used[h as usize] {
                    break;
                }
                id = h;
                from = to;
                if self.face.len() > n {
                    break;
                }
            }
            self.triangulate_face(out);
        }
    }

    /// The target of half-edge `id` leaving `from`.
    fn target(&self, id: u32, from: u32) -> u32 {
        let span = &self.out
            [self.out_start[from as usize] as usize..self.out_start[from as usize + 1] as usize];
        span.iter()
            .find(|&&(_, h)| h == id)
            .map_or(from, |&(w, _)| w)
    }

    /// The other half of a diagonal's half-edge.
    fn twin_of(&self, id: u32) -> Option<u32> {
        let n = self.v.len() as u32;
        (id >= n).then(|| n + ((id - n) ^ 1))
    }

    /// Triangulate the monotone piece in `face` (its vertices in order round
    /// it, the filled side on the left) into `out`.
    fn triangulate_face(&mut self, out: &mut Vec<[u32; 3]>) {
        let m = self.face.len();
        if m < 3 {
            return;
        }
        let face = std::mem::take(&mut self.face);
        // The top and bottom; the chain down from the top along the face
        // runs down its `-x` side.
        let (mut top, mut bottom) = (0, 0);
        for i in 1..m {
            if self.before(face[i], face[top]) {
                top = i;
            }
            if self.before(face[bottom], face[i]) {
                bottom = i;
            }
        }
        if top == bottom {
            self.face = face;
            return;
        }
        self.chain.clear();
        self.chain.resize(m, false);
        let mut i = top;
        while i != bottom {
            self.chain[i] = true;
            i = (i + 1) % m;
        }
        // Down the sweep: the two chains, each already in its order, merged.
        let mut sorted = std::mem::take(&mut self.sorted);
        sorted.clear();
        sorted.push(top);
        let (mut l, mut r) = ((top + 1) % m, (top + m - 1) % m);
        while l != bottom || r != bottom {
            let take_l = r == bottom || (l != bottom && self.before(face[l], face[r]));
            if take_l {
                sorted.push(l);
                l = (l + 1) % m;
            } else {
                sorted.push(r);
                r = (r + m - 1) % m;
            }
        }
        sorted.push(bottom);
        let tri = |this: &Self, a: usize, b: usize, c: usize, out: &mut Vec<[u32; 3]>| {
            let (a, b, c) = (face[a], face[b], face[c]);
            match this.orient(a, b, c) {
                1 => out.push([a, b, c]),
                -1 => out.push([a, c, b]),
                _ => {}
            }
        };
        // Whether `c`, after `b` after `a` down one chain, closes a
        // triangle inside the piece.
        let inside = |this: &Self, left: bool, a: usize, b: usize, c: usize| {
            let o = this.orient(face[a], face[b], face[c]);
            if left { o > 0 } else { o < 0 }
        };
        self.stack.clear();
        self.stack.push(sorted[0] as u32);
        self.stack.push(sorted[1] as u32);
        for j in 2..m - 1 {
            let u = sorted[j];
            let top_of = *self.stack.last().unwrap() as usize;
            if self.chain[u] != self.chain[top_of] {
                while self.stack.len() > 1 {
                    let a = self.stack.pop().unwrap() as usize;
                    let b = *self.stack.last().unwrap() as usize;
                    tri(self, u, a, b, out);
                }
                self.stack.clear();
                self.stack.push(sorted[j - 1] as u32);
                self.stack.push(u as u32);
            } else {
                let mut last = self.stack.pop().unwrap() as usize;
                while let Some(&t) = self.stack.last() {
                    let t = t as usize;
                    if !inside(self, self.chain[u], t, last, u) {
                        break;
                    }
                    tri(self, u, last, t, out);
                    last = self.stack.pop().unwrap() as usize;
                }
                self.stack.push(last as u32);
                self.stack.push(u as u32);
            }
        }
        let u = sorted[m - 1];
        while self.stack.len() > 1 {
            let a = self.stack.pop().unwrap() as usize;
            let b = *self.stack.last().unwrap() as usize;
            tri(self, u, a, b, out);
        }
        self.face = face;
        self.sorted = sorted;
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::path::{BoolOp, FillRule, boolean};
    use crate::primitive::PathCmd;

    /// The loops of resolved commands, back to back.
    fn loops_of(cmds: &[PathCmd]) -> (Vec<Point>, Vec<Range<usize>>) {
        let (mut points, mut loops, mut start) = (Vec::new(), Vec::new(), 0);
        for cmd in cmds {
            match *cmd {
                PathCmd::MoveTo(p) => {
                    start = points.len();
                    points.push(p);
                }
                PathCmd::LineTo(p) => {
                    if points.last() != Some(&p) {
                        points.push(p);
                    }
                }
                PathCmd::Close => {
                    while points.len() > start + 1 && points.last() == points.get(start) {
                        points.pop();
                    }
                    loops.push(start..points.len());
                }
                _ => unreachable!(),
            }
        }
        (points, loops)
    }

    fn polygon(points: &[(f32, f32)]) -> Vec<PathCmd> {
        let mut cmds = vec![PathCmd::MoveTo(Point::new(points[0].0, points[0].1))];
        cmds.extend(
            points[1..]
                .iter()
                .map(|&(x, y)| PathCmd::LineTo(Point::new(x, y))),
        );
        cmds.push(PathCmd::Close);
        cmds
    }

    /// The winding of `loops` round `p`.
    fn winding(points: &[Point], loops: &[Range<usize>], p: (f64, f64)) -> i32 {
        let mut w = 0;
        for r in loops {
            for i in r.clone() {
                let j = if i + 1 == r.end { r.start } else { i + 1 };
                let (a, b) = (points[i], points[j]);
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

    /// Whether two of the loops' edges cross properly (as snapping a
    /// crossing to the grid can leave them) or run along one another.
    fn cross_each_other(points: &[Point], loops: &[Range<usize>]) -> bool {
        let g = |p: Point| {
            (
                (f64::from(p.x) * GRID) as i128,
                (f64::from(p.y) * GRID) as i128,
            )
        };
        let mut edges = Vec::new();
        for r in loops {
            for i in r.clone() {
                let j = if i + 1 == r.end { r.start } else { i + 1 };
                edges.push((g(points[i]), g(points[j])));
            }
        }
        let side = |a: (i128, i128), b: (i128, i128), c: (i128, i128)| {
            ((b.0 - a.0) * (c.1 - a.1) - (b.1 - a.1) * (c.0 - a.0)).signum()
        };
        // Whether `p` lies on segment `a b` short of its ends.
        let within = |a: (i128, i128), b: (i128, i128), p: (i128, i128)| {
            let dot = (p.0 - a.0) * (b.0 - a.0) + (p.1 - a.1) * (b.1 - a.1);
            let len = (b.0 - a.0) * (b.0 - a.0) + (b.1 - a.1) * (b.1 - a.1);
            side(a, b, p) == 0 && dot > 0 && dot < len
        };
        for (k, &(a, b)) in edges.iter().enumerate() {
            for &(c, d) in &edges[k + 1..] {
                let (s1, s2) = (side(a, b, c), side(a, b, d));
                let (s3, s4) = (side(c, d, a), side(c, d, b));
                if s1 * s2 < 0 && s3 * s4 < 0 {
                    return true;
                }
                // Runs along one another.
                if s1 == 0 && s2 == 0 && [c, d].iter().any(|&p| within(a, b, p))
                    || s3 == 0 && s4 == 0 && [a, b].iter().any(|&p| within(c, d, p))
                {
                    return true;
                }
            }
        }
        false
    }

    /// Triangulates `cmds` resolved under `rule`, and checks the triangles
    /// cover each sample point inside once and none outside. The sweep may
    /// decline only loops that cross; their triangles then come from ear
    /// clipping. Returns whether the sweep took them.
    fn verdict(cmds: &[PathCmd], rule: FillRule) -> Result<bool, String> {
        let resolved = boolean(cmds, rule, &[], FillRule::NonZero, BoolOp::Union, 0.25);
        let (points, loops) = loops_of(&resolved);
        verdict_loops(&points, &loops).map_err(|e| format!("{e} in {cmds:?}"))
    }

    fn verdict_loops(points: &[Point], loops: &[Range<usize>]) -> Result<bool, String> {
        let (points, loops) = (points.to_vec(), loops.to_vec());
        let mut tris = Vec::new();
        let swept = Monotone::default().triangulate(&points, &loops, &mut tris);
        if !swept {
            if !cross_each_other(&points, &loops) {
                return Err("the sweep declines loops that do not cross".to_string());
            }
            return Ok(false);
        }
        let (mut x0, mut y0, mut x1, mut y1) = (f64::MAX, f64::MAX, f64::MIN, f64::MIN);
        for p in &points {
            x0 = x0.min(f64::from(p.x));
            y0 = y0.min(f64::from(p.y));
            x1 = x1.max(f64::from(p.x));
            y1 = y1.max(f64::from(p.y));
        }
        let at = |i: u32| {
            let p = points[i as usize];
            (f64::from(p.x), f64::from(p.y))
        };
        let steps = 41;
        for sy in 0..steps {
            for sx in 0..steps {
                // Off the grid, so no sample lies on an edge.
                let p = (
                    x0 + (x1 - x0) * (f64::from(sx) + 0.4321) / f64::from(steps),
                    y0 + (y1 - y0) * (f64::from(sy) + 0.5678) / f64::from(steps),
                );
                let covered = tris
                    .iter()
                    .filter(|t| {
                        let [a, b, c] = t.map(at);
                        let side = |u: (f64, f64), v: (f64, f64)| {
                            (v.0 - u.0) * (p.1 - u.1) - (v.1 - u.1) * (p.0 - u.0)
                        };
                        let (s0, s1, s2) = (side(a, b), side(b, c), side(c, a));
                        (s0 > 0.0 && s1 > 0.0 && s2 > 0.0) || (s0 < 0.0 && s1 < 0.0 && s2 < 0.0)
                    })
                    .count();
                let inside = winding(&points, &loops, p) != 0;
                if covered != usize::from(inside) {
                    return Err(format!("{p:?} covered {covered} times"));
                }
            }
        }
        Ok(true)
    }

    fn check(cmds: &[PathCmd], rule: FillRule) -> bool {
        verdict(cmds, rule).unwrap_or_else(|e| panic!("{e}"))
    }

    #[test]
    fn convex_concave_and_holed_outlines_cover_themselves_once() {
        check(
            &polygon(&[(0., 0.), (10., 0.), (10., 10.), (0., 10.)]),
            FillRule::NonZero,
        );
        // A comb: splits and merges along the sweep.
        check(
            &polygon(&[
                (0., 0.),
                (10., 0.),
                (10., 10.),
                (8., 10.),
                (8., 3.),
                (6., 3.),
                (6., 10.),
                (4., 10.),
                (4., 3.),
                (2., 3.),
                (2., 10.),
                (0., 10.),
            ]),
            FillRule::NonZero,
        );
        // The comb upside down and on its side.
        check(
            &polygon(&[
                (0., 0.),
                (2., 0.),
                (2., 7.),
                (4., 7.),
                (4., 0.),
                (6., 0.),
                (6., 7.),
                (8., 7.),
                (8., 0.),
                (10., 0.),
                (10., 10.),
                (0., 10.),
            ]),
            FillRule::NonZero,
        );
        // A square with a square hole, and a hole touching the outline.
        let mut holed = polygon(&[(0., 0.), (10., 0.), (10., 10.), (0., 10.)]);
        holed.extend(polygon(&[(3., 3.), (3., 7.), (7., 7.), (7., 3.)]));
        check(&holed, FillRule::NonZero);
        let mut touching = polygon(&[(0., 0.), (10., 0.), (10., 10.), (0., 10.)]);
        touching.extend(polygon(&[(0., 0.), (3., 6.), (6., 3.)]));
        check(&touching, FillRule::EvenOdd);
        // Two squares meeting at a corner.
        let mut corners = polygon(&[(0., 0.), (5., 0.), (5., 5.), (0., 5.)]);
        corners.extend(polygon(&[(5., 5.), (10., 5.), (10., 10.), (5., 10.)]));
        check(&corners, FillRule::NonZero);
    }

    #[test]
    fn self_crossing_outlines_cover_their_fill_rule_once() {
        let star = polygon(&[(5., 0.), (8., 10.), (0., 3.5), (10., 3.5), (2., 10.)]);
        check(&star, FillRule::NonZero);
        check(&star, FillRule::EvenOdd);
    }

    /// A small deterministic generator.
    struct Rng(u64);
    impl Rng {
        fn next(&mut self) -> f32 {
            self.0 ^= self.0 << 13;
            self.0 ^= self.0 >> 7;
            self.0 ^= self.0 << 17;
            (self.0 >> 40) as f32 / (1u64 << 24) as f32
        }
    }

    #[test]
    fn random_outlines_cover_themselves_once() {
        let mut rng = Rng(0x9e37_79b9_7f4a_7c15);
        let (mut swept, mut direct) = (0, 0);
        for case in 0..1000 {
            // Star-shaped outlines, and outlines through random points
            // (crossing themselves), on the grid and off it.
            let n = 3 + (rng.next() * 24.0) as usize;
            let snap = case % 3 == 0;
            let pts: Vec<(f32, f32)> = (0..n)
                .map(|i| {
                    let (x, y) = if case % 2 == 0 {
                        let a = i as f32 / n as f32 * std::f32::consts::TAU;
                        let r = 5.0 + rng.next() * 45.0;
                        (50.0 + r * a.cos(), 50.0 + r * a.sin())
                    } else {
                        (rng.next() * 100.0, rng.next() * 100.0)
                    };
                    if snap {
                        (x.round() / 4.0, y.round() / 4.0)
                    } else {
                        (x, y)
                    }
                })
                .collect();
            let rule = if case % 4 < 2 {
                FillRule::NonZero
            } else {
                FillRule::EvenOdd
            };
            swept += usize::from(check(&polygon(&pts), rule));
            // Taken as it is, the outline is its own loop: the sweep takes it
            // only where it neither crosses nor touches itself, and then
            // covers it once.
            let raw: Vec<Point> = pts.iter().map(|&(x, y)| Point::new(x, y)).collect();
            let mut ring = Vec::new();
            for p in raw {
                let snapped = |p: Point| ((p.x * 256.0).round(), (p.y * 256.0).round());
                if ring
                    .last()
                    .is_none_or(|&q: &Point| snapped(q) != snapped(p))
                {
                    ring.push(p);
                }
            }
            if ring.len() >= 3 {
                match verdict_loops(&ring, std::slice::from_ref(&(0..ring.len()))) {
                    Ok(true) => direct += 1,
                    Ok(false) => {}
                    Err(e) => panic!("{e} taking {pts:?} as it is"),
                }
            }
        }
        // Snapping crossings to the grid seldom leaves loops crossing.
        assert!(swept * 100 >= 1000 * 99, "the sweep took {swept} of 1000");
        // Half the outlines are star-shaped, so simple.
        assert!(
            direct * 3 >= 1000,
            "the sweep took {direct} of 1000 as they are"
        );
    }
}
