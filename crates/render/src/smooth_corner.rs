//! The smooth corner [`CornerShape::SMOOTH`](crate::CornerShape::SMOOTH)
//! draws: a curve whose curvature, and the rate it changes at, are both zero
//! where it meets the straight sides, so no edge of light or shading shows
//! where a side turns into the corner.
//!
//! In the corner's own frame, from the center of its reach and in units of
//! it, the curve is `f(x) + f(y) = 1` with `f(t) = t⁴ / (a + (1 − a) t²)`:
//! quartic where it meets a side, near a circle across its middle. A corner
//! of radius `R` reaches `L = min(1.6 R, m)` along each side, `m` half the
//! box's shorter side, and `a` puts the curve across the diagonal where a
//! round corner of `R` crosses it, so it reads as large as that one does.
//!
//! The shaders and the CPU raster evaluate the same curve; this is the
//! geometry the cold paths share: hit testing, a border's strip, a PDF path.

use std::f32::consts::FRAC_1_SQRT_2;

/// One smooth corner: how far it reaches along each side, and its
/// curve's parameter.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct SmoothCorner {
    /// How far from the box's corner, in points, the curve meets each side.
    pub reach: f32,
    /// The curve's `a`: `0` a quarter circle, larger flatter at its ends.
    pub a: f32,
}

impl SmoothCorner {
    /// How far a corner reaches along each side, as a share of its radius,
    /// when the box leaves it room.
    pub const REACH: f32 = 1.6;

    /// The least `a` a corner meeting straight sides takes: near a circle,
    /// it still meets them quartically.
    const LEAST_A: f32 = 0.02;

    /// The corner of radius `radius`, as drawn, on a box `half` from its
    /// center each way. A square box rounded by half its side is a circle;
    /// every other box keeps quartic joins, a pill's included.
    pub fn of(radius: f32, half: [f32; 2]) -> SmoothCorner {
        let m = half[0].min(half[1]).max(0.0);
        let radius = radius.clamp(0.0, m);
        let reach = (Self::REACH * radius).min(m);
        if reach <= 0.0 {
            return SmoothCorner { reach: 0.0, a: 0.0 };
        }
        let a = if half[0] == half[1] && radius >= half[0] {
            0.0
        } else {
            let v = 1.0 - (1.0 - FRAC_1_SQRT_2) * radius / reach;
            let v2 = v * v;
            ((2.0 * v2 * v2 - v2) / (1.0 - v2).max(1e-6)).max(Self::LEAST_A)
        };
        SmoothCorner { reach, a }
    }

    /// `f(t)` and its slope.
    #[inline]
    fn f(&self, t: f32) -> (f32, f32) {
        let a = self.a;
        let t2 = t * t;
        let den = (a + (1.0 - a) * t2).max(1e-12);
        (
            t2 * t2 / den,
            2.0 * t * t2 * (2.0 * a + (1.0 - a) * t2) / (den * den),
        )
    }

    /// How far, roughly, `q` lies outside the curve, in reaches, `q` from the
    /// center of its reach in reaches, neither part negative; negative
    /// inside. The root of the curve's value, less one, over its slope: a
    /// distance near the curve, which is where antialiasing reads it, exact
    /// for a circle; the shaders' `smooth_curve`.
    pub fn edge(&self, q: [f32; 2]) -> f32 {
        let (fx, gx) = self.f(q[0]);
        let (fy, gy) = self.f(q[1]);
        let s = fx + fy;
        2.0 * (s - s.sqrt()) / (gx * gx + gy * gy).sqrt().max(1e-6)
    }

    /// The way out of the curve at `q`, as [`edge`](Self::edge) takes it:
    /// its value's slope, not of unit length.
    pub fn slope(&self, q: [f32; 2]) -> [f32; 2] {
        [self.f(q[0]).1, self.f(q[1]).1]
    }

    /// Whether `q`, as [`edge`](Self::edge) takes it, lies on or inside
    /// the curve.
    pub fn holds(&self, q: [f32; 2]) -> bool {
        self.f(q[0]).0 + self.f(q[1]).0 <= 1.0
    }

    /// The point of the curve at polar angle `phi` in `0..=π/2` from the
    /// center of its reach, in reaches, and how fast it moves with the
    /// angle.
    pub fn point(&self, phi: f32) -> ([f32; 2], [f32; 2]) {
        let (sin, cos) = phi.sin_cos();
        let (s, c) = (sin.max(0.0), cos.max(0.0));
        // On the curve `rho` lies between the unit circle, which it bulges
        // past, and the square's corner: Newton's steps, kept in that
        // bracket, from the corner, where the curve's value falls convexly.
        let (mut lo, mut hi) = (1.0f32, std::f32::consts::SQRT_2);
        let mut rho = hi;
        for _ in 0..16 {
            let (fx, gx) = self.f(rho * c);
            let (fy, gy) = self.f(rho * s);
            let g = fx + fy - 1.0;
            if g.abs() < 1e-7 {
                break;
            }
            if g > 0.0 {
                hi = rho;
            } else {
                lo = rho;
            }
            let d = c * gx + s * gy;
            let next = if d > 1e-9 { rho - g / d } else { lo };
            rho = if next > lo && next < hi {
                next
            } else {
                0.5 * (lo + hi)
            };
            if hi - lo < 1e-6 {
                break;
            }
        }
        let [gx, gy] = self.slope([rho * c, rho * s]);
        let by_rho = c * gx + s * gy;
        let by_phi = rho * (c * gy - s * gx);
        let drho = if by_rho > 1e-9 { -by_phi / by_rho } else { 0.0 };
        ([rho * c, rho * s], [drho * c - rho * s, drho * s + rho * c])
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::f32::consts::FRAC_PI_2;

    /// The curve's height at `x` along it, by the closed form, `f(y) =
    /// 1 − f(x)` being a quadratic in `y²`; in doubles, so differences of
    /// it are curvatures.
    fn y_at(a: f64, x: f64) -> f64 {
        let f = x.powi(4) / (a + (1.0 - a) * x * x);
        let k = (1.0 - f).max(0.0);
        let b = k * (1.0 - a);
        ((b + (b * b + 4.0 * k * a).sqrt()) * 0.5).sqrt()
    }

    /// The curvature of the curve at `x`, in reaches.
    fn curvature(a: f64, x: f64) -> f64 {
        let h = 1e-4;
        let (y0, y1, y2) = (y_at(a, x - h), y_at(a, x), y_at(a, x + h));
        let d1 = (y2 - y0) / (2.0 * h);
        let d2 = (y2 - 2.0 * y1 + y0) / (h * h);
        d2.abs() / (1.0 + d1 * d1).powf(1.5)
    }

    #[test]
    fn it_crosses_the_diagonal_where_a_round_corner_does() {
        let c = SmoothCorner::of(10.0, [100.0, 60.0]);
        assert_eq!(c.reach, 16.0);
        assert!((c.a - 0.6718).abs() < 1e-3, "{}", c.a);
        // A round corner of 10 crosses the diagonal 10 (1 − 1/√2) in from
        // the box's corner on each axis.
        let gap = 10.0 * (1.0 - FRAC_1_SQRT_2);
        let v = (c.reach - gap) / c.reach;
        assert!(c.edge([v, v]).abs() < 1e-4, "{}", c.edge([v, v]));
    }

    #[test]
    fn its_curvature_rises_from_nothing_at_the_sides() {
        let c = SmoothCorner::of(10.0, [100.0, 60.0]);
        let a = c.a as f64;
        // Near a side the curvature grows as the square of the way in: it
        // and its slope are nothing where the side meets the curve.
        let (k1, k2) = (curvature(a, 0.01), curvature(a, 0.02));
        assert!(k1 < 1e-3, "{k1}");
        assert!((k2 / k1 - 4.0).abs() < 0.05, "{k1} {k2}");
        // Across its middle it bends little harder than the round corner of
        // the same size: 1.24 over its radius against 1, where a squircle as
        // large bends at 1.37.
        let peak = (1..400)
            .map(|i| curvature(a, i as f64 / 400.0 * 0.95))
            .fold(0.0f64, f64::max)
            / c.reach as f64
            * 10.0;
        assert!((1.2..1.3).contains(&peak), "{peak}");
    }

    #[test]
    fn a_pill_keeps_quartic_joins_and_a_square_at_half_its_side_is_a_circle() {
        let pill = SmoothCorner::of(30.0, [100.0, 30.0]);
        assert_eq!(pill.reach, 30.0);
        assert_eq!(pill.a, SmoothCorner::LEAST_A);
        let circle = SmoothCorner::of(30.0, [30.0, 30.0]);
        assert_eq!(circle.a, 0.0);
        for phi in [0.1, 0.5, 1.0, 1.4] {
            let ([x, y], _) = circle.point(phi);
            assert!(((x * x + y * y).sqrt() - 1.0).abs() < 1e-5);
        }
    }

    #[test]
    fn its_points_lie_on_it_and_move_along_it() {
        let c = SmoothCorner::of(8.0, [50.0, 40.0]);
        for i in 0..=16 {
            let phi = FRAC_PI_2 * i as f32 / 16.0;
            let (p, d) = c.point(phi);
            assert!(c.edge(p).abs() < 1e-4, "{phi}: {}", c.edge(p));
            let h = 1e-3;
            let (q, _) = c.point((phi + h).min(FRAC_PI_2));
            let (o, _) = c.point((phi - h).max(0.0));
            let span = (phi + h).min(FRAC_PI_2) - (phi - h).max(0.0);
            for k in 0..2 {
                let fd = (q[k] - o[k]) / span;
                assert!((fd - d[k]).abs() < 2e-2, "{phi} {k}: {fd} {}", d[k]);
            }
        }
        assert!(c.holds([0.5, 0.5]) && !c.holds([0.95, 0.95]));
    }

    #[test]
    fn its_edge_is_a_distance_within_a_pixel_of_the_curve() {
        // Within half a pixel, on a corner of a few pixels, the estimate is
        // within a twentieth of a pixel of the distance to the curve.
        let c = SmoothCorner::of(6.0, [13.0, 10.0]);
        let px = 1.0 / c.reach;
        let points: Vec<[f32; 2]> = (0..=400)
            .map(|i| c.point(FRAC_PI_2 * i as f32 / 400.0).0)
            .collect();
        for i in 0..=20 {
            let (p, _) = c.point(FRAC_PI_2 * i as f32 / 20.0);
            let n = c.slope(p);
            let len = (n[0] * n[0] + n[1] * n[1]).sqrt();
            for by in [-0.5, 0.5] {
                let q = [p[0] + n[0] / len * by * px, p[1] + n[1] / len * by * px];
                if q[0] <= 0.0 || q[1] <= 0.0 {
                    continue;
                }
                let near = points
                    .iter()
                    .map(|o| ((o[0] - q[0]).powi(2) + (o[1] - q[1]).powi(2)).sqrt())
                    .fold(f32::INFINITY, f32::min);
                let err = (c.edge(q).abs() - near) / px;
                assert!(err.abs() < 0.05, "{i} {by}: {err}");
            }
        }
    }
}
