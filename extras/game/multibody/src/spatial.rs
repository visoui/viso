//! Double-precision vectors, rotations and spatial (6D) algebra for the
//! articulated-body solver.
//!
//! A spatial motion vector is `[angular; linear]` and a spatial force
//! `[moment; force]`, both about a frame's origin in its coordinates. A
//! transform from frame A to frame B holds B's orientation (`e`, turning A
//! coordinates into B's) and B's origin in A coordinates (`r`). Sines and
//! cosines come from `libm`, so a step reproduces on every target.

use core::ops::{Add, AddAssign, Mul, Neg, Sub, SubAssign};

use viso_behavior::native::{Quat, Vec3};

/// A 3-vector.
#[derive(Debug, Clone, Copy, PartialEq, Default)]
pub struct V3 {
    pub x: f64,
    pub y: f64,
    pub z: f64,
}

impl V3 {
    pub const ZERO: V3 = V3::new(0.0, 0.0, 0.0);

    pub const fn new(x: f64, y: f64, z: f64) -> V3 {
        V3 { x, y, z }
    }

    /// The vector of single-precision `v`.
    pub fn from_f32(v: Vec3) -> V3 {
        V3::new(f64::from(v.x), f64::from(v.y), f64::from(v.z))
    }

    /// It, rounded to single precision.
    pub fn to_f32(self) -> Vec3 {
        Vec3::new(self.x as f32, self.y as f32, self.z as f32)
    }

    pub fn dot(self, o: V3) -> f64 {
        self.x * o.x + self.y * o.y + self.z * o.z
    }

    pub fn cross(self, o: V3) -> V3 {
        V3::new(
            self.y * o.z - self.z * o.y,
            self.z * o.x - self.x * o.z,
            self.x * o.y - self.y * o.x,
        )
    }

    pub fn length(self) -> f64 {
        self.dot(self).sqrt()
    }

    /// It scaled to unit length, or zero when it has none.
    pub fn normalized(self) -> V3 {
        let n = self.length();
        if n > 1e-12 {
            self * (1.0 / n)
        } else {
            V3::ZERO
        }
    }

    /// Its `k`th component.
    pub fn at(self, k: usize) -> f64 {
        match k {
            0 => self.x,
            1 => self.y,
            _ => self.z,
        }
    }

    /// The unit vector along axis `k`.
    pub fn unit(k: usize) -> V3 {
        match k {
            0 => V3::new(1.0, 0.0, 0.0),
            1 => V3::new(0.0, 1.0, 0.0),
            _ => V3::new(0.0, 0.0, 1.0),
        }
    }

    /// Two unit vectors perpendicular to unit `self` and to each other.
    pub fn tangents(self) -> (V3, V3) {
        let a = if self.x.abs() < 0.57 {
            V3::new(1.0, 0.0, 0.0)
        } else {
            V3::new(0.0, 1.0, 0.0)
        };
        let t = self.cross(a).normalized();
        (t, self.cross(t))
    }

    /// Componentwise product.
    pub fn mul_each(self, o: V3) -> V3 {
        V3::new(self.x * o.x, self.y * o.y, self.z * o.z)
    }

    pub fn abs(self) -> V3 {
        V3::new(self.x.abs(), self.y.abs(), self.z.abs())
    }
}

impl Add for V3 {
    type Output = V3;
    fn add(self, o: V3) -> V3 {
        V3::new(self.x + o.x, self.y + o.y, self.z + o.z)
    }
}

impl Sub for V3 {
    type Output = V3;
    fn sub(self, o: V3) -> V3 {
        V3::new(self.x - o.x, self.y - o.y, self.z - o.z)
    }
}

impl Neg for V3 {
    type Output = V3;
    fn neg(self) -> V3 {
        V3::new(-self.x, -self.y, -self.z)
    }
}

impl Mul<f64> for V3 {
    type Output = V3;
    fn mul(self, s: f64) -> V3 {
        V3::new(self.x * s, self.y * s, self.z * s)
    }
}

impl AddAssign for V3 {
    fn add_assign(&mut self, o: V3) {
        *self = *self + o;
    }
}

impl SubAssign for V3 {
    fn sub_assign(&mut self, o: V3) {
        *self = *self - o;
    }
}

/// A 3×3 matrix by rows.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct M3 {
    pub r: [V3; 3],
}

impl M3 {
    pub const IDENTITY: M3 = M3 {
        r: [
            V3::new(1.0, 0.0, 0.0),
            V3::new(0.0, 1.0, 0.0),
            V3::new(0.0, 0.0, 1.0),
        ],
    };

    pub fn mul_v(&self, v: V3) -> V3 {
        V3::new(self.r[0].dot(v), self.r[1].dot(v), self.r[2].dot(v))
    }

    /// Its transpose times `v`.
    pub fn tmul_v(&self, v: V3) -> V3 {
        self.r[0] * v.x + self.r[1] * v.y + self.r[2] * v.z
    }

    pub fn transpose(&self) -> M3 {
        let c = |k: usize| V3::new(self.r[0].at(k), self.r[1].at(k), self.r[2].at(k));
        M3 {
            r: [c(0), c(1), c(2)],
        }
    }

    pub fn mul(&self, o: &M3) -> M3 {
        let t = o.transpose();
        let row = |i: usize| {
            V3::new(
                self.r[i].dot(t.r[0]),
                self.r[i].dot(t.r[1]),
                self.r[i].dot(t.r[2]),
            )
        };
        M3 {
            r: [row(0), row(1), row(2)],
        }
    }

    /// Entry `(i, j)`.
    pub fn at(&self, i: usize, j: usize) -> f64 {
        self.r[i].at(j)
    }
}

/// A unit quaternion: a rotation.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Q {
    pub w: f64,
    pub x: f64,
    pub y: f64,
    pub z: f64,
}

impl Default for Q {
    fn default() -> Q {
        Q::IDENTITY
    }
}

impl Q {
    pub const IDENTITY: Q = Q {
        w: 1.0,
        x: 0.0,
        y: 0.0,
        z: 0.0,
    };

    pub fn from_f32(q: Quat) -> Q {
        Q {
            w: f64::from(q.w),
            x: f64::from(q.x),
            y: f64::from(q.y),
            z: f64::from(q.z),
        }
        .normalized()
    }

    pub fn to_f32(self) -> Quat {
        Quat::new(self.x as f32, self.y as f32, self.z as f32, self.w as f32)
    }

    /// The turn of `angle` radians about unit `axis`.
    pub fn from_axis_angle(axis: V3, angle: f64) -> Q {
        let (s, c) = (libm::sin(angle * 0.5), libm::cos(angle * 0.5));
        Q {
            w: c,
            x: axis.x * s,
            y: axis.y * s,
            z: axis.z * s,
        }
    }

    /// The turn by rotation vector `v`: about its direction by its length.
    pub fn from_rotation_vector(v: V3) -> Q {
        let angle = v.length();
        if angle < 1e-12 {
            return Q {
                w: 1.0,
                x: v.x * 0.5,
                y: v.y * 0.5,
                z: v.z * 0.5,
            }
            .normalized();
        }
        Q::from_axis_angle(v * (1.0 / angle), angle)
    }

    /// The turn `o` then `self`: their product.
    pub fn compose(self, o: Q) -> Q {
        Q {
            w: self.w * o.w - self.x * o.x - self.y * o.y - self.z * o.z,
            x: self.w * o.x + self.x * o.w + self.y * o.z - self.z * o.y,
            y: self.w * o.y - self.x * o.z + self.y * o.w + self.z * o.x,
            z: self.w * o.z + self.x * o.y - self.y * o.x + self.z * o.w,
        }
    }

    pub fn conj(self) -> Q {
        Q {
            w: self.w,
            x: -self.x,
            y: -self.y,
            z: -self.z,
        }
    }

    /// It scaled to unit length; the identity when it has none.
    pub fn normalized(self) -> Q {
        let n = (self.w * self.w + self.x * self.x + self.y * self.y + self.z * self.z).sqrt();
        if n > 1e-12 {
            let s = 1.0 / n;
            Q {
                w: self.w * s,
                x: self.x * s,
                y: self.y * s,
                z: self.z * s,
            }
        } else {
            Q::IDENTITY
        }
    }

    /// The rotation matrix: body coordinates to the frame it is in.
    pub fn to_m3(self) -> M3 {
        let Q { w, x, y, z } = self;
        M3 {
            r: [
                V3::new(
                    1.0 - 2.0 * (y * y + z * z),
                    2.0 * (x * y - w * z),
                    2.0 * (x * z + w * y),
                ),
                V3::new(
                    2.0 * (x * y + w * z),
                    1.0 - 2.0 * (x * x + z * z),
                    2.0 * (y * z - w * x),
                ),
                V3::new(
                    2.0 * (x * z - w * y),
                    2.0 * (y * z + w * x),
                    1.0 - 2.0 * (x * x + y * y),
                ),
            ],
        }
    }

    pub fn rotate(self, v: V3) -> V3 {
        self.to_m3().mul_v(v)
    }

    /// It turned on by body-frame angular velocity `w` for `h` seconds.
    pub fn integrate(self, w: V3, h: f64) -> Q {
        self.compose(Q::from_rotation_vector(w * h)).normalized()
    }
}

/// A spatial vector: `[angular; linear]` for motion, `[moment; force]` for
/// force.
#[derive(Debug, Clone, Copy, PartialEq, Default)]
pub struct Sv {
    pub a: V3,
    pub l: V3,
}

impl Sv {
    pub const ZERO: Sv = Sv {
        a: V3::ZERO,
        l: V3::ZERO,
    };

    pub const fn new(a: V3, l: V3) -> Sv {
        Sv { a, l }
    }

    pub fn dot(self, o: Sv) -> f64 {
        self.a.dot(o.a) + self.l.dot(o.l)
    }

    /// Component `k` of the six.
    pub fn at(self, k: usize) -> f64 {
        if k < 3 {
            self.a.at(k)
        } else {
            self.l.at(k - 3)
        }
    }

    /// The vector of six components.
    pub fn from_array(v: [f64; 6]) -> Sv {
        Sv::new(V3::new(v[0], v[1], v[2]), V3::new(v[3], v[4], v[5]))
    }

    /// Unit spatial vector `k`.
    pub fn unit(k: usize) -> Sv {
        let mut v = [0.0; 6];
        v[k] = 1.0;
        Sv::from_array(v)
    }

    /// The motion cross product `self ×m m`.
    pub fn cross_motion(self, m: Sv) -> Sv {
        Sv::new(self.a.cross(m.a), self.a.cross(m.l) + self.l.cross(m.a))
    }

    /// The force cross product `self ×f f`.
    pub fn cross_force(self, f: Sv) -> Sv {
        Sv::new(self.a.cross(f.a) + self.l.cross(f.l), self.a.cross(f.l))
    }
}

impl Add for Sv {
    type Output = Sv;
    fn add(self, o: Sv) -> Sv {
        Sv::new(self.a + o.a, self.l + o.l)
    }
}

impl Sub for Sv {
    type Output = Sv;
    fn sub(self, o: Sv) -> Sv {
        Sv::new(self.a - o.a, self.l - o.l)
    }
}

impl Neg for Sv {
    type Output = Sv;
    fn neg(self) -> Sv {
        Sv::new(-self.a, -self.l)
    }
}

impl Mul<f64> for Sv {
    type Output = Sv;
    fn mul(self, s: f64) -> Sv {
        Sv::new(self.a * s, self.l * s)
    }
}

impl AddAssign for Sv {
    fn add_assign(&mut self, o: Sv) {
        *self = *self + o;
    }
}

/// A transform from frame A to frame B.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Xf {
    /// B's orientation: A coordinates to B coordinates.
    pub e: M3,
    /// B's origin in A coordinates.
    pub r: V3,
}

impl Xf {
    pub const IDENTITY: Xf = Xf {
        e: M3::IDENTITY,
        r: V3::ZERO,
    };

    /// Motion `m` in A coordinates, in B's.
    pub fn motion(&self, m: Sv) -> Sv {
        Sv::new(self.e.mul_v(m.a), self.e.mul_v(m.l - self.r.cross(m.a)))
    }

    /// Force `f` in B coordinates, in A's: the transpose of `motion`.
    pub fn force_back(&self, f: Sv) -> Sv {
        let l = self.e.tmul_v(f.l);
        Sv::new(self.e.tmul_v(f.a) + self.r.cross(l), l)
    }

    /// The 6×6 motion transform matrix.
    pub fn matrix(&self) -> M6 {
        let mut x = [[0.0; 6]; 6];
        // [E 0; -E [r]x E]
        let rx = skew(self.r);
        let erx = self.e.mul(&rx);
        for i in 0..3 {
            for j in 0..3 {
                x[i][j] = self.e.at(i, j);
                x[i + 3][j + 3] = self.e.at(i, j);
                x[i + 3][j] = -erx.at(i, j);
            }
        }
        x
    }
}

/// The cross-product matrix of `v`.
pub fn skew(v: V3) -> M3 {
    M3 {
        r: [
            V3::new(0.0, -v.z, v.y),
            V3::new(v.z, 0.0, -v.x),
            V3::new(-v.y, v.x, 0.0),
        ],
    }
}

/// A 6×6 matrix by rows: a spatial inertia or transform.
pub type M6 = [[f64; 6]; 6];

/// `m` times spatial vector `v`.
pub fn m6_mul(m: &M6, v: Sv) -> Sv {
    let mut out = [0.0; 6];
    for (i, o) in out.iter_mut().enumerate() {
        let r = &m[i];
        *o =
            r[0] * v.a.x + r[1] * v.a.y + r[2] * v.a.z + r[3] * v.l.x + r[4] * v.l.y + r[5] * v.l.z;
    }
    Sv::from_array(out)
}

/// The spatial inertia of a body of `mass` and principal moments `inertia`
/// about its centre, in a frame at that centre along those axes.
pub fn rigid_inertia(mass: f64, inertia: V3) -> M6 {
    let mut m = [[0.0; 6]; 6];
    m[0][0] = inertia.x;
    m[1][1] = inertia.y;
    m[2][2] = inertia.z;
    m[3][3] = mass;
    m[4][4] = mass;
    m[5][5] = mass;
    m
}

/// Adds `xᵀ · i · x` to `out`: inertia `i` of frame B carried into frame A
/// by motion transform `x` from A to B.
pub fn add_congruence(out: &mut M6, x: &M6, i: &M6) {
    let mut ix = [[0.0; 6]; 6];
    for r in 0..6 {
        for c in 0..6 {
            let mut s = 0.0;
            for k in 0..6 {
                s += i[r][k] * x[k][c];
            }
            ix[r][c] = s;
        }
    }
    for r in 0..6 {
        for c in 0..6 {
            let mut s = 0.0;
            for k in 0..6 {
                s += x[k][r] * ix[k][c];
            }
            out[r][c] += s;
        }
    }
}

/// Inverts the leading `n`×`n` block of symmetric positive definite `m`
/// in place by Gauss–Jordan elimination; false when it is singular.
pub fn invert(m: &mut [[f64; 6]; 6], n: usize) -> bool {
    let mut inv = [[0.0; 6]; 6];
    for (i, row) in inv.iter_mut().enumerate().take(n) {
        row[i] = 1.0;
    }
    for col in 0..n {
        let mut pivot = col;
        for r in col + 1..n {
            if m[r][col].abs() > m[pivot][col].abs() {
                pivot = r;
            }
        }
        if m[pivot][col].abs() < 1e-300 {
            return false;
        }
        m.swap(col, pivot);
        inv.swap(col, pivot);
        let d = 1.0 / m[col][col];
        for c in 0..n {
            m[col][c] *= d;
            inv[col][c] *= d;
        }
        for r in 0..n {
            if r != col {
                let f = m[r][col];
                if f != 0.0 {
                    for c in 0..n {
                        m[r][c] -= f * m[col][c];
                        inv[r][c] -= f * inv[col][c];
                    }
                }
            }
        }
    }
    *m = inv;
    true
}
