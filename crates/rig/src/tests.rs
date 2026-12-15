use super::*;

#[test]
fn cubic_spline_keys_pass_through_their_values() {
    let channel = Channel {
        node: 0,
        path: ChannelPath::Translation,
        interpolation: Interpolation::CubicSpline,
        times: vec![0.0, 2.0],
        // in, value, out per key.
        values: vec![
            0.0, 0.0, 0.0, 1.0, 0.0, 0.0, 0.0, 0.0, 0.0, //
            0.0, 0.0, 0.0, 3.0, 0.0, 0.0, 0.0, 0.0, 0.0,
        ],
    };
    assert_eq!(sample(&channel, 3, 0.0)[0], 1.0);
    assert_eq!(sample(&channel, 3, 2.0)[0], 3.0);
    // Flat tangents: the midpoint is the mean, eased.
    assert!((sample(&channel, 3, 1.0)[0] - 2.0).abs() < 1e-6);
    assert!(sample(&channel, 3, 0.5)[0] < 1.5);
}

#[test]
fn a_time_or_key_that_is_no_number_samples_without_a_panic() {
    let channel = |times: Vec<f32>| Channel {
        node: 0,
        path: ChannelPath::Weights,
        interpolation: Interpolation::Linear,
        times,
        values: vec![1.0, 2.0, 3.0],
    };
    let keys = channel(vec![0.0, 1.0, 2.0]);
    assert!(sample(&keys, 1, f32::NAN)[0].is_finite());
    let mut out = [0.0];
    sample_weights(&keys, f32::NAN, 1.0, &mut out);
    let broken = channel(vec![f32::NAN, 1.0, 2.0]);
    sample(&broken, 1, 0.5);
    sample_weights(&broken, 0.5, 1.0, &mut out);
}

/// A chain of three nodes, each a unit along `+y` from its parent.
fn chain() -> ModelRig {
    let node = |name: &str, parent: Option<u32>, children: Vec<u32>| ModelNode {
        name: name.into(),
        parent,
        children,
        rest: Trs {
            translation: vec3(0.0, 1.0, 0.0),
            ..Trs::default()
        },
        mesh: None,
        skin: None,
    };
    ModelRig {
        nodes: vec![
            node("a", None, vec![1]),
            node("b", Some(0), vec![2]),
            node("c", Some(1), vec![]),
        ],
        roots: vec![0],
        order: vec![0, 1, 2],
        ..ModelRig::default()
    }
}

#[test]
fn solving_under_a_node_matches_solving_the_whole() {
    let rig = chain();
    let mut pose = rig.rest_pose();
    pose.locals[1].rotation = Quat::from_axis_angle(vec3(0.0, 0.0, 1.0), 0.7);
    let mut whole = pose.clone();
    whole.solve(&rig);
    pose.solve_under(&rig, 1);
    assert_eq!(pose.world, whole.world);
}

#[test]
fn an_additive_animation_adds_its_change_from_its_first_key_over_the_pose() {
    let mut rig = chain();
    let turn = |a: f32| Quat::from_axis_angle(vec3(0.0, 0.0, 1.0), a);
    let q = |a: f32| {
        let q = turn(a);
        [q.x, q.y, q.z, q.w]
    };
    rig.animations.push(ModelAnimation {
        name: "lean".into(),
        channels: vec![
            Channel {
                node: 1,
                path: ChannelPath::Rotation,
                interpolation: Interpolation::Linear,
                times: vec![0.0, 1.0],
                values: [q(0.2), q(0.7)].concat(),
            },
            Channel {
                node: 2,
                path: ChannelPath::Translation,
                interpolation: Interpolation::Linear,
                times: vec![0.0, 1.0],
                values: vec![0.0, 1.0, 0.0, 0.5, 1.0, 0.0],
            },
        ],
        duration: 1.0,
    });
    let mut pose = rig.rest_pose();
    pose.locals[1].rotation = turn(-0.4);
    // At its first key it adds nothing.
    let before = pose.clone();
    rig.animate_additive(&mut pose, 0, 0.0, 1.0);
    assert_eq!(pose.locals, before.locals);
    // At its last, the half turn it makes over the pose's own, and the
    // half metre the end moves; half of each at half its weight.
    rig.animate_additive(&mut pose, 0, 1.0, 1.0);
    let angle = |q: Quat| 2.0 * q.z.atan2(q.w);
    assert!((angle(pose.locals[1].rotation) - 0.1).abs() < 1e-5);
    assert!((pose.locals[2].translation.x - 0.5).abs() < 1e-6);
    let mut half = before.clone();
    rig.animate_additive(&mut half, 0, 1.0, 0.5);
    assert!((angle(half.locals[1].rotation) + 0.15).abs() < 1e-5);
    assert!((half.locals[2].translation.x - 0.25).abs() < 1e-6);
}

#[test]
fn a_matrix_comes_apart_into_the_transform_that_makes_it() {
    let trs = Trs {
        translation: vec3(1.0, -2.0, 0.5),
        rotation: Quat::from_axis_angle(vec3(0.3, 1.0, -0.2).normalize(), 2.4),
        scale: vec3(0.5, 2.0, 1.5),
    };
    let back = Trs::of_matrix(&trs.matrix());
    assert!((back.translation - trs.translation).length() < 1e-6);
    assert!((back.scale - trs.scale).length() < 1e-5);
    assert!(
        back.rotation.dot(trs.rotation).abs() > 1.0 - 1e-6,
        "{back:?}"
    );
    // Each branch of the rotation's recovery: turns near each axis.
    for axis in [
        vec3(1.0, 0.0, 0.0),
        vec3(0.0, 1.0, 0.0),
        vec3(0.0, 0.0, 1.0),
    ] {
        let q = Quat::from_axis_angle(axis, 3.1);
        let m = Trs {
            rotation: q,
            ..Trs::default()
        };
        assert!(Trs::of_matrix(&m.matrix()).rotation.dot(q).abs() > 1.0 - 1e-6);
    }
}

#[test]
fn a_pose_solved_toward_targets_places_them_and_carries_what_hangs_from_them() {
    let rig = chain();
    let mut pose = rig.rest_pose();
    pose.solve(&rig);
    let rest = pose.clone();
    // Node b laid along +x two units from the origin, turned a quarter.
    let quarter = Quat::from_axis_angle(vec3(0.0, 0.0, 1.0), -core::f32::consts::FRAC_PI_2);
    let to = Trs {
        translation: vec3(2.0, 0.0, 0.0),
        rotation: quarter,
        ..Trs::default()
    }
    .matrix();
    let mut toward = rest.clone();
    toward.solve_toward(&rig, &[(1, to)], 1.0);
    let at = |p: &Pose, n: usize| p.world[n].transform_point(Vec3::ZERO);
    assert!((at(&toward, 1) - vec3(2.0, 0.0, 0.0)).length() < 1e-5);
    // Its child a unit along its own up, now +x.
    assert!(
        (at(&toward, 2) - vec3(3.0, 0.0, 0.0)).length() < 1e-5,
        "{:?}",
        at(&toward, 2)
    );
    // Its parent untouched.
    assert_eq!(toward.world[0], rest.world[0]);
    // Weight 0 is the pose as it is; half is between.
    let mut none = rest.clone();
    none.solve_toward(&rig, &[(1, to)], 0.0);
    assert_eq!(none.world, rest.world);
    let mut half = rest.clone();
    half.solve_toward(&rig, &[(1, to)], 0.5);
    let h = at(&half, 1);
    assert!((h - vec3(1.0, 1.0, 0.0)).length() < 1e-5, "{h:?}");
}
