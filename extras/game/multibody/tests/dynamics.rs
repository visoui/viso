//! The articulation on its own: a pendulum keeps the small-angle period, a
//! double pendulum keeps its energy, a drive reaches and holds its target,
//! a limit holds, a tendon couples two joints, a floating base falls and
//! comes to rest, and inverse dynamics agrees with forward dynamics.

use viso_behavior::native::{Quat, Vec3};
use viso_game::NOBODY;
use viso_game_multibody::{
    Articulation, BALL, CAPSULE, CUBOID, FLOATING, Joint, Link, M3, MultibodySettings, PRISMATIC,
    REVOLUTE, SPHERICAL, StaticShape, Tendon, V3,
};

const DT: f64 = 1.0 / 60.0;
const G: V3 = V3::new(0.0, -9.81, 0.0);

fn settings() -> MultibodySettings {
    MultibodySettings {
        gravity: [0.0, -9.81, 0.0],
        ..MultibodySettings::default()
    }
}

fn world() -> (Vec3, Quat) {
    (Vec3::ZERO, Quat::IDENTITY)
}

/// A ball of `mass` and radius `radius` at `at`, joined to the world at
/// `anchor` by a revolute joint about `axis`.
fn hung(at: Vec3, anchor: Vec3, axis: Vec3, radius: f32, mass: f32) -> Link {
    let i = 0.4 * mass * radius * radius;
    Link::joined(
        REVOLUTE,
        NOBODY,
        world(),
        (at, Quat::IDENTITY),
        anchor,
        axis,
    )
    .shaped(BALL, Vec3::splat(radius), 1000.0)
    .with_mass(mass, Vec3::splat(i))
}

#[test]
fn a_pendulum_keeps_the_small_angle_period() {
    let (r, m, l) = (0.05f32, 1.0f32, 1.0f64);
    let link = hung(
        Vec3::new(0.0, -l as f32, 0.0),
        Vec3::ZERO,
        Vec3::new(0.0, 0.0, 1.0),
        r,
        m,
    );
    let mut a = Articulation::new();
    a.push(None, &link, &Joint::at(0.05, 0.0));
    let ic = 0.4 * f64::from(m) * f64::from(r * r);
    let pivot = ic + f64::from(m) * l * l;
    let analytic = 2.0 * std::f64::consts::PI * (pivot / (f64::from(m) * 9.81 * l)).sqrt();
    // Downward crossings of zero, interpolated.
    let mut crossings = Vec::new();
    let (mut t, mut last) = (0.0, a.position(0));
    while t < 20.0 {
        a.step(DT, &settings(), &[]);
        t += DT;
        let q = a.position(0);
        if last > 0.0 && q <= 0.0 {
            crossings.push(t - DT * q / (q - last));
        }
        last = q;
    }
    assert!(crossings.len() >= 8, "{crossings:?}");
    let period = (crossings[crossings.len() - 1] - crossings[0]) / (crossings.len() - 1) as f64;
    let error = (period - analytic).abs() / analytic;
    assert!(error < 0.01, "{period} s against {analytic} s: {error}");
}

#[test]
fn a_double_pendulum_keeps_its_energy() {
    let mut a = Articulation::new();
    let z = Vec3::new(0.0, 0.0, 1.0);
    let upper = hung(Vec3::new(0.0, -1.0, 0.0), Vec3::ZERO, z, 0.05, 1.0);
    let lower = Link::joined(
        REVOLUTE,
        NOBODY,
        (Vec3::new(0.0, -1.0, 0.0), Quat::IDENTITY),
        (Vec3::new(0.0, -2.0, 0.0), Quat::IDENTITY),
        Vec3::new(0.0, -1.0, 0.0),
        z,
    )
    .with_mass(1.0, Vec3::splat(0.001));
    a.push(None, &upper, &Joint::at(1.2, 0.0));
    a.push(Some(0), &lower, &Joint::at(-0.6, 0.0));
    let e0 = a.energy(G);
    let mut worst = 0.0f64;
    let mut moved = 0.0f64;
    for _ in 0..(20.0 / DT) as usize {
        a.step(DT, &settings(), &[]);
        worst = worst.max((a.energy(G) - e0).abs());
        moved = moved.max(a.velocity(1).abs());
    }
    // The scale of its energy: what lifting both a metre takes.
    let scale = 2.0 * 9.81;
    assert!(moved > 1.0, "it swung: {moved}");
    assert!(worst / scale < 2e-3, "drift {worst} J of {scale}");
}

/// A horizontal arm along +x hinged about z at the origin, pulled down by
/// gravity toward negative angles.
fn arm() -> Link {
    Link::joined(
        REVOLUTE,
        NOBODY,
        world(),
        (Vec3::new(0.5, 0.0, 0.0), Quat::IDENTITY),
        Vec3::ZERO,
        Vec3::new(0.0, 0.0, 1.0),
    )
    .shaped(CUBOID, Vec3::new(0.5, 0.05, 0.05), 1000.0)
}

#[test]
fn a_drive_reaches_its_target_and_holds_it() {
    let target = 0.6;
    let mut a = Articulation::new();
    a.push(
        None,
        &arm(),
        &Joint::default().with_drive(target as f32, 0.0, 300.0, 30.0, 0.0),
    );
    // Gravity at the target, from inverse dynamics, as the drive's feed
    // forward.
    a.q_mut()[0] = target;
    let mut hold = [0.0];
    a.compensation(G, &mut hold);
    a.q_mut()[0] = 0.0;
    a.joint_mut(0).torque = hold[0] as f32;
    for _ in 0..300 {
        a.step(DT, &settings(), &[]);
    }
    let error = (a.position(0) - target).abs();
    assert!(error < 2e-3, "{} against {target}", a.position(0));
    for _ in 0..300 {
        a.step(DT, &settings(), &[]);
        assert!((a.position(0) - target).abs() < 2e-3, "{}", a.position(0));
        assert!(a.velocity(0).abs() < 1e-2, "{}", a.velocity(0));
    }
    // Bounded below what holding takes, it cannot lift the arm.
    let mut weak = Articulation::new();
    weak.push(
        None,
        &arm(),
        &Joint::default().with_drive(target as f32, 0.0, 300.0, 30.0, 2.0),
    );
    for _ in 0..300 {
        weak.step(DT, &settings(), &[]);
    }
    assert!(weak.position(0) < 0.0, "{}", weak.position(0));
}

#[test]
fn a_joint_limit_holds() {
    let mut a = Articulation::new();
    a.push(None, &arm(), &Joint::default().with_limits(-0.5, 0.5));
    let mut least = f64::MAX;
    for _ in 0..300 {
        a.step(DT, &settings(), &[]);
        least = least.min(a.position(0));
    }
    assert!(least > -0.5 - 0.01, "it passed the limit: {least}");
    assert!((a.position(0) + 0.5).abs() < 5e-3, "{}", a.position(0));
    assert!(a.velocity(0).abs() < 1e-2, "{}", a.velocity(0));
}

#[test]
fn a_tendon_couples_two_joints() {
    let y = Vec3::new(0.0, 1.0, 0.0);
    let bar = |x: f32| {
        Link::joined(
            REVOLUTE,
            NOBODY,
            world(),
            (Vec3::new(x, 0.0, 0.5), Quat::IDENTITY),
            Vec3::new(x, 0.0, 0.0),
            y,
        )
        .with_mass(1.0, Vec3::splat(0.1))
    };
    let run = |coupled: bool| {
        let mut a = Articulation::new();
        a.push(
            None,
            &bar(0.0),
            &Joint::default().with_drive(0.8, 0.0, 400.0, 40.0, 0.0),
        );
        a.push(None, &bar(2.0), &Joint::default());
        if coupled {
            // Their difference held at zero.
            a.push_tendon(
                [Some(0), Some(1), None, None],
                &Tendon::couple(NOBODY, NOBODY, -1.0, 300.0, 30.0),
            );
        }
        for _ in 0..300 {
            a.step(DT, &settings(), &[]);
        }
        (a.position(0), a.position(1))
    };
    let (driven, follower) = run(true);
    assert!((driven - 0.8).abs() < 0.02, "{driven}");
    assert!(
        (follower - driven).abs() < 0.02,
        "{follower} against {driven}"
    );
    let (driven, follower) = run(false);
    assert!((driven - 0.8).abs() < 0.01, "{driven}");
    assert!(follower.abs() < 1e-9, "{follower}");
}

fn ground() -> MultibodySettings {
    MultibodySettings {
        ground: Some(0.0),
        ..settings()
    }
}

#[test]
fn a_floating_base_falls_and_comes_to_rest_on_the_ground() {
    let half = Vec3::new(0.3, 0.2, 0.4);
    let at = Vec3::new(0.0, 1.5, 0.0);
    let rot = Quat::from_axis_angle(Vec3::new(1.0, 0.0, 0.0), 0.2);
    let base = Link::base(at, rot, true).shaped(CUBOID, half, 500.0);
    let mut a = Articulation::new();
    a.push(None, &base, &Joint::floating(at, rot));
    let mut fastest = 0.0f64;
    for _ in 0..360 {
        a.step(DT, &ground(), &[]);
        fastest = fastest.max(a.world_velocity(0).0.length());
    }
    let (pos, _) = a.pose(0);
    let (v, w) = a.world_velocity(0);
    assert!(fastest > 3.0, "it fell: {fastest}");
    assert!((pos.y - 0.2).abs() < 0.02, "resting at {pos:?}");
    assert!(v.length() < 0.02 && w.length() < 0.05, "{v:?} {w:?}");
    assert!(pos.x.abs() < 0.2 && pos.z.abs() < 0.2, "slid to {pos:?}");
}

#[test]
fn a_floating_chain_lands_on_a_static_box() {
    let at = Vec3::new(0.0, 2.0, 0.0);
    let base = Link::base(at, Quat::IDENTITY, true).shaped(CUBOID, Vec3::new(0.3, 0.2, 0.3), 500.0);
    let arm = Link::joined(
        REVOLUTE,
        NOBODY,
        (at, Quat::IDENTITY),
        (Vec3::new(0.8, 2.0, 0.0), Quat::IDENTITY),
        Vec3::new(0.3, 2.0, 0.0),
        Vec3::new(0.0, 0.0, 1.0),
    )
    .shaped(BALL, Vec3::splat(0.15), 500.0);
    let mut a = Articulation::new();
    a.push(None, &base, &Joint::floating(at, Quat::IDENTITY));
    a.push(Some(0), &arm, &Joint::default().with_limits(-0.3, 0.3));
    let floor = StaticShape::new(
        CUBOID,
        V3::new(0.0, -0.5, 0.0),
        M3::IDENTITY,
        V3::new(10.0, 0.5, 10.0),
        0.8,
    );
    for _ in 0..480 {
        a.step(DT, &settings(), &[floor]);
    }
    for link in 0..2 {
        let (pos, _) = a.pose(link);
        let (v, w) = a.world_velocity(link);
        assert!(pos.y > 0.1 && pos.y < 0.4, "link {link} at {pos:?}");
        assert!(
            v.length() < 0.05 && w.length() < 0.1,
            "link {link}: {v:?} {w:?}"
        );
    }
}

/// A floating base carrying a revolute, a prismatic and a spherical joint,
/// in a state away from rest.
fn tree() -> Articulation {
    let at = Vec3::new(0.1, 1.0, -0.2);
    let rot = Quat::from_axis_angle(Vec3::new(0.3, 1.0, 0.2).normalize(), 0.7);
    let base = Link::base(at, rot, true).shaped(CUBOID, Vec3::new(0.3, 0.2, 0.4), 400.0);
    let first = Link::joined(
        REVOLUTE,
        NOBODY,
        (Vec3::ZERO, Quat::IDENTITY),
        (
            Vec3::new(0.6, 0.1, 0.0),
            Quat::from_axis_angle(Vec3::new(0.0, 0.0, 1.0), 0.3),
        ),
        Vec3::new(0.3, 0.0, 0.0),
        Vec3::new(0.0, 0.4, 1.0),
    )
    .shaped(CAPSULE, Vec3::new(0.05, 0.3, 0.05), 900.0);
    let second = Link::joined(
        PRISMATIC,
        NOBODY,
        (Vec3::new(0.6, 0.1, 0.0), Quat::IDENTITY),
        (Vec3::new(1.0, 0.0, 0.2), Quat::IDENTITY),
        Vec3::new(0.8, 0.1, 0.1),
        Vec3::new(1.0, 0.2, 0.0),
    )
    .shaped(CUBOID, Vec3::new(0.1, 0.1, 0.2), 700.0);
    let third = Link::joined(
        SPHERICAL,
        NOBODY,
        (Vec3::new(1.0, 0.0, 0.2), Quat::IDENTITY),
        (
            Vec3::new(1.0, -0.5, 0.2),
            Quat::from_axis_angle(Vec3::new(1.0, 0.0, 0.0), 0.4),
        ),
        Vec3::new(1.0, -0.2, 0.2),
        Vec3::new(0.0, 1.0, 0.0),
    )
    .shaped(BALL, Vec3::splat(0.12), 800.0);
    let mut a = Articulation::new();
    let mut floating = Joint::floating(at, rot);
    floating.set_state(&[], &[0.4, -0.3, 0.8, 0.5, -1.0, 0.2]);
    a.push(None, &base, &floating);
    a.push(Some(0), &first, &Joint::at(0.4, 1.3));
    a.push(Some(1), &second, &Joint::at(-0.1, 0.7));
    let mut ball = Joint::default();
    let q = Quat::from_axis_angle(Vec3::new(0.5, 0.2, 1.0).normalize(), 0.6);
    ball.set_state(
        &[
            f64::from(q.w),
            f64::from(q.x),
            f64::from(q.y),
            f64::from(q.z),
        ],
        &[0.9, -0.4, 1.1],
    );
    a.push(Some(2), &third, &ball);
    assert_eq!(a.dofs(), 6 + 1 + 1 + 3);
    let _ = FLOATING;
    a
}

#[test]
fn inverse_dynamics_agrees_with_forward_dynamics() {
    let mut a = tree();
    let n = a.dofs();
    // What holds it unaccelerated, applied, accelerates nothing.
    let mut tau = vec![0.0; n];
    a.compensation(G, &mut tau);
    let mut qdd = vec![0.0; n];
    a.forward_dynamics(G, &tau, &mut qdd);
    let worst = qdd.iter().fold(0.0f64, |m, v| m.max(v.abs()));
    assert!(worst < 1e-9, "{qdd:?}");
    // And round trip: the forces for some accelerations give them back.
    let want: Vec<f64> = (0..n).map(|k| ((k * 7 % 5) as f64 - 2.0) * 0.8).collect();
    a.inverse_dynamics(G, &want, &mut tau);
    a.forward_dynamics(G, &tau, &mut qdd);
    for (got, want) in qdd.iter().zip(&want) {
        assert!((got - want).abs() < 1e-9, "{qdd:?} against {want:?}");
    }
    // A fixed base too: its gravity torques hold the chain still.
    let mut fixed = Articulation::new();
    fixed.push(None, &arm(), &Joint::at(0.3, 0.0));
    let mut tau = [0.0];
    fixed.compensation(G, &mut tau);
    assert!(tau[0] > 0.0, "it holds the arm up: {tau:?}");
    let mut qdd = [1.0];
    fixed.forward_dynamics(G, &tau, &mut qdd);
    assert!(qdd[0].abs() < 1e-9, "{qdd:?}");
}
