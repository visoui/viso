//! An articulation in reduced coordinates: a tree of links, each joined to
//! its parent (or the world) by one joint, its state the joints'
//! coordinates and velocities alone.
//!
//! Forward dynamics is the articulated-body algorithm, inverse dynamics the
//! recursive Newton–Euler algorithm, both O(links). A step cuts the tick
//! into substeps; each is a leapfrog: the coordinates advance half the
//! substep, the velocities take the free acceleration there
//! semi-implicitly (viscous joint damping implicitly, as joint armature)
//! and the constraint impulses, and the coordinates advance the other half.
//! The constraints are solved as rows (joint limits, drives, dry friction,
//! tendons and contacts) by projected Gauss–Seidel on the joint
//! velocities, each row's response `M⁻¹ Jᵀ` found by one more pass of the
//! algorithm, and relaxed without their position correction once the
//! coordinates have advanced. Springs (drives, tendons) are soft
//! constraints, implicit in their stiffness and damping; limits and
//! contacts are stiff soft constraints with speculative margins. Every
//! buffer is kept between steps, so a warmed-up step does not allocate.

use alloc::vec::Vec;

use crate::components::{
    FIXED, FLOATING, Joint, Link, MultibodySettings, PRISMATIC, REVOLUTE, SHAPELESS, SPHERICAL,
    Tendon,
};
use crate::contact::{Contact, StaticShape, collide};
use crate::spatial::{M3, M6, Q, Sv, V3, Xf, add_congruence, invert, m6_mul, rigid_inertia};

/// The most contacts an articulation keeps per substep.
pub const MAX_CONTACTS: usize = 128;
/// How stiff contact correction is, in hertz, and its damping ratio.
const CONTACT_HERTZ: f64 = 30.0;
const CONTACT_DAMPING: f64 = 10.0;
/// How stiff joint and tendon limits are, in hertz, and their damping
/// ratio.
const LIMIT_HERTZ: f64 = 60.0;
const LIMIT_DAMPING: f64 = 2.0;
/// The fastest an overlap is pushed apart, in metres a second.
const MAX_PUSH: f64 = 3.0;
/// The relax iterations after the coordinates advance.
const RELAX: u32 = 2;
/// The fixed-point passes that put the kick's velocity terms at the
/// midpoint.
const MIDPOINT: u32 = 2;

/// The coordinates and velocities a joint of `kind` has.
fn degrees(kind: u16) -> (usize, usize) {
    match kind {
        REVOLUTE | PRISMATIC => (1, 1),
        SPHERICAL => (4, 3),
        FLOATING => (7, 6),
        _ => (0, 0),
    }
}

/// A link of the solver: its description and its per-step work.
#[derive(Debug, Clone)]
struct Node {
    /// Its parent's index, `usize::MAX` for the world.
    parent: usize,
    kind: u16,
    axis: V3,
    parent_at: V3,
    child_at: V3,
    child_rot: Q,
    mass: f64,
    moments: V3,
    shape: u16,
    half: V3,
    contact_friction: f64,
    joint: Joint,
    qofs: usize,
    vofs: usize,
    nq: usize,
    nv: usize,
    /// World pose: orientation and body-to-world matrix, position.
    turn: Q,
    rot: M3,
    pos: V3,
    /// Parent frame to this one.
    x: Xf,
    x6: M6,
    /// The motion subspace, `nv` columns in its own frame.
    s: [Sv; 6],
    /// Velocity, velocity-product acceleration, articulated inertia and
    /// bias force, its `U = I S`, `D⁻¹`, `u`, and acceleration.
    v: Sv,
    c: Sv,
    ia: M6,
    pa: Sv,
    u: [Sv; 6],
    dinv: [[f64; 6]; 6],
    uu: [f64; 6],
    a: Sv,
}

impl Node {
    fn rigid_mul(&self, v: Sv) -> Sv {
        Sv::new(self.moments.mul_each(v.a), v.l * self.mass)
    }
}

/// A tendon of the solver: up to four (velocity index, coordinate index,
/// coefficient) terms.
#[derive(Debug, Clone, Copy)]
struct TendonRow {
    terms: [(usize, usize, f64); 4],
    count: usize,
    tendon: Tendon,
}

/// A constraint row: `Δλ = -m·mass_scale·(J·u + bias) - impulse_scale·λ`,
/// `λ` kept in `lo..=hi` (a friction row's bound is `mu` times its normal
/// row's impulse), with its relax variant.
#[derive(Debug, Clone, Copy)]
struct Row {
    mass: f64,
    mass_scale: f64,
    impulse_scale: f64,
    bias: f64,
    relax: (f64, f64, f64),
    lo: f64,
    hi: f64,
    lambda: f64,
    /// The normal row a friction row is bounded by, and its coefficient.
    normal: usize,
    mu: f64,
}

const NO_ROW: usize = usize::MAX;

/// An articulation: links in tree order, every parent before its children.
#[derive(Debug, Clone, Default)]
pub struct Articulation {
    nodes: Vec<Node>,
    tendons: Vec<TendonRow>,
    q: Vec<f64>,
    qd: Vec<f64>,
    tau: Vec<f64>,
    qdd: Vec<f64>,
    start: Vec<f64>,
    mid: Vec<f64>,
    arm: Vec<f64>,
    rows: Vec<Row>,
    jac: Vec<f64>,
    resp: Vec<f64>,
    contacts: Vec<Contact>,
    /// Whether the kinematics are those of the current state.
    posed: bool,
}

impl Articulation {
    /// An articulation of no links.
    pub fn new() -> Articulation {
        Articulation::default()
    }

    /// Drops every link and tendon, keeping the buffers.
    pub fn clear(&mut self) {
        self.nodes.clear();
        self.tendons.clear();
        self.q.clear();
        self.qd.clear();
        self.posed = false;
    }

    /// Its links.
    pub fn len(&self) -> usize {
        self.nodes.len()
    }

    /// Whether it has no link.
    pub fn is_empty(&self) -> bool {
        self.nodes.is_empty()
    }

    /// Its degrees of freedom: the length of its velocity vector.
    pub fn dofs(&self) -> usize {
        self.qd.len()
    }

    /// Adds `link` joined to link `parent` (`None` for the world) by its
    /// joint, in the state and with the parameters of `joint`, and returns
    /// its index. A floating joint under a parent is welded instead.
    ///
    /// # Panics
    ///
    /// When `parent` is not an earlier link.
    pub fn push(&mut self, parent: Option<usize>, link: &Link, joint: &Joint) -> usize {
        let index = self.nodes.len();
        let parent = match parent {
            Some(p) => {
                assert!(p < index, "a link's parent comes before it");
                p
            }
            None => usize::MAX,
        };
        let mut kind = link.joint;
        if kind > FLOATING || (kind == FLOATING && parent != usize::MAX) {
            kind = FIXED;
        }
        let (nq, nv) = degrees(kind);
        let (qofs, vofs) = (self.q.len(), self.qd.len());
        let qs = joint.coordinates();
        let us = joint.velocities();
        self.q.extend_from_slice(&qs[..nq]);
        self.qd.extend_from_slice(&us[..nv]);
        let quat = |at: usize| {
            Q {
                w: qs[at],
                x: qs[at + 1],
                y: qs[at + 2],
                z: qs[at + 3],
            }
            .normalized()
        };
        if kind == SPHERICAL {
            let r = quat(0);
            self.q[qofs..qofs + 4].copy_from_slice(&[r.w, r.x, r.y, r.z]);
        } else if kind == FLOATING {
            let r = quat(3);
            self.q[qofs + 3..qofs + 7].copy_from_slice(&[r.w, r.x, r.y, r.z]);
        }
        let floating = kind == FLOATING;
        self.nodes.push(Node {
            parent,
            kind,
            axis: V3::from_f32(link.axis).normalized(),
            parent_at: if floating {
                V3::ZERO
            } else {
                V3::from_f32(link.parent_at)
            },
            child_at: if floating {
                V3::ZERO
            } else {
                V3::from_f32(link.child_at)
            },
            child_rot: if floating {
                Q::IDENTITY
            } else {
                Q::from_f32(link.child_rot)
            },
            mass: f64::from(link.mass).max(1e-6),
            moments: V3::from_f32(link.inertia).abs(),
            shape: link.shape,
            half: V3::from_f32(link.half).abs(),
            contact_friction: f64::from(link.friction).max(0.0),
            joint: *joint,
            qofs,
            vofs,
            nq,
            nv,
            turn: Q::IDENTITY,
            rot: M3::IDENTITY,
            pos: V3::ZERO,
            x: Xf::IDENTITY,
            x6: [[0.0; 6]; 6],
            s: [Sv::ZERO; 6],
            v: Sv::ZERO,
            c: Sv::ZERO,
            ia: [[0.0; 6]; 6],
            pa: Sv::ZERO,
            u: [Sv::ZERO; 6],
            dinv: [[0.0; 6]; 6],
            uu: [0.0; 6],
            a: Sv::ZERO,
        });
        self.posed = false;
        index
    }

    /// Adds `tendon` over the one-degree joints of links `links` (in the
    /// order of its terms, `None` for an unused term); a term naming a
    /// link with another kind of joint is dropped.
    pub fn push_tendon(&mut self, links: [Option<usize>; 4], tendon: &Tendon) {
        let coefficients = [tendon.ka, tendon.kb, tendon.kc, tendon.kd];
        let mut row = TendonRow {
            terms: [(0, 0, 0.0); 4],
            count: 0,
            tendon: *tendon,
        };
        for (link, k) in links.into_iter().zip(coefficients) {
            let Some(n) = link.and_then(|l| self.nodes.get(l)) else {
                continue;
            };
            if n.nv == 1 && k != 0.0 {
                row.terms[row.count] = (n.vofs, n.qofs, f64::from(k));
                row.count += 1;
            }
        }
        if row.count > 0 {
            self.tendons.push(row);
        }
    }

    /// Its coordinates, joint by joint in link order.
    pub fn q(&self) -> &[f64] {
        &self.q
    }

    /// Its velocities, joint by joint in link order.
    pub fn qd(&self) -> &[f64] {
        &self.qd
    }

    /// Its coordinates, to change.
    pub fn q_mut(&mut self) -> &mut [f64] {
        self.posed = false;
        &mut self.q
    }

    /// Its velocities, to change.
    pub fn qd_mut(&mut self) -> &mut [f64] {
        self.posed = false;
        &mut self.qd
    }

    /// Link `link`'s first coordinate: a one-degree joint's angle or
    /// distance, 0 for a link with none.
    pub fn position(&self, link: usize) -> f64 {
        let n = &self.nodes[link];
        if n.nq > 0 { self.q[n.qofs] } else { 0.0 }
    }

    /// Link `link`'s first velocity, 0 for a link with none.
    pub fn velocity(&self, link: usize) -> f64 {
        let n = &self.nodes[link];
        if n.nv > 0 { self.qd[n.vofs] } else { 0.0 }
    }

    /// Where link `link`'s velocities start in [`qd`](Self::qd), and how
    /// many it has.
    pub fn velocity_range(&self, link: usize) -> (usize, usize) {
        let n = &self.nodes[link];
        (n.vofs, n.nv)
    }

    /// Link `link`'s joint parameters, to change: its limits, damping,
    /// friction, motor and drive. Its state is in [`q`](Self::q) and
    /// [`qd`](Self::qd).
    pub fn joint_mut(&mut self, link: usize) -> &mut Joint {
        &mut self.nodes[link].joint
    }

    /// Writes link `link`'s coordinates and velocities into `joint`.
    pub fn write_state(&self, link: usize, joint: &mut Joint) {
        let n = &self.nodes[link];
        joint.set_state(
            &self.q[n.qofs..n.qofs + n.nq],
            &self.qd[n.vofs..n.vofs + n.nv],
        );
    }

    /// Link `link`'s world pose: the position of its centre and its turn.
    pub fn pose(&mut self, link: usize) -> (V3, Q) {
        self.pose_all();
        let n = &self.nodes[link];
        (n.pos, n.turn)
    }

    /// Link `link`'s world velocity: of its centre, and angular.
    pub fn world_velocity(&mut self, link: usize) -> (V3, V3) {
        self.pose_all();
        let n = &self.nodes[link];
        (n.rot.mul_v(n.v.l), n.rot.mul_v(n.v.a))
    }

    /// Its kinetic plus potential energy under `gravity`.
    pub fn energy(&mut self, gravity: V3) -> f64 {
        self.pose_all();
        self.nodes
            .iter()
            .map(|n| 0.5 * n.v.dot(n.rigid_mul(n.v)) - n.mass * gravity.dot(n.pos))
            .sum()
    }

    /// The joint accelerations `qdd` that the generalized forces `tau` give
    /// under `gravity`, without damping or constraints.
    pub fn forward_dynamics(&mut self, gravity: V3, tau: &[f64], qdd: &mut [f64]) {
        self.pose_all();
        self.arm.clear();
        self.arm.resize(self.qd.len(), 0.0);
        articulate(&mut self.nodes, &self.arm);
        solve(&mut self.nodes, tau, qdd, Some(gravity));
    }

    /// The generalized forces `tau` that give joint accelerations `qdd`
    /// under `gravity` at the current velocities: for a floating base, its
    /// first six are the wrench on it, in its own frame.
    pub fn inverse_dynamics(&mut self, gravity: V3, qdd: &[f64], tau: &mut [f64]) {
        self.pose_all();
        let a0 = Sv::new(V3::ZERO, -gravity);
        for i in 0..self.nodes.len() {
            let (lo, hi) = self.nodes.split_at_mut(i);
            let n = &mut hi[0];
            let ap = if n.parent == usize::MAX {
                a0
            } else {
                lo[n.parent].a
            };
            let mut a = n.x.motion(ap) + n.c;
            for k in 0..n.nv {
                a += n.s[k] * qdd[n.vofs + k];
            }
            n.a = a;
            n.pa = n.rigid_mul(a) + n.v.cross_force(n.rigid_mul(n.v));
        }
        for i in (0..self.nodes.len()).rev() {
            let (lo, hi) = self.nodes.split_at_mut(i);
            let n = &hi[0];
            for k in 0..n.nv {
                tau[n.vofs + k] = n.s[k].dot(n.pa);
            }
            if n.parent != usize::MAX {
                lo[n.parent].pa += n.x.force_back(n.pa);
            }
        }
    }

    /// The generalized forces that hold it at its current velocities under
    /// `gravity`, unaccelerated: gravity and velocity compensation.
    pub fn compensation(&mut self, gravity: V3, tau: &mut [f64]) {
        let mut zero = core::mem::take(&mut self.qdd);
        zero.clear();
        zero.resize(self.qd.len(), 0.0);
        self.inverse_dynamics(gravity, &zero, tau);
        self.qdd = zero;
    }

    /// Steps it `dt` seconds under `settings` against `statics`.
    pub fn step(&mut self, dt: f64, settings: &MultibodySettings, statics: &[StaticShape]) {
        if self.nodes.is_empty() || dt <= 0.0 {
            return;
        }
        let substeps = settings.substeps.clamp(1, 64);
        let h = dt / f64::from(substeps);
        let g = V3::new(
            settings.gravity[0],
            settings.gravity[1],
            settings.gravity[2],
        );
        let nv = self.qd.len();
        for _ in 0..substeps {
            // Leapfrog: half the drift, the kick at the midpoint, the other
            // half of the drift.
            self.integrate(0.5 * h);
            self.pose_all();
            // The free motion, damping implicit as armature.
            self.arm.clear();
            self.tau.clear();
            for n in &self.nodes {
                let damping = f64::from(n.joint.damping).max(0.0);
                for k in 0..n.nv {
                    self.arm.push(h * damping);
                    let motor = if n.nv == 1 {
                        f64::from(n.joint.torque)
                    } else {
                        0.0
                    };
                    self.tau.push(motor - damping * self.qd[n.vofs + k]);
                }
            }
            articulate(&mut self.nodes, &self.arm);
            self.qdd.clear();
            self.qdd.resize(nv, 0.0);
            // The kick, its velocity terms at the midpoint of the old and
            // new velocities, found by fixed-point iteration: time
            // symmetric, so the energy does not drift.
            self.start.clear();
            self.start.extend_from_slice(&self.qd);
            for pass in 0..=MIDPOINT {
                if pass > 0 {
                    for ((m, u0), a) in self.mid.iter_mut().zip(&self.start).zip(&self.qdd) {
                        *m = u0 + 0.5 * h * a;
                    }
                    velocities(&mut self.nodes, &self.mid);
                }
                solve(&mut self.nodes, &self.tau, &mut self.qdd, Some(g));
                if pass == 0 {
                    self.mid.clear();
                    self.mid.extend_from_slice(&self.start);
                }
            }
            for ((u, u0), a) in self.qd.iter_mut().zip(&self.start).zip(&self.qdd) {
                *u = u0 + h * a;
            }
            velocities(&mut self.nodes, &self.qd);
            // The constraints.
            self.build_rows(h, settings, statics);
            self.solve_rows(settings.iterations.clamp(1, 256), false);
            self.integrate(0.5 * h);
            self.solve_rows(RELAX, true);
        }
        self.posed = false;
    }

    /// Poses every link from the coordinates and velocities, if they
    /// changed since.
    fn pose_all(&mut self) {
        if self.posed {
            return;
        }
        self.posed = true;
        for i in 0..self.nodes.len() {
            let (lo, hi) = self.nodes.split_at_mut(i);
            let n = &mut hi[0];
            let (pturn, prot, ppos, pv) = if n.parent == usize::MAX {
                (Q::IDENTITY, M3::IDENTITY, V3::ZERO, Sv::ZERO)
            } else {
                let p = &lo[n.parent];
                (p.turn, p.rot, p.pos, p.v)
            };
            let q = &self.q[n.qofs..n.qofs + n.nq];
            let quat = |at: usize| {
                Q {
                    w: q[at],
                    x: q[at + 1],
                    y: q[at + 2],
                    z: q[at + 3],
                }
                .normalized()
            };
            let (turn, pos) = if n.kind == FLOATING {
                (quat(3), V3::new(q[0], q[1], q[2]))
            } else {
                let jpos = ppos + prot.mul_v(n.parent_at);
                let (jturn, slide) = match n.kind {
                    REVOLUTE => (Q::from_axis_angle(n.axis, q[0]), V3::ZERO),
                    PRISMATIC => (Q::IDENTITY, n.axis * q[0]),
                    SPHERICAL => (quat(0), V3::ZERO),
                    _ => (Q::IDENTITY, V3::ZERO),
                };
                let jc = pturn.compose(jturn);
                let at = jpos + prot.mul_v(slide);
                let turn = jc.compose(n.child_rot).normalized();
                (turn, at - turn.rotate(n.child_at))
            };
            let rot = turn.to_m3();
            n.turn = turn;
            n.rot = rot;
            n.pos = pos;
            n.x = Xf {
                e: rot.transpose().mul(&prot),
                r: prot.tmul_v(pos - ppos),
            };
            n.x6 = n.x.matrix();
            match n.kind {
                REVOLUTE => {
                    let w = n.child_rot.conj().rotate(n.axis);
                    n.s[0] = Sv::new(w, n.child_at.cross(w));
                }
                PRISMATIC => n.s[0] = Sv::new(V3::ZERO, n.child_rot.conj().rotate(n.axis)),
                SPHERICAL => {
                    for k in 0..3 {
                        let e = V3::unit(k);
                        n.s[k] = Sv::new(e, n.child_at.cross(e));
                    }
                }
                FLOATING => {
                    for (k, s) in n.s.iter_mut().enumerate() {
                        *s = Sv::unit(k);
                    }
                }
                _ => {}
            }
            let mut vj = Sv::ZERO;
            for k in 0..n.nv {
                vj += n.s[k] * self.qd[n.vofs + k];
            }
            n.v = n.x.motion(pv) + vj;
            n.c = n.v.cross_motion(vj);
        }
    }

    /// Advances the coordinates by the velocities over `h`.
    fn integrate(&mut self, h: f64) {
        for n in &self.nodes {
            let (q, u) = (
                &mut self.q[n.qofs..n.qofs + n.nq],
                &self.qd[n.vofs..n.vofs + n.nv],
            );
            match n.kind {
                REVOLUTE | PRISMATIC => q[0] += h * u[0],
                SPHERICAL => {
                    let r = Q {
                        w: q[0],
                        x: q[1],
                        y: q[2],
                        z: q[3],
                    };
                    let w = n.child_rot.rotate(V3::new(u[0], u[1], u[2]));
                    let r = r.integrate(w, h);
                    q.copy_from_slice(&[r.w, r.x, r.y, r.z]);
                }
                FLOATING => {
                    let r = Q {
                        w: q[3],
                        x: q[4],
                        y: q[5],
                        z: q[6],
                    }
                    .normalized();
                    let lin = r.rotate(V3::new(u[3], u[4], u[5]));
                    let r = r.integrate(V3::new(u[0], u[1], u[2]), h);
                    q[0] += h * lin.x;
                    q[1] += h * lin.y;
                    q[2] += h * lin.z;
                    q[3..7].copy_from_slice(&[r.w, r.x, r.y, r.z]);
                }
                _ => {}
            }
        }
        self.posed = false;
    }

    /// Makes this substep's rows: their Jacobians, responses and
    /// softness.
    fn build_rows(&mut self, h: f64, settings: &MultibodySettings, statics: &[StaticShape]) {
        self.rows.clear();
        self.jac.clear();
        self.resp.clear();
        let nv = self.qd.len();
        if nv == 0 {
            return;
        }
        let limit = Soft::new(LIMIT_HERTZ.min(0.25 / h), LIMIT_DAMPING, h);
        let touch = Soft::new(CONTACT_HERTZ.min(0.25 / h), CONTACT_DAMPING, h);
        // Joint friction, drives and limits.
        for i in 0..self.nodes.len() {
            let (vofs, nv_i, j) = {
                let n = &self.nodes[i];
                (n.vofs, n.nv, n.joint)
            };
            if nv_i == 0 {
                continue;
            }
            let friction = f64::from(j.friction).max(0.0) * h;
            if friction > 0.0 {
                for k in 0..nv_i {
                    let at = self.begin_row();
                    self.jac[at + vofs + k] = 1.0;
                    self.finish_row(Row {
                        lo: -friction,
                        hi: friction,
                        ..Row::rigid(0.0)
                    });
                }
            }
            if nv_i != 1 {
                continue;
            }
            let (q, u) = (self.q[self.nodes[i].qofs], self.qd[vofs]);
            let (k, d) = (
                f64::from(j.stiffness).max(0.0),
                f64::from(j.drive_damping).max(0.0),
            );
            if k > 0.0 || d > 0.0 {
                let effort = f64::from(j.effort);
                let bound = if effort > 0.0 {
                    effort * h
                } else {
                    f64::INFINITY
                };
                let at = self.begin_row();
                self.jac[at + vofs] = 1.0;
                let error = q - f64::from(j.target);
                self.finish_spring(k, d, error, f64::from(j.speed), h, -bound, bound);
            }
            if j.limited {
                let reach = u.abs() * h * 2.0 + 0.02;
                let lower = q - f64::from(j.lower);
                if lower < reach {
                    let at = self.begin_row();
                    self.jac[at + vofs] = 1.0;
                    self.finish_row(limit.row(lower, h));
                }
                let upper = f64::from(j.upper) - q;
                if upper < reach {
                    let at = self.begin_row();
                    self.jac[at + vofs] = -1.0;
                    self.finish_row(limit.row(upper, h));
                }
            }
        }
        // Tendons.
        for t in 0..self.tendons.len() {
            let row = self.tendons[t];
            let (mut len, mut rate) = (0.0, 0.0);
            for &(v, q, c) in &row.terms[..row.count] {
                len += c * self.q[q];
                rate += c * self.qd[v];
            }
            let tendon = row.tendon;
            let (k, d) = (
                f64::from(tendon.stiffness).max(0.0),
                f64::from(tendon.damping).max(0.0),
            );
            if k > 0.0 || d > 0.0 {
                let at = self.begin_row();
                for &(v, _, c) in &row.terms[..row.count] {
                    self.jac[at + v] += c;
                }
                let error = len - f64::from(tendon.rest);
                self.finish_spring(k, d, error, 0.0, h, f64::NEG_INFINITY, f64::INFINITY);
            }
            if tendon.limited {
                let reach = rate.abs() * h * 2.0 + 0.02;
                for (gap, sign) in [
                    (len - f64::from(tendon.lower), 1.0),
                    (f64::from(tendon.upper) - len, -1.0),
                ] {
                    if gap < reach {
                        let at = self.begin_row();
                        for &(v, _, c) in &row.terms[..row.count] {
                            self.jac[at + v] += sign * c;
                        }
                        self.finish_row(limit.row(gap, h));
                    }
                }
            }
        }
        // Contacts.
        self.contacts.clear();
        let ground = settings.ground.map(|y| (y, settings.ground_friction));
        if ground.is_some() || !statics.is_empty() {
            for (i, n) in self.nodes.iter().enumerate() {
                if n.shape == SHAPELESS {
                    continue;
                }
                let speed = n.v.l.length() + n.v.a.length() * n.half.length();
                let margin = 0.01 + 2.0 * speed * h;
                collide(
                    i,
                    n.shape,
                    n.half,
                    n.contact_friction,
                    n.pos,
                    &n.rot,
                    margin,
                    ground,
                    statics,
                    MAX_CONTACTS,
                    &mut self.contacts,
                );
            }
        }
        for c in 0..self.contacts.len() {
            let contact = self.contacts[c];
            let at = self.begin_row();
            self.point_jacobian(at, contact.link, contact.point, contact.normal);
            let Some(normal) = self.finish_row(touch.row(contact.separation, h)) else {
                continue;
            };
            if contact.friction <= 0.0 {
                continue;
            }
            let (t1, t2) = contact.normal.tangents();
            for t in [t1, t2] {
                let at = self.begin_row();
                self.point_jacobian(at, contact.link, contact.point, t);
                self.finish_row(Row {
                    normal,
                    mu: contact.friction,
                    ..Row::rigid(0.0)
                });
            }
        }
    }

    /// Starts a row: a zero Jacobian, and its offset.
    fn begin_row(&mut self) -> usize {
        let nv = self.qd.len();
        let at = self.jac.len();
        self.jac.resize(at + nv, 0.0);
        at
    }

    /// Adds to the row at `at` the Jacobian of the velocity along world
    /// direction `dir` of world point `p` of link `link`.
    fn point_jacobian(&mut self, at: usize, link: usize, p: V3, dir: V3) {
        let mut i = link;
        while i != usize::MAX {
            let n = &self.nodes[i];
            let f = Sv::new(n.rot.tmul_v((p - n.pos).cross(dir)), n.rot.tmul_v(dir));
            for k in 0..n.nv {
                self.jac[at + n.vofs + k] += n.s[k].dot(f);
            }
            i = n.parent;
        }
    }

    /// Ends the row begun at the last [`begin_row`](Self::begin_row): finds
    /// its response and keeps it, or drops it when it moves nothing.
    /// Returns its index.
    fn finish_row(&mut self, row: Row) -> Option<usize> {
        let nv = self.qd.len();
        let at = self.jac.len() - nv;
        let start = self.resp.len();
        self.resp.resize(start + nv, 0.0);
        solve(
            &mut self.nodes,
            &self.jac[at..at + nv],
            &mut self.resp[start..start + nv],
            None,
        );
        let eff: f64 = self.jac[at..at + nv]
            .iter()
            .zip(&self.resp[start..start + nv])
            .map(|(j, w)| j * w)
            .sum();
        if eff.is_nan() || eff <= 1e-12 || eff.is_infinite() {
            self.jac.truncate(at);
            self.resp.truncate(start);
            return None;
        }
        self.rows.push(Row {
            mass: 1.0 / eff,
            ..row
        });
        Some(self.rows.len() - 1)
    }

    /// Ends a spring row of stiffness `k` and damping `d` at position error
    /// `error`, moving toward `speed`, its impulse in `lo..=hi`.
    #[allow(clippy::too_many_arguments)]
    fn finish_spring(&mut self, k: f64, d: f64, error: f64, speed: f64, h: f64, lo: f64, hi: f64) {
        let gamma = 1.0 / (h * (d + h * k));
        let index = self.finish_row(Row {
            lo,
            hi,
            ..Row::rigid(0.0)
        });
        if let Some(r) = index {
            let row = &mut self.rows[r];
            let g = gamma * row.mass;
            let soft = (
                1.0 / (1.0 + g),
                g / (1.0 + g),
                error * h * k * gamma - speed,
            );
            row.mass_scale = soft.0;
            row.impulse_scale = soft.1;
            row.bias = soft.2;
            row.relax = soft;
        }
    }

    /// Projected Gauss–Seidel over the rows; `relax` drops the position
    /// correction.
    fn solve_rows(&mut self, iterations: u32, relax: bool) {
        let nv = self.qd.len();
        if self.rows.is_empty() {
            return;
        }
        for _ in 0..iterations {
            for r in 0..self.rows.len() {
                let row = self.rows[r];
                let j = &self.jac[r * nv..(r + 1) * nv];
                let jv: f64 = j.iter().zip(&self.qd).map(|(a, b)| a * b).sum();
                let (mass_scale, impulse_scale, bias) = if relax {
                    row.relax
                } else {
                    (row.mass_scale, row.impulse_scale, row.bias)
                };
                let (lo, hi) = if row.normal == NO_ROW {
                    (row.lo, row.hi)
                } else {
                    let bound = row.mu * self.rows[row.normal].lambda;
                    (-bound, bound)
                };
                let delta = -row.mass * mass_scale * (jv + bias) - impulse_scale * row.lambda;
                let lambda = (row.lambda + delta).clamp(lo, hi);
                let applied = lambda - row.lambda;
                if applied == 0.0 {
                    continue;
                }
                self.rows[r].lambda = lambda;
                let w = &self.resp[r * nv..(r + 1) * nv];
                for (u, wk) in self.qd.iter_mut().zip(w) {
                    *u += wk * applied;
                }
            }
        }
        self.posed = false;
    }
}

impl Row {
    /// A rigid bilateral row with `bias`.
    fn rigid(bias: f64) -> Row {
        Row {
            mass: 0.0,
            mass_scale: 1.0,
            impulse_scale: 0.0,
            bias,
            relax: (1.0, 0.0, bias),
            lo: f64::NEG_INFINITY,
            hi: f64::INFINITY,
            lambda: 0.0,
            normal: NO_ROW,
            mu: 0.0,
        }
    }
}

/// A stiff soft constraint: its stiffness in hertz and damping ratio,
/// scaled for a substep.
#[derive(Debug, Clone, Copy)]
struct Soft {
    bias_rate: f64,
    mass_scale: f64,
    impulse_scale: f64,
}

impl Soft {
    fn new(hertz: f64, zeta: f64, h: f64) -> Soft {
        let omega = 2.0 * core::f64::consts::PI * hertz;
        let a = h * omega * (2.0 * zeta + h * omega);
        Soft {
            bias_rate: omega / (2.0 * zeta + h * omega),
            mass_scale: a / (1.0 + a),
            impulse_scale: 1.0 / (1.0 + a),
        }
    }

    /// A one-sided row at gap `gap` (negative when violated): speculative
    /// when open, soft when closed.
    fn row(&self, gap: f64, h: f64) -> Row {
        let mut row = Row {
            lo: 0.0,
            hi: f64::INFINITY,
            ..Row::rigid(0.0)
        };
        if gap > 0.0 {
            row.bias = gap / h;
            row.relax = (1.0, 0.0, gap / h);
        } else {
            row.bias = (self.bias_rate * gap).max(-MAX_PUSH);
            row.mass_scale = self.mass_scale;
            row.impulse_scale = self.impulse_scale;
            row.relax = (1.0, 0.0, 0.0);
        }
        row
    }
}

/// Each link's velocity and velocity-product acceleration at joint
/// velocities `qd`, over the poses already made.
fn velocities(nodes: &mut [Node], qd: &[f64]) {
    for i in 0..nodes.len() {
        let (lo, hi) = nodes.split_at_mut(i);
        let n = &mut hi[0];
        let pv = if n.parent == usize::MAX {
            Sv::ZERO
        } else {
            lo[n.parent].v
        };
        let mut vj = Sv::ZERO;
        for k in 0..n.nv {
            vj += n.s[k] * qd[n.vofs + k];
        }
        n.v = n.x.motion(pv) + vj;
        n.c = n.v.cross_motion(vj);
    }
}

/// The articulated-body inertias, inward: each link's `U`, `D⁻¹` with the
/// joint armature `arm` added to `D`, its parent's inertia grown by it.
fn articulate(nodes: &mut [Node], arm: &[f64]) {
    for n in nodes.iter_mut() {
        n.ia = rigid_inertia(n.mass, n.moments);
    }
    for i in (0..nodes.len()).rev() {
        let (lo, hi) = nodes.split_at_mut(i);
        let n = &mut hi[0];
        let nv = n.nv;
        let mut d = [[0.0; 6]; 6];
        for k in 0..nv {
            n.u[k] = m6_mul(&n.ia, n.s[k]);
        }
        for (r, row) in d.iter_mut().enumerate().take(nv) {
            for (c, x) in row.iter_mut().enumerate().take(nv) {
                *x = n.s[r].dot(n.u[c]);
            }
            row[r] += arm[n.vofs + r];
        }
        if nv > 0 && !invert(&mut d, nv) {
            d = [[0.0; 6]; 6];
        }
        n.dinv = d;
        if n.parent == usize::MAX {
            continue;
        }
        let mut reduced = n.ia;
        for (r, row) in reduced.iter_mut().enumerate() {
            for (c, x) in row.iter_mut().enumerate() {
                let mut s = 0.0;
                for j in 0..nv {
                    let mut t = 0.0;
                    for k in 0..nv {
                        t += n.dinv[j][k] * n.u[k].at(c);
                    }
                    s += n.u[j].at(r) * t;
                }
                *x -= s;
            }
        }
        add_congruence(&mut lo[n.parent].ia, &n.x6, &reduced);
    }
}

/// The joint accelerations `out` that generalized forces `tau` give over
/// the inertias [`articulate`] made: with the velocity terms and `gravity`
/// when given, else the response of a still articulation alone.
fn solve(nodes: &mut [Node], tau: &[f64], out: &mut [f64], gravity: Option<V3>) {
    let bias = gravity.is_some();
    for n in nodes.iter_mut() {
        n.pa = if bias {
            n.v.cross_force(n.rigid_mul(n.v))
        } else {
            Sv::ZERO
        };
    }
    for i in (0..nodes.len()).rev() {
        let (lo, hi) = nodes.split_at_mut(i);
        let n = &mut hi[0];
        for k in 0..n.nv {
            n.uu[k] = tau[n.vofs + k] - n.s[k].dot(n.pa);
        }
        if n.parent == usize::MAX {
            continue;
        }
        let mut pa = n.pa;
        let mut w = [0.0; 6];
        for k in 0..n.nv {
            w[k] = n.uu[k] - if bias { n.u[k].dot(n.c) } else { 0.0 };
        }
        if bias {
            pa += m6_mul(&n.ia, n.c);
        }
        for j in 0..n.nv {
            let mut t = 0.0;
            for k in 0..n.nv {
                t += n.dinv[j][k] * w[k];
            }
            pa += n.u[j] * t;
        }
        lo[n.parent].pa += n.x.force_back(pa);
    }
    let a0 = match gravity {
        Some(g) => Sv::new(V3::ZERO, -g),
        None => Sv::ZERO,
    };
    for i in 0..nodes.len() {
        let (lo, hi) = nodes.split_at_mut(i);
        let n = &mut hi[0];
        let ap = if n.parent == usize::MAX {
            a0
        } else {
            lo[n.parent].a
        };
        let mut a = n.x.motion(ap);
        if bias {
            a += n.c;
        }
        let mut qdd = [0.0; 6];
        for j in 0..n.nv {
            let mut t = 0.0;
            for k in 0..n.nv {
                t += n.dinv[j][k] * (n.uu[k] - n.u[k].dot(a));
            }
            qdd[j] = t;
        }
        for j in 0..n.nv {
            a += n.s[j] * qdd[j];
            out[n.vofs + j] = qdd[j];
        }
        n.a = a;
    }
}
