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
