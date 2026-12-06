//! A content stream: the operators that draw a page, a form or a glyph.

use std::f32::consts::{FRAC_1_SQRT_2, FRAC_PI_2, LN_2, SQRT_2};

use viso::render::{CornerShape, Corners, PathCmd, Point, Rect, SmoothCorner};

use crate::object::num;

/// How far a cubic's control points sit along the tangent for a quarter
/// circle.
const KAPPA: f32 = 0.552_284_8;

/// The operators written so far.
#[derive(Debug, Default)]
pub(crate) struct Content {
    pub(crate) buf: Vec<u8>,
}

impl Content {
    /// Appends the numbers `values` and the operator `op` on a line.
    pub(crate) fn op(&mut self, values: &[f32], op: &str) {
        for &v in values {
            num(&mut self.buf, v);
            self.buf.push(b' ');
        }
        self.buf.extend_from_slice(op.as_bytes());
        self.buf.push(b'\n');
    }

    /// Appends a resource name and the operator `op`: `/Name op`.
    pub(crate) fn named(&mut self, name: &str, op: &str) {
        self.buf.push(b'/');
        self.buf.extend_from_slice(name.as_bytes());
        self.buf.push(b' ');
        self.buf.extend_from_slice(op.as_bytes());
        self.buf.push(b'\n');
    }

    /// Appends `raw` as it is.
    pub(crate) fn raw(&mut self, raw: &[u8]) {
        self.buf.extend_from_slice(raw);
    }

    pub(crate) fn save(&mut self) {
        self.buf.extend_from_slice(b"q\n");
    }

    pub(crate) fn restore(&mut self) {
        self.buf.extend_from_slice(b"Q\n");
    }

    /// Concatenates the matrix `[a b c d e f]` onto the current one.
    pub(crate) fn transform(&mut self, m: [f32; 6]) {
        self.op(&m, "cm");
    }

    /// Sets the fill color to the sRGB `rgb`.
    pub(crate) fn fill_rgb(&mut self, rgb: [f32; 3]) {
        self.op(&rgb, "rg");
    }

    /// Sets the stroke color to the sRGB `rgb`.
    pub(crate) fn stroke_rgb(&mut self, rgb: [f32; 3]) {
        self.op(&rgb, "RG");
    }

    pub(crate) fn rect(&mut self, r: Rect) {
        self.op(&[r.x, r.y, r.w, r.h], "re");
    }

    /// Adds `r` with corners `corners` (normalized against it) as a closed
    /// subpath, clockwise on screen: each corner as far round as twice its
    /// radius, up to half the shorter side, as the screen draws it.
    pub(crate) fn rrect(&mut self, r: Rect, corners: Corners) {
        self.edge(r, corners, 0.0);
    }

    /// Adds the edge `by` in from that of `r` with corners `corners`
    /// (normalized against `r`), as a closed subpath, clockwise on screen:
    /// the inner edge of a border `by` wide.
    pub(crate) fn rrect_inside(&mut self, r: Rect, corners: Corners, by: f32) {
        self.edge(r, corners, by);
    }

    fn edge(&mut self, r: Rect, corners: Corners, by: f32) {
        let c = corners.normalized(r.w, r.h);
        let cap = 0.5 * r.w.min(r.h);
        let b = inset(r, by);
        let half = [0.5 * b.w, 0.5 * b.h];
        let curve = |radius: f32| Curve::of((2.0 * radius).min(cap), c.shape, by, half);
        let (x0, y0, x1, y1) = (b.x, b.y, b.x + b.w, b.y + b.h);
        // Each corner: the box's corner, the way back along the side the
        // path comes in on, the way out along the side it leaves on, and
        // its curve.
        let all = [
            ([x1, y0], [-1.0, 0.0], [0.0, 1.0], curve(c.right_top)),
            ([x1, y1], [0.0, -1.0], [-1.0, 0.0], curve(c.right_bottom)),
            ([x0, y1], [1.0, 0.0], [0.0, -1.0], curve(c.left_bottom)),
            ([x0, y0], [0.0, 1.0], [1.0, 0.0], curve(c.left_top)),
        ];
        if all.iter().all(|corner| matches!(corner.3, Curve::Sharp)) {
            self.rect(b);
            return;
        }
        let (corner, _, out, last) = all[3];
        let reach = last.reach();
        self.op(
            &[corner[0] + out[0] * reach, corner[1] + out[1] * reach],
            "m",
        );
        for (corner, back, out, curve) in all {
            let at = |s: f32, t: f32| {
                [
                    corner[0] + back[0] * s + out[0] * t,
                    corner[1] + back[1] * s + out[1] * t,
                ]
            };
            self.op(&at(curve.reach(), 0.0), "l");
            self.corner(&at, curve);
        }
        self.op(&[], "h");
    }

    /// Adds `curve` on to its end, `at` placing a point `s` back along the
    /// side the path comes in on and `t` out along the side it leaves on.
    fn corner(&mut self, at: &dyn Fn(f32, f32) -> [f32; 2], curve: Curve) {
        let reach = curve.reach();
        let end = at(0.0, reach);
        let cubic = |c: &mut Self, p1: [f32; 2], p2: [f32; 2], p3: [f32; 2]| {
            let (p1, p2, p3) = (at(p1[0], p1[1]), at(p2[0], p2[1]), at(p3[0], p3[1]));
            c.op(&[p1[0], p1[1], p2[0], p2[1], p3[0], p3[1]], "c");
        };
        match curve {
            Curve::Sharp => {}
            Curve::Convex { n, .. } if n <= 1.0 + 1e-4 => self.op(&end, "l"),
            Curve::Convex { r, n: 2.0 } => {
                let q = (1.0 - KAPPA) * r;
                cubic(self, [q, 0.0], [0.0, q], [0.0, r]);
            }
            Curve::Concave { r, g, n } if n >= NOTCH_N => {
                let k = r - g;
                self.op(&at(k, k), "l");
                self.op(&end, "l");
            }
            Curve::Concave { r, g: 0.0, n: 2.0 } => {
                let q = KAPPA * r;
                cubic(self, [r, q], [q, r], [0.0, r]);
            }
            Curve::Convex { r, n } => {
                // About its inner corner, from its start on the side it comes
                // in on, at a right angle, to its end.
                let place = |phi: f32| {
                    let ([x, y], [dx, dy]) = superellipse(phi, n);
                    ([r * (1.0 - x), r * (1.0 - y)], [-r * dx, -r * dy])
                };
                self.hermite(cubic, place, FRAC_PI_2, 0.0, n);
            }
            Curve::Smooth(corner) => {
                // About the center of its reach, as a convex curve is.
                let r = corner.reach;
                let unit = SmoothCorner {
                    reach: 1.0,
                    ..corner
                };
                let place = |phi: f32| {
                    let ([x, y], [dx, dy]) = unit.point(phi);
                    ([r * (1.0 - x), r * (1.0 - y)], [-r * dx, -r * dy])
                };
                self.hermite(cubic, place, FRAC_PI_2, 0.0, 8.0);
            }
            Curve::Concave { r, g, n } => {
                // About a point `g` out past the box's corner each way,
                // between where it crosses the two sides.
                let y = g / r;
                let x = (1.0 - y.powf(n)).max(0.0).powf(1.0 / n);
                let from = y.atan2(x);
                let place = |phi: f32| {
                    let ([x, y], [dx, dy]) = superellipse(phi, n);
                    ([r * x - g, r * y - g], [r * dx, r * dy])
                };
                self.hermite(cubic, place, from, FRAC_PI_2 - from, n);
            }
        }
    }

    /// Adds the curve `place` gives over its angle from `from` to `to`,
    /// each piece a cubic meeting it, and its direction, at both ends; a
    /// squarer curve, `n` larger, bends harder at its middle and takes more.
    fn hermite(
        &mut self,
        cubic: impl Fn(&mut Self, [f32; 2], [f32; 2], [f32; 2]),
        place: impl Fn(f32) -> ([f32; 2], [f32; 2]),
        from: f32,
        to: f32,
        n: f32,
    ) {
        let pieces = if n > 4.0 { 8 } else { 4 };
        let step = (to - from) / pieces as f32;
        let (mut p0, mut d0) = place(from);
        for i in 1..=pieces {
            let (p3, d3) = place(from + step * i as f32);
            let third = step / 3.0;
            let p1 = [p0[0] + d0[0] * third, p0[1] + d0[1] * third];
            let p2 = [p3[0] - d3[0] * third, p3[1] - d3[1] * third];
            cubic(self, p1, p2, p3);
            (p0, d0) = (p3, d3);
        }
    }

    /// Adds the ellipse inscribed in `r` as a closed subpath.
    pub(crate) fn ellipse(&mut self, r: Rect) {
        let (rx, ry) = (r.w * 0.5, r.h * 0.5);
        let (cx, cy) = (r.x + rx, r.y + ry);
        let (kx, ky) = (rx * KAPPA, ry * KAPPA);
        self.op(&[cx + rx, cy], "m");
        self.op(&[cx + rx, cy + ky, cx + kx, cy + ry, cx, cy + ry], "c");
        self.op(&[cx - kx, cy + ry, cx - rx, cy + ky, cx - rx, cy], "c");
        self.op(&[cx - rx, cy - ky, cx - kx, cy - ry, cx, cy - ry], "c");
        self.op(&[cx + kx, cy - ry, cx + rx, cy - ky, cx + rx, cy], "c");
        self.op(&[], "h");
    }

    /// Adds the outline `cmds`, quadratics raised to cubics.
    pub(crate) fn path(&mut self, cmds: &[PathCmd]) {
        let mut at = Point { x: 0.0, y: 0.0 };
        let mut start = at;
        for cmd in cmds {
            match *cmd {
                PathCmd::MoveTo(p) => {
                    self.op(&[p.x, p.y], "m");
                    at = p;
                    start = p;
                }
                PathCmd::LineTo(p) => {
                    self.op(&[p.x, p.y], "l");
                    at = p;
                }
                PathCmd::QuadTo(q, p) => {
                    let c1 = lerp(at, q, 2.0 / 3.0);
                    let c2 = lerp(p, q, 2.0 / 3.0);
                    self.op(&[c1.x, c1.y, c2.x, c2.y, p.x, p.y], "c");
                    at = p;
                }
                PathCmd::CubicTo(c1, c2, p) => {
                    self.op(&[c1.x, c1.y, c2.x, c2.y, p.x, p.y], "c");
                    at = p;
                }
                PathCmd::Close => {
                    self.op(&[], "h");
                    at = start;
                }
            }
        }
    }
}

fn lerp(a: Point, b: Point, t: f32) -> Point {
    Point {
        x: a.x + (b.x - a.x) * t,
        y: a.y + (b.y - a.y) * t,
    }
}

/// `r` grown by `by` on every side (shrunk for a negative `by`), never
/// below empty.
pub(crate) fn inset(r: Rect, by: f32) -> Rect {
    let w = (r.w - 2.0 * by).max(0.0);
    let h = (r.h - 2.0 * by).max(0.0);
    Rect::new(r.x + by.min(r.w * 0.5), r.y + by.min(r.h * 0.5), w, h)
}

/// The exponent past which a concave corner draws as a square notch.
const NOTCH_N: f32 = 200.0;

/// How a corner's curve runs, in the corner's own frame: `s` back along
/// the side the path comes in on, `t` out along the side it leaves on,
/// from the box's corner.
#[derive(Debug, Clone, Copy, PartialEq)]
enum Curve {
    /// None: the sides meet at the corner.
    Sharp,
    /// A quarter of `|x|^n + |y|^n = 1`, `r` across, about `(r, r)`,
    /// bulging toward the corner.
    Convex { r: f32, n: f32 },
    /// One `r` across about `(-g, -g)`, bowed away from the corner, between
    /// where it crosses the sides.
    Concave { r: f32, g: f32, n: f32 },
    /// A smooth corner reaching `reach` along each side.
    Smooth(SmoothCorner),
}

impl Curve {
    /// The curve of a corner `k` round, of shape `shape`, as it lies `by`
    /// in from the box's edge: the inner edge of a border `by` wide, as far
    /// in from the outer all along, on a box `half` from its center each
    /// way. A smooth corner's inner edge is the curve of its radius less
    /// the border.
    fn of(k: f32, shape: CornerShape, by: f32, half: [f32; 2]) -> Curve {
        let s = shape.k();
        if k <= 0.0 || shape == CornerShape::SQUARE {
            return Curve::Sharp;
        }
        if shape.is_smooth() {
            let corner = SmoothCorner::of(k - by, half);
            return if corner.reach > 0.0 {
                Curve::Smooth(corner)
            } else {
                Curve::Sharp
            };
        }
        let n = s.abs().exp2();
        if s < 0.0 {
            // A concave curve keeps to its centre past the corner, larger
            // by as much as the edge comes in.
            return Curve::Concave {
                r: k + by,
                g: by,
                n,
            };
        }
        if by <= 0.0 {
            return Curve::Convex { r: k, n };
        }
        if s == 0.0 {
            // A bevel's cut, `by` in from it, meets the sides `by` in.
            let r = k - (2.0 - SQRT_2) * by;
            return if r > 0.0 {
                Curve::Convex { r, n: 1.0 }
            } else {
                Curve::Sharp
            };
        }
        let r = k - by;
        if r <= 0.0 {
            return Curve::Sharp;
        }
        if n == 2.0 {
            return Curve::Convex { r, n };
        }
        // The curve meeting the sides `by` in and crossing the diagonal `by`
        // in from the outer: as near the outer's inside as one shape comes.
        let gap = k * (1.0 - 0.5f32.powf(1.0 / n)) - (1.0 - FRAC_1_SQRT_2) * by;
        let d = (1.0 - gap / r).clamp(0.5, 0.999);
        let n = (-LN_2 / d.ln()).clamp(1.0, 128.0);
        Curve::Convex { r, n }
    }

    /// How far from the box's corner it meets each side.
    fn reach(self) -> f32 {
        match self {
            Curve::Sharp => 0.0,
            Curve::Convex { r, .. } => r,
            Curve::Smooth(corner) => corner.reach,
            Curve::Concave { r, g, .. } if g <= 0.0 => r,
            Curve::Concave { r, g, n } => (r.powf(n) - g.powf(n)).max(0.0).powf(1.0 / n) - g,
        }
    }
}

/// The point on `|x|^n + |y|^n = 1` at polar angle `phi` in the first
/// quadrant, and how fast it moves with the angle.
fn superellipse(phi: f32, n: f32) -> ([f32; 2], [f32; 2]) {
    let (sin, cos) = phi.sin_cos();
    let (sin, cos) = (sin.max(0.0), cos.max(0.0));
    let f = cos.powf(n) + sin.powf(n);
    let rho = f.powf(-1.0 / n);
    let drho = -rho * (sin.powf(n - 1.0) * cos - cos.powf(n - 1.0) * sin) / f;
    (
        [rho * cos, rho * sin],
        [drho * cos - rho * sin, drho * sin + rho * cos],
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    type Op = (Vec<f32>, String);

    /// The path `edge` writes for `r` with `corners`, `by` in, as numbers
    /// and operators.
    fn path(r: Rect, corners: Corners, by: f32) -> Vec<Op> {
        let mut c = Content::default();
        c.edge(r, corners, by);
        std::str::from_utf8(&c.buf)
            .unwrap()
            .lines()
            .map(|line| {
                let mut words: Vec<&str> = line.split(' ').collect();
                let op = words.pop().unwrap().to_owned();
                (words.iter().map(|w| w.parse().unwrap()).collect(), op)
            })
            .collect()
    }

    /// Points along each cubic of `ops`, its start the point before it.
    fn along(ops: &[Op]) -> Vec<[f32; 2]> {
        let mut at = [0.0; 2];
        let mut points = Vec::new();
        for (v, op) in ops {
            if op == "c" {
                for t in [0.125, 0.25, 0.5, 0.75, 0.875] {
                    let u = 1.0 - t;
                    let w = [u * u * u, 3.0 * u * u * t, 3.0 * u * t * t, t * t * t];
                    let pick =
                        |i: usize| w[0] * at[i] + w[1] * v[i] + w[2] * v[2 + i] + w[3] * v[4 + i];
                    points.push([pick(0), pick(1)]);
                }
            }
            if v.len() >= 2 {
                at = [v[v.len() - 2], v[v.len() - 1]];
            }
        }
        points
    }

    const BOX: Rect = Rect::new(0.0, 0.0, 100.0, 60.0);

    #[test]
    fn a_corner_draws_as_far_round_as_on_screen() {
        let round = path(BOX, Corners::uniform(5.0), 0.0);
        assert_eq!(round[0], (vec![10.0, 0.0], "m".to_owned()));
        assert_eq!(round[1], (vec![90.0, 0.0], "l".to_owned()));
        // No further round than half the shorter side.
        let pill = path(BOX, Corners::uniform(40.0), 0.0);
        assert_eq!(pill[0].0, vec![30.0, 0.0]);
        assert_eq!(path(BOX, Corners::SHARP, 0.0)[0].1, "re");
        let square = Corners::uniform(5.0).shaped(CornerShape::SQUARE);
        assert_eq!(path(BOX, square, 0.0)[0].1, "re");
    }

    #[test]
    fn a_squircle_keeps_to_its_curve() {
        let ops = path(
            BOX,
            Corners::uniform(10.0).shaped(CornerShape::SQUIRCLE),
            0.0,
        );
        assert_eq!(ops.iter().filter(|o| o.1 == "c").count(), 16);
        // Its middle on the diagonal where the screen's is.
        let d = 20.0 * (1.0 - 0.5f32.powf(0.25));
        assert!(
            ops.iter()
                .any(|(v, op)| op == "c" && (v[4] - d).abs() < 2e-3 && (v[5] - d).abs() < 2e-3),
            "{ops:?}"
        );
        // Along the top-left corner's cubics, within 0.4% of its curve.
        let mut checked = 0;
        for [x, y] in along(&ops) {
            // A cubic strays at most a hundredth of a point past a side.
            assert!(
                (-0.01..=100.01).contains(&x) && (-0.01..=60.01).contains(&y),
                "({x}, {y})"
            );
            if x < 20.0 && y < 20.0 {
                let (a, b) = (1.0 - x / 20.0, 1.0 - y / 20.0);
                let on = (a.powi(4) + b.powi(4)).powf(0.25);
                assert!((on - 1.0).abs() < 4e-3, "({x}, {y}): {on}");
                checked += 1;
            }
        }
        assert_eq!(checked, 20);
    }

    #[test]
    fn a_smooth_corner_reaches_further_and_keeps_to_its_curve() {
        let corners = Corners::uniform(10.0).shaped(CornerShape::SMOOTH);
        let ops = path(BOX, corners, 0.0);
        // Drawn 20 round, it reaches 30 along each side: half the shorter.
        assert_eq!(ops[0], (vec![30.0, 0.0], "m".to_owned()));
        let curve = SmoothCorner::of(20.0, [50.0, 30.0]);
        let mut checked = 0;
        for [x, y] in along(&ops) {
            if x < 30.0 && y < 30.0 {
                let q = [1.0 - x / 30.0, 1.0 - y / 30.0];
                assert!(curve.edge(q).abs() * 30.0 < 0.01, "({x}, {y})");
                checked += 1;
            }
        }
        assert_eq!(checked, 40);
        // A border's inner edge is the curve of the radius less it.
        let inner = path(BOX, corners, 4.0);
        let curve = SmoothCorner::of(16.0, [46.0, 26.0]);
        assert_eq!(inner[0].0, vec![4.0 + curve.reach, 4.0]);
    }

    #[test]
    fn a_bevel_is_a_cut_and_a_scoop_and_a_notch_cut_in() {
        let bevel = path(BOX, Corners::uniform(10.0).shaped(CornerShape::BEVEL), 0.0);
        assert!(bevel.iter().all(|o| o.1 != "c"));
        assert!(bevel.contains(&(vec![100.0, 20.0], "l".to_owned())));
        // A scoop is a quarter circle about the box's corner.
        let scoop = path(BOX, Corners::uniform(10.0).shaped(CornerShape::SCOOP), 0.0);
        assert_eq!(scoop.iter().filter(|o| o.1 == "c").count(), 4);
        for [x, y] in along(&scoop)
            .into_iter()
            .filter(|p| p[0] < 20.0 && p[1] < 20.0)
        {
            assert!((x.hypot(y) - 20.0).abs() < 0.02, "({x}, {y})");
        }
        let notch = path(BOX, Corners::uniform(10.0).shaped(CornerShape::NOTCH), 0.0);
        assert!(notch.contains(&(vec![20.0, 20.0], "l".to_owned())));
    }

    #[test]
    fn a_borders_inner_edge_lies_as_far_in_all_along() {
        let round = path(BOX, Corners::uniform(10.0), 4.0);
        assert_eq!(round[0].0, vec![20.0, 4.0]);
        // A bevel's cut 4 in from the outer one.
        let bevel = path(BOX, Corners::uniform(10.0).shaped(CornerShape::BEVEL), 4.0);
        let cut = |x: f32, y: f32| (x + y - 20.0) / 2f32.sqrt();
        let (v, _) = &bevel[0];
        assert!((cut(v[0], v[1]) - 4.0).abs() < 2e-3, "{bevel:?}");
        // A scoop's on the circle 4 wider about the box's corner.
        let scoop = path(BOX, Corners::uniform(10.0).shaped(CornerShape::SCOOP), 4.0);
        assert!((scoop[0].0[0] - (24f32 * 24.0 - 16.0).sqrt()).abs() < 2e-3);
        for [x, y] in along(&scoop)
            .into_iter()
            .filter(|p| p[0] < 24.0 && p[1] < 24.0)
        {
            assert!((x.hypot(y) - 24.0).abs() < 0.05, "({x}, {y})");
        }
        // A squircle's meets the sides 4 in and crosses the diagonal 4 in.
        let squircle = path(
            BOX,
            Corners::uniform(10.0).shaped(CornerShape::SQUIRCLE),
            4.0,
        );
        assert_eq!(squircle[0].0, vec![20.0, 4.0]);
        let d = 20.0 * (1.0 - 0.5f32.powf(0.25)) + 4.0 / 2f32.sqrt();
        assert!(
            squircle
                .iter()
                .any(|(v, op)| op == "c" && (v[4] - d).abs() < 2e-3 && (v[5] - d).abs() < 2e-3),
            "{squircle:?}"
        );
    }
}
