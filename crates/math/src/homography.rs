//! A plane seen in perspective: [`Homography`], the 2D projective transform.

use crate::float::sin_cos;
use crate::rect::Rect;
use crate::transform::Affine2;
use crate::vec::Vec2;

/// Below this `w` a point lies at or behind the eye, and projects nowhere.
const NEAR_W: f32 = 1e-4;

/// A 2D projective transform: `(x, y)` lands at `(X / W, Y / W)`, where
/// `(X, Y, W) = cols[0]·x + cols[1]·y + cols[2]` — the columns are where the x
/// axis, the y axis and the origin go, in homogeneous coordinates.
///
/// It is what a turned plane looks like from a point in front of it: straight
/// lines stay straight, parallel ones meet at a vanishing point.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Homography {
    /// The images of the x axis, the y axis and the origin.
    pub cols: [[f32; 3]; 3],
}

impl Default for Homography {
    #[inline]
    fn default() -> Homography {
        Homography::IDENTITY
    }
}

impl Homography {
    /// The identity.
    pub const IDENTITY: Homography = Homography {
        cols: [[1.0, 0.0, 0.0], [0.0, 1.0, 0.0], [0.0, 0.0, 1.0]],
    };

    /// The affine transform `t`, as a projective one.
    #[inline]
    pub const fn from_affine(t: &Affine2) -> Homography {
        Homography {
            cols: [[t.a, t.b, 0.0], [t.c, t.d, 0.0], [t.e, t.f, 1.0]],
        }
    }

    /// A plane turned `rotate_x` radians about the horizontal line through
    /// `origin` (its top edge going away for a positive turn), then
    /// `rotate_y` about the vertical one (its right edge going away), seen
    /// from `perspective` units in front of `origin`. A `perspective` of `0`
    /// or less, or an infinite one, sees it from infinitely far: the turn
    /// only foreshortens.
    pub fn tilt(origin: Vec2, rotate_x: f32, rotate_y: f32, perspective: f32) -> Homography {
        let (sa, ca) = sin_cos(rotate_x);
        let (sb, cb) = sin_cos(rotate_y);
        // A point (x, y) from the origin turns to (cb·x + sb·sa·y, ca·y) at
        // depth z = sb·x - cb·sa·y away from the eye, and is seen scaled by
        // 1 / (1 + z / perspective).
        let k = if perspective > 0.0 && perspective.is_finite() {
            1.0 / perspective
        } else {
            0.0
        };
        let turn = Homography {
            cols: [
                [cb, 0.0, sb * k],
                [sb * sa, ca, -cb * sa * k],
                [0.0, 0.0, 1.0],
            ],
        };
        Homography::from_affine(&Affine2::translate(-origin.x, -origin.y))
            .then(&turn)
            .then(&Homography::from_affine(&Affine2::translate(
                origin.x, origin.y,
            )))
    }

    /// `self` first, then `rhs`.
    pub fn then(&self, rhs: &Homography) -> Homography {
        let col = |v: [f32; 3]| {
            let [a, b, c] = rhs.cols;
            [
                a[0] * v[0] + b[0] * v[1] + c[0] * v[2],
                a[1] * v[0] + b[1] * v[1] + c[1] * v[2],
                a[2] * v[0] + b[2] * v[1] + c[2] * v[2],
            ]
        };
        Homography {
            cols: self.cols.map(col),
        }
    }

    /// The same map for points `by` further up and left: where it takes a
    /// point of a target whose origin is `by`.
    pub fn rebased(&self, by: Vec2) -> Homography {
        Homography::from_affine(&Affine2::translate(by.x, by.y))
            .then(self)
            .then(&Homography::from_affine(&Affine2::translate(-by.x, -by.y)))
    }

    /// Whether it keeps parallel lines parallel: no perspective in it.
    #[inline]
    pub fn is_affine(&self) -> bool {
        self.cols[0][2] == 0.0 && self.cols[1][2] == 0.0 && self.cols[2][2] == 1.0
    }

    /// `(X, Y, W)` of `p`.
    #[inline]
    pub fn homogeneous(&self, p: Vec2) -> [f32; 3] {
        let [a, b, c] = self.cols;
        [
            a[0] * p.x + b[0] * p.y + c[0],
            a[1] * p.x + b[1] * p.y + c[1],
            a[2] * p.x + b[2] * p.y + c[2],
        ]
    }

    /// Where `p` lands, or `None` when it lies at or behind the eye.
    #[inline]
    pub fn apply(&self, p: Vec2) -> Option<Vec2> {
        let [x, y, w] = self.homogeneous(p);
        (w > NEAR_W && w.is_finite()).then(|| Vec2::new(x / w, y / w))
    }

    /// The determinant of the three columns: negative when the map mirrors
    /// what it takes (a plane turned to show its back), zero when it
    /// collapses it.
    pub fn determinant(&self) -> f32 {
        let [a, b, c] = self.cols;
        a[0] * (b[1] * c[2] - c[1] * b[2]) - b[0] * (a[1] * c[2] - c[1] * a[2])
            + c[0] * (a[1] * b[2] - b[1] * a[2])
    }

    /// The inverse, or `None` when it collapses the plane. Computed in `f64`:
    /// a cold-path operation (hit testing, a draw's setup), never per pixel.
    pub fn invert(&self) -> Option<Homography> {
        let m = self.cols.map(|c| c.map(f64::from));
        let [a, b, c] = m;
        // The adjugate's columns, each the cross product of two rows.
        let row = |i: usize| [a[i], b[i], c[i]];
        let cross = |u: [f64; 3], v: [f64; 3]| {
            [
                u[1] * v[2] - u[2] * v[1],
                u[2] * v[0] - u[0] * v[2],
                u[0] * v[1] - u[1] * v[0],
            ]
        };
        let (r0, r1, r2) = (row(0), row(1), row(2));
        let det = r0[0] * (r1[1] * r2[2] - r1[2] * r2[1]) - r0[1] * (r1[0] * r2[2] - r1[2] * r2[0])
            + r0[2] * (r1[0] * r2[1] - r1[1] * r2[0]);
        if !det.is_finite() || det.abs() < 1e-14 {
            return None;
        }
        // The inverse's rows are the adjugate's: cross products of columns.
        let (i0, i1, i2) = (cross(b, c), cross(c, a), cross(a, b));
        let inv = 1.0 / det;
        let at = |r: [f64; 3], j: usize| (r[j] * inv) as f32;
        Some(Homography {
            cols: [
                [at(i0, 0), at(i1, 0), at(i2, 0)],
                [at(i0, 1), at(i1, 1), at(i2, 1)],
                [at(i0, 2), at(i1, 2), at(i2, 2)],
            ],
        })
    }

    /// The box round where `r`'s corners land, or `None` when one of them
    /// lies at or behind the eye.
    pub fn bounds(&self, r: Rect) -> Option<Rect> {
        let mut out: Option<[f32; 4]> = None;
        for p in [
            Vec2::new(r.x, r.y),
            Vec2::new(r.x + r.w, r.y),
            Vec2::new(r.x, r.y + r.h),
            Vec2::new(r.x + r.w, r.y + r.h),
        ] {
            let q = self.apply(p)?;
            out = Some(match out {
                None => [q.x, q.y, q.x, q.y],
                Some([x0, y0, x1, y1]) => [x0.min(q.x), y0.min(q.y), x1.max(q.x), y1.max(q.y)],
            });
        }
        out.map(|[x0, y0, x1, y1]| Rect::from_ltrb(x0, y0, x1, y1))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn near(a: Vec2, b: Vec2) -> bool {
        (a.x - b.x).abs() < 1e-3 && (a.y - b.y).abs() < 1e-3
    }

    #[test]
    fn an_untilted_plane_maps_to_itself() {
        let h = Homography::tilt(Vec2::new(50.0, 40.0), 0.0, 0.0, 300.0);
        assert!(h.is_affine());
        let p = Vec2::new(12.0, 70.0);
        assert!(near(h.apply(p).unwrap(), p));
    }

    #[test]
    fn a_top_turned_away_narrows_and_the_origin_stays() {
        let o = Vec2::new(50.0, 50.0);
        let h = Homography::tilt(o, 0.6, 0.0, 200.0);
        assert!(near(h.apply(o).unwrap(), o));
        let top = h.apply(Vec2::new(100.0, 0.0)).unwrap().x - h.apply(Vec2::ZERO).unwrap().x;
        let bottom =
            h.apply(Vec2::new(100.0, 100.0)).unwrap().x - h.apply(Vec2::new(0.0, 100.0)).unwrap().x;
        assert!(top < 100.0 && bottom > 100.0 && top < bottom);
    }

    #[test]
    fn its_inverse_takes_each_point_back() {
        let h = Homography::tilt(Vec2::new(40.0, 30.0), 0.4, -0.7, 250.0)
            .then(&Homography::from_affine(&Affine2::translate(5.0, -3.0)));
        let inv = h.invert().unwrap();
        for p in [
            Vec2::new(0.0, 0.0),
            Vec2::new(80.0, 10.0),
            Vec2::new(33.0, 61.0),
        ] {
            assert!(near(inv.apply(h.apply(p).unwrap()).unwrap(), p));
        }
        let by = Vec2::new(7.0, 9.0);
        let p = Vec2::new(20.0, 20.0);
        let moved = h.rebased(by).apply(p - by).unwrap() + by;
        assert!(near(moved, h.apply(p).unwrap()));
    }

    #[test]
    fn turned_past_a_quarter_it_shows_its_back() {
        let o = Vec2::new(50.0, 50.0);
        assert!(Homography::tilt(o, 0.0, 1.0, 400.0).determinant() > 0.0);
        assert!(Homography::tilt(o, 0.0, 2.5, 400.0).determinant() < 0.0);
    }

    #[test]
    fn a_point_behind_the_eye_lands_nowhere() {
        let h = Homography::tilt(Vec2::ZERO, 0.0, 1.2, 50.0);
        assert!(h.apply(Vec2::new(-200.0, 0.0)).is_none());
        assert!(h.bounds(Rect::new(-200.0, -10.0, 400.0, 20.0)).is_none());
    }
}
