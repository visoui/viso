//! What an articulation is in the world: a [`Link`] and a [`Joint`] on each
//! of its bodies, [`Tendon`]s on entities of their own, and the
//! [`MultibodySettings`] resource.

use viso_behavior::native::{Quat, Vec3};
use viso_game::storage::Resource;
use viso_game::{EntityId, GRAVITY, NOBODY};

use crate::spatial::{Q, V3};

/// [`Link::joint`]: welded to its parent.
pub const FIXED: u16 = 0;
/// Turning about [`Link::axis`] by an angle in radians.
pub const REVOLUTE: u16 = 1;
/// Sliding along [`Link::axis`] by a distance in metres.
pub const PRISMATIC: u16 = 2;
/// Turning freely about the joint point.
pub const SPHERICAL: u16 = 3;
/// A base moving freely in the world: no parent.
pub const FLOATING: u16 = 4;

/// [`Link::shape`]: a box of half extents `half`.
pub const CUBOID: u16 = 0;
/// A ball of radius `half.x`.
pub const BALL: u16 = 1;
/// A capsule along its `y` of radius `half.x` and half height, caps
/// included, `half.y`.
pub const CAPSULE: u16 = 2;
/// Nothing to collide.
pub const SHAPELESS: u16 = u16::MAX;

viso_game::component! {
    "viso::game::multibody::Link",
    /// A body of an articulation and the joint to its `parent` (`NOBODY`
    /// for the world): of kind `joint`, about or along `axis` in the
    /// parent's body frame, at `parent_at` in the parent's frame and
    /// `child_at` in its own, its own frame turned by `child_rot` from the
    /// parent's when the joint stands at zero. A fixed base keeps its world
    /// pose in `parent_at` and `child_rot`. Its body frame is at its centre
    /// of mass, along its principal axes: `mass` kilograms, moments
    /// `inertia`; it collides as `shape` of half extents `half` with
    /// Coulomb `friction`.
    pub struct Link {
        pub parent: EntityId,
        pub joint: u16,
        pub axis: Vec3,
        pub parent_at: Vec3,
        pub child_at: Vec3,
        pub child_rot: Quat,
        pub mass: f32,
        pub inertia: Vec3,
        pub shape: u16,
        pub half: Vec3,
        pub friction: f32
    }
}

impl Link {
    /// A base at `at` turned by `rot`: fixed there, or floating from there.
    /// A unit ball of a kilogram until shaped.
    pub fn base(at: Vec3, rot: Quat, floating: bool) -> Link {
        Link {
            parent: NOBODY,
            joint: if floating { FLOATING } else { FIXED },
            axis: Vec3::new(0.0, 1.0, 0.0),
            parent_at: if floating { Vec3::ZERO } else { at },
            child_at: Vec3::ZERO,
            child_rot: if floating { Quat::IDENTITY } else { rot },
            mass: 1.0,
            inertia: Vec3::new(0.4, 0.4, 0.4),
            shape: SHAPELESS,
            half: Vec3::ZERO,
            friction: 0.6,
        }
    }

    /// A link joined to `parent` (`NOBODY` for the world, its pose then the
    /// identity) by a joint of `kind` at world point `anchor` about or along
    /// world direction `axis`, from where the parent is (`parent_pose`) and
    /// where this link is (`pose`) now: the joint stands at zero there.
    pub fn joined(
        kind: u16,
        parent: EntityId,
        parent_pose: (Vec3, Quat),
        pose: (Vec3, Quat),
        anchor: Vec3,
        axis: Vec3,
    ) -> Link {
        let (pp, pr) = (V3::from_f32(parent_pose.0), Q::from_f32(parent_pose.1));
        let (cp, cr) = (V3::from_f32(pose.0), Q::from_f32(pose.1));
        let anchor = V3::from_f32(anchor);
        let mut axis = pr.conj().rotate(V3::from_f32(axis)).normalized();
        if axis == V3::ZERO {
            axis = V3::new(0.0, 1.0, 0.0);
        }
        Link {
            parent,
            joint: kind.min(SPHERICAL),
            axis: axis.to_f32(),
            parent_at: pr.conj().rotate(anchor - pp).to_f32(),
            child_at: cr.conj().rotate(anchor - cp).to_f32(),
            child_rot: pr.conj().compose(cr).normalized().to_f32(),
            ..Link::base(Vec3::ZERO, Quat::IDENTITY, false)
        }
    }

    /// It as `shape` of half extents `half` and `density` kilograms per
    /// cubic metre, its mass and moments those of the solid.
    pub fn shaped(self, shape: u16, half: Vec3, density: f32) -> Link {
        let (mass, inertia) = solid(shape, V3::from_f32(half), f64::from(density.max(1e-6)));
        Link {
            shape,
            half,
            mass: mass as f32,
            inertia: inertia.to_f32(),
            ..self
        }
    }

    /// It of `mass` kilograms and principal moments `inertia`.
    pub fn with_mass(self, mass: f32, inertia: Vec3) -> Link {
        Link {
            mass,
            inertia,
            ..self
        }
    }

    /// It with Coulomb `friction` against the world.
    pub fn with_friction(self, friction: f32) -> Link {
        Link { friction, ..self }
    }
}

/// The mass and principal moments of solid `shape` of half extents `half`
/// at `density`.
pub(crate) fn solid(shape: u16, half: V3, density: f64) -> (f64, V3) {
    const PI: f64 = core::f64::consts::PI;
    let h = half.abs();
    match shape {
        BALL => {
            let r = h.x.max(1e-4);
            let m = density * 4.0 / 3.0 * PI * r * r * r;
            let i = 0.4 * m * r * r;
            (m, V3::new(i, i, i))
        }
        CAPSULE => {
            let r = h.x.max(1e-4);
            let len = 2.0 * (h.y - r).max(0.0);
            let mc = density * PI * r * r * len;
            let ms = density * 4.0 / 3.0 * PI * r * r * r;
            let iy = mc * r * r * 0.5 + ms * 0.4 * r * r;
            let ix = mc * (r * r * 0.25 + len * len / 12.0)
                + ms * (0.4 * r * r + len * len * 0.25 + 0.375 * len * r);
            (mc + ms, V3::new(ix, iy, ix))
        }
        _ => {
            let (x, y, z) = (h.x.max(1e-4), h.y.max(1e-4), h.z.max(1e-4));
            let m = density * 8.0 * x * y * z;
            let k = m / 3.0;
            (
                m,
                V3::new(
                    k * (y * y + z * z),
                    k * (x * x + z * z),
                    k * (x * x + y * y),
                ),
            )
        }
    }
}

viso_game::component! {
    "viso::game::multibody::Joint",
    /// The joint to a link's parent: where it stands and how it moves, and
    /// what acts on it.
    ///
    /// Its coordinates `q0`… and velocities `u0`…: an angle or a distance
    /// and its rate in `q0` and `u0` for a revolute or prismatic joint; a
    /// spherical one's turn as a quaternion `q0..q3` (`w, x, y, z`) and its
    /// angular velocity in the link's frame in `u0..u2`; a floating base's
    /// position in `q0..q2`, turn in `q3..q6`, angular then linear velocity
    /// in its own frame in `u0..u5`.
    ///
    /// When `limited`, a one-degree joint is kept between `lower` and
    /// `upper`. It is slowed by viscous `damping` (per radian or metre per
    /// second) and held by dry `friction` (newton-metres or newtons). Its
    /// motor pushes with `torque`, and its drive pulls it toward `target`
    /// at `speed` with `stiffness` and `drive_damping`, by at most `effort`
    /// (0 for no bound).
    pub struct Joint {
        pub q0: f64,
        pub q1: f64,
        pub q2: f64,
        pub q3: f64,
        pub q4: f64,
        pub q5: f64,
        pub q6: f64,
        pub u0: f64,
        pub u1: f64,
        pub u2: f64,
        pub u3: f64,
        pub u4: f64,
        pub u5: f64,
        pub limited: bool,
        pub lower: f32,
        pub upper: f32,
        pub damping: f32,
        pub friction: f32,
        pub torque: f32,
        pub target: f32,
        pub speed: f32,
        pub stiffness: f32,
        pub drive_damping: f32,
        pub effort: f32
    }
}

impl Default for Joint {
    fn default() -> Joint {
        Joint {
            q0: 0.0,
            q1: 0.0,
            q2: 0.0,
            q3: 0.0,
            q4: 0.0,
            q5: 0.0,
            q6: 0.0,
            u0: 0.0,
            u1: 0.0,
            u2: 0.0,
            u3: 0.0,
            u4: 0.0,
            u5: 0.0,
            limited: false,
            lower: 0.0,
            upper: 0.0,
            damping: 0.0,
            friction: 0.0,
            torque: 0.0,
            target: 0.0,
            speed: 0.0,
            stiffness: 0.0,
            drive_damping: 0.0,
            effort: 0.0,
        }
    }
}

impl Joint {
    /// A floating base's joint at `at` turned by `rot`, at rest.
    pub fn floating(at: Vec3, rot: Quat) -> Joint {
        let r = Q::from_f32(rot);
        Joint {
            q0: f64::from(at.x),
            q1: f64::from(at.y),
            q2: f64::from(at.z),
            q3: r.w,
            q4: r.x,
            q5: r.y,
            q6: r.z,
            ..Joint::default()
        }
    }

    /// A one-degree joint at `q`, moving at `u`.
    pub fn at(q: f64, u: f64) -> Joint {
        Joint {
            q0: q,
            u0: u,
            ..Joint::default()
        }
    }

    /// Its coordinates, in order.
    pub fn coordinates(&self) -> [f64; 7] {
        [
            self.q0, self.q1, self.q2, self.q3, self.q4, self.q5, self.q6,
        ]
    }

    /// Its velocities, in order.
    pub fn velocities(&self) -> [f64; 6] {
        [self.u0, self.u1, self.u2, self.u3, self.u4, self.u5]
    }

    /// Sets its coordinates and velocities, the first of each array.
    pub fn set_state(&mut self, q: &[f64], u: &[f64]) {
        let mut qq = self.coordinates();
        let mut uu = self.velocities();
        qq[..q.len()].copy_from_slice(q);
        uu[..u.len()].copy_from_slice(u);
        [
            self.q0, self.q1, self.q2, self.q3, self.q4, self.q5, self.q6,
        ] = qq;
        [self.u0, self.u1, self.u2, self.u3, self.u4, self.u5] = uu;
    }

    /// It kept between `lower` and `upper`.
    pub fn with_limits(self, lower: f32, upper: f32) -> Joint {
        Joint {
            limited: true,
            lower: lower.min(upper),
            upper: upper.max(lower),
            ..self
        }
    }

    /// It driven toward `target` at `speed` with `stiffness` and `damping`,
    /// by at most `effort` (0 for no bound).
    pub fn with_drive(
        self,
        target: f32,
        speed: f32,
        stiffness: f32,
        damping: f32,
        effort: f32,
    ) -> Joint {
        Joint {
            target,
            speed,
            stiffness,
            drive_damping: damping,
            effort,
            ..self
        }
    }
}

viso_game::component! {
    "viso::game::multibody::Tendon",
    /// A fixed tendon: a length `ka·qa + kb·qb + kc·qc + kd·qd` over up to
    /// four one-degree joints of one articulation (`NOBODY` for none),
    /// sprung toward `rest` by `stiffness` and `damping`, and, when
    /// `limited`, kept between `lower` and `upper`.
    pub struct Tendon {
        pub a: EntityId,
        pub b: EntityId,
        pub c: EntityId,
        pub d: EntityId,
        pub ka: f32,
        pub kb: f32,
        pub kc: f32,
        pub kd: f32,
        pub rest: f32,
        pub stiffness: f32,
        pub damping: f32,
        pub limited: bool,
        pub lower: f32,
        pub upper: f32
    }
}

impl Tendon {
    /// A tendon coupling `a` and `b` as `qa + ratio·qb`, sprung to zero.
    pub fn couple(a: EntityId, b: EntityId, ratio: f32, stiffness: f32, damping: f32) -> Tendon {
        Tendon {
            a,
            b,
            c: NOBODY,
            d: NOBODY,
            ka: 1.0,
            kb: ratio,
            kc: 0.0,
            kd: 0.0,
            rest: 0.0,
            stiffness,
            damping,
            limited: false,
            lower: 0.0,
            upper: 0.0,
        }
    }

    /// Its terms: each joint and its coefficient.
    pub fn terms(&self) -> [(EntityId, f32); 4] {
        [
            (self.a, self.ka),
            (self.b, self.kb),
            (self.c, self.kc),
            (self.d, self.kd),
        ]
    }
}

/// How articulations are stepped: the gravity they fall by, the ground
/// plane they stand on (its height, if any, and friction), the substeps a
/// tick is cut into and the solver's iterations per substep.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct MultibodySettings {
    pub gravity: [f64; 3],
    pub ground: Option<f64>,
    pub ground_friction: f64,
    pub substeps: u32,
    pub iterations: u32,
}

impl Default for MultibodySettings {
    fn default() -> MultibodySettings {
        MultibodySettings {
            gravity: [0.0, -f64::from(GRAVITY), 0.0],
            ground: None,
            ground_friction: 0.8,
            substeps: 4,
            iterations: 8,
        }
    }
}

impl Resource for MultibodySettings {
    const NAME: &'static str = "viso::game::multibody::MultibodySettings";

    fn save(&self, out: &mut Vec<u8>) -> bool {
        for g in self.gravity {
            out.extend_from_slice(&g.to_le_bytes());
        }
        out.push(u8::from(self.ground.is_some()));
        out.extend_from_slice(&self.ground.unwrap_or(0.0).to_le_bytes());
        out.extend_from_slice(&self.ground_friction.to_le_bytes());
        out.extend_from_slice(&self.substeps.to_le_bytes());
        out.extend_from_slice(&self.iterations.to_le_bytes());
        true
    }

    fn load(bytes: &[u8]) -> Option<MultibodySettings> {
        if bytes.len() != 8 * 3 + 1 + 8 + 8 + 4 + 4 {
            return None;
        }
        let f = |at: usize| f64::from_le_bytes(bytes[at..at + 8].try_into().expect("8 bytes"));
        let u = |at: usize| u32::from_le_bytes(bytes[at..at + 4].try_into().expect("4 bytes"));
        Some(MultibodySettings {
            gravity: [f(0), f(8), f(16)],
            ground: match bytes[24] {
                0 => None,
                1 => Some(f(25)),
                _ => return None,
            },
            ground_friction: f(33),
            substeps: u(41),
            iterations: u(45),
        })
    }
}
