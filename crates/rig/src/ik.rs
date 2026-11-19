//! Inverse kinematics over a solved [`Pose`]: a node turned to look at a
//! point, alone or with the chain above it sharing the turn (a spine, a
//! neck and a head), and a two-bone chain (an arm, a leg) bent so that its
//! end reaches one, its middle joint toward a pole. Targets are in the
//! model's space; each solver turns the nodes' local rotations, as far as
//! its weight takes them from the pose, and solves again the nodes under
//! them.

use viso_math::{Quat, Vec3, vec3};

use super::{ModelRig, Pose};

/// Where node `n` is in the model's space, as the solved pose places it.
fn position(pose: &Pose, n: usize) -> Option<Vec3> {
    pose.world.get(n).map(|m| vec3(m.v[12], m.v[13], m.v[14]))
}

/// Node `n`'s rotation in the model's space: its locals' down the
/// hierarchy, through `locals` (a pose's, or the rest's).
fn rotation(rig: &ModelRig, n: usize, local: impl Fn(usize) -> Quat) -> Quat {
    let mut q = local(n);
    let mut at = rig.nodes[n].parent;
    while let Some(p) = at {
        q = local(p as usize).mul(q);
        at = rig.nodes[p as usize].parent;
    }
    q.normalize()
}

/// The shortest rotation taking the unit `from` to the unit `to`.
fn arc(from: Vec3, to: Vec3) -> Quat {
    let d = from.dot(to);
    if d < -0.999_999 {
        // Opposite: half a turn about any axis across them.
        let side = if from.x.abs() < 0.9 {
            vec3(1.0, 0.0, 0.0)
        } else {
            vec3(0.0, 1.0, 0.0)
        };
        return Quat::from_axis_angle(from.cross(side).normalize(), core::f32::consts::PI);
    }
    let c = from.cross(to);
    Quat::new(c.x, c.y, c.z, 1.0 + d).normalize()
}

/// Turns node `n`, already at model-space rotation `global`, by the
/// model-space rotation `by`.
fn turn(pose: &mut Pose, n: usize, global: Quat, by: Quat) {
    let local = &mut pose.locals[n].rotation;
    *local = local
        .mul(global.conjugate().mul(by).mul(global))
        .normalize();
}

/// The model-space turn that would make node `node` (whose forward is the
/// model's `+z` at rest) face `target` from where it is, at most `limit`
/// radians of it; `None` where it cannot face anything.
fn aim_of(rig: &ModelRig, pose: &Pose, node: usize, target: Vec3, limit: f32) -> Option<Quat> {
    let at = position(pose, node)?;
    rig.nodes.get(node)?;
    let to = target - at;
    if to.length() < 1e-6 {
        return None;
    }
    let now = rotation(rig, node, |n| pose.locals[n].rotation);
    let rest = rotation(rig, node, |n| rig.nodes[n].rest.rotation);
    let facing = now.mul(rest.conjugate()).rotate(vec3(0.0, 0.0, 1.0));
    let full = arc(facing.normalize(), to.normalize());
    let angle = 2.0 * full.w.clamp(-1.0, 1.0).acos();
    Some(if angle > limit && angle > 0.0 {
        Quat::IDENTITY.slerp(full, limit / angle)
    } else {
        full
    })
}

/// Turns node `node` of the solved `pose` by at most `limit` radians so
/// that what faced the model's forward (`+z`) at rest faces `target`;
/// whether it turned.
pub fn look_at(rig: &ModelRig, pose: &mut Pose, node: usize, target: Vec3, limit: f32) -> bool {
    look_along(rig, pose, node, 0, target, limit, 1.0)
}

/// [`look_at`] for node `node` and the `above` nodes above it, `weight`
/// of the way from the pose (`0` to `1`): each from the topmost down
/// turns its share of what is left of the turn, the node itself all that
/// remains, each by at most `limit` radians; so a spine, a neck and a head
/// bend together, the head facing the target. Whether it turned.
pub fn look_along(
    rig: &ModelRig,
    pose: &mut Pose,
    node: usize,
    above: usize,
    target: Vec3,
    limit: f32,
    weight: f32,
) -> bool {
    let weight = weight.clamp(0.0, 1.0);
    if rig.nodes.get(node).is_none() || weight <= 0.0 {
        return false;
    }
    // The chain from its topmost node down to `node`, as far up as it goes.
    let mut chain = [0usize; 16];
    let mut n = 1;
    chain[0] = node;
    while n <= above.min(chain.len() - 1) {
        match rig.nodes[chain[n - 1]].parent {
            Some(p) => {
                chain[n] = p as usize;
                n += 1;
            }
            None => break,
        }
    }
    let chain = &mut chain[..n];
    chain.reverse();
    let mut turned = false;
    for (k, &joint) in chain.iter().enumerate() {
        // Where the node would face, turned from this joint: its share of
        // the node's own aim, the last one all of it.
        let Some(aim) = aim_of(rig, pose, node, target, f32::MAX) else {
            break;
        };
        let share = weight / (chain.len() - k) as f32;
        let mut by = Quat::IDENTITY.slerp(aim, share);
        let angle = 2.0 * by.w.clamp(-1.0, 1.0).acos();
        if angle > limit && angle > 0.0 {
            by = Quat::IDENTITY.slerp(by, limit / angle);
        }
        let now = rotation(rig, joint, |n| pose.locals[n].rotation);
        turn(pose, joint, now, by);
        pose.solve_under(rig, joint);
        turned = true;
    }
    turned
}

/// Bends the two parents of node `end` in the solved `pose` so that `end`
/// reaches `target`, or points at it from as far as the chain stretches,
/// keeping the plane the chain bends in; whether it could. The upper
/// joint swings, the middle one folds.
pub fn two_bone(rig: &ModelRig, pose: &mut Pose, end: usize, target: Vec3) -> bool {
    two_bone_toward(rig, pose, end, target, None, 1.0)
}

/// [`two_bone`], the middle joint turned about the line from the upper one
/// to the target toward `pole` (a knee's or an elbow's way) when given,
/// `weight` of the way from the pose (`0` to `1`).
pub fn two_bone_toward(
    rig: &ModelRig,
    pose: &mut Pose,
    end: usize,
    target: Vec3,
    pole: Option<Vec3>,
    weight: f32,
) -> bool {
    let weight = weight.clamp(0.0, 1.0);
    if weight <= 0.0 {
        return false;
    }
    let Some(mid) = rig.nodes.get(end).and_then(|n| n.parent) else {
        return false;
    };
    let Some(upper) = rig.nodes[mid as usize].parent else {
        return false;
    };
    let (mid, upper) = (mid as usize, upper as usize);
    let (Some(a), Some(b), Some(c)) = (
        position(pose, upper),
        position(pose, mid),
        position(pose, end),
    ) else {
        return false;
    };
    let (lab, lcb) = ((b - a).length(), (b - c).length());
    if lab < 1e-6 || lcb < 1e-6 {
        return false;
    }
    let eps = 1e-4 * (lab + lcb);
    let lat = (target - a).length().clamp(eps, lab + lcb - eps);
    let angle = |u: Vec3, v: Vec3| u.normalize().dot(v.normalize()).clamp(-1.0, 1.0).acos();
    let ac_ab_0 = angle(c - a, b - a);
    let ba_bc_0 = angle(a - b, c - b);
    let ac_at_0 = angle(c - a, target - a);
    let cosine = |x: f32| x.clamp(-1.0, 1.0).acos();
    let ac_ab_1 = cosine((lcb * lcb - lab * lab - lat * lat) / (-2.0 * lab * lat));
    let ba_bc_1 = cosine((lat * lat - lab * lab - lcb * lcb) / (-2.0 * lab * lcb));
    // The plane it bends in; a straight chain bends toward the target.
    let mut bend = (c - a).cross(b - a);
    if bend.length() < 1e-6 {
        bend = (c - a).cross(target - a);
    }
    if bend.length() < 1e-6 {
        let side = if (c - a).x.abs() < 0.9 * (c - a).length() {
            vec3(1.0, 0.0, 0.0)
        } else {
            vec3(0.0, 0.0, 1.0)
        };
        bend = (c - a).cross(side);
    }
    let bend = bend.normalize();
    let swing = (c - a).cross(target - a);
    let a_global = rotation(rig, upper, |n| pose.locals[n].rotation);
    let b_global = rotation(rig, mid, |n| pose.locals[n].rotation);
    let open = Quat::from_axis_angle(bend, ac_ab_1 - ac_ab_0);
    let fold = Quat::from_axis_angle(bend, ba_bc_1 - ba_bc_0);
    let aim = if swing.length() < 1e-6 {
        Quat::IDENTITY
    } else {
        Quat::from_axis_angle(swing.normalize(), ac_at_0)
    };
    let before = (pose.locals[upper].rotation, pose.locals[mid].rotation);
    turn(pose, upper, a_global, aim.mul(open));
    turn(pose, mid, b_global, fold);
    pose.solve_under(rig, upper);
    // The middle joint swung about the line to the target toward the pole.
    if let (Some(pole), Some(b), Some(c)) = (pole, position(pose, mid), position(pose, end)) {
        let axis = c - a;
        if axis.length() > 1e-6 {
            let axis = axis.normalize();
            let across = |v: Vec3| v - axis * v.dot(axis);
            let (from, to) = (across(b - a), across(pole - a));
            if from.length() > 1e-6 && to.length() > 1e-6 {
                let (from, to) = (from.normalize(), to.normalize());
                let angle = from.cross(to).dot(axis).atan2(from.dot(to));
                let a_global = rotation(rig, upper, |n| pose.locals[n].rotation);
                turn(pose, upper, a_global, Quat::from_axis_angle(axis, angle));
                pose.solve_under(rig, upper);
            }
        }
    }
    if weight < 1.0 {
        let (u, m) = before;
        pose.locals[upper].rotation = u.slerp(pose.locals[upper].rotation, weight);
        pose.locals[mid].rotation = m.slerp(pose.locals[mid].rotation, weight);
        pose.solve_under(rig, upper);
    }
    true
}

#[cfg(test)]
mod tests {
    use super::super::{ModelNode, Trs};
    use super::*;

    /// A chain up `+y`: a root at the origin, a joint a metre up and an end
    /// two.
    fn arm() -> ModelRig {
        let node = |name: &str, parent: Option<u32>, y: f32| ModelNode {
            name: name.into(),
            parent,
            children: Vec::new(),
            rest: Trs {
                translation: vec3(0.0, y, 0.0),
                ..Trs::default()
            },
            mesh: None,
            skin: None,
        };
        let mut nodes = vec![
            node("shoulder", None, 0.0),
            node("elbow", Some(0), 1.0),
            node("hand", Some(1), 1.0),
        ];
        nodes[0].children = vec![1];
        nodes[1].children = vec![2];
        ModelRig {
            nodes,
            roots: vec![0],
            order: vec![0, 1, 2],
            ..ModelRig::default()
        }
    }

    fn close(a: Vec3, b: Vec3) -> bool {
        (a - b).length() < 1e-3
    }

    #[test]
    fn a_two_bone_chain_reaches_a_point_within_it_and_points_at_one_past() {
        let rig = arm();
        let mut pose = rig.rest_pose();
        let target = vec3(1.0, 1.0, 0.3);
        assert!(two_bone(&rig, &mut pose, 2, target));
        assert!(
            close(position(&pose, 2).unwrap(), target),
            "{:?}",
            position(&pose, 2)
        );
        // The bones keep their lengths.
        let (a, b, c) = (
            vec3(0.0, 0.0, 0.0),
            position(&pose, 1).unwrap(),
            position(&pose, 2).unwrap(),
        );
        assert!(((b - a).length() - 1.0).abs() < 1e-4 && ((c - b).length() - 1.0).abs() < 1e-4);

        let far = vec3(0.0, 0.0, 5.0);
        let mut pose = rig.rest_pose();
        assert!(two_bone(&rig, &mut pose, 2, far));
        let end = position(&pose, 2).unwrap();
        assert!(end.normalize().dot(vec3(0.0, 0.0, 1.0)) > 0.999, "{end:?}");
        assert!(
            !two_bone(&rig, &mut pose, 1, far),
            "the elbow has one parent"
        );
    }

    #[test]
    fn a_pole_turns_the_middle_joint_its_way_and_a_weight_holds_it_short() {
        let rig = arm();
        let target = vec3(0.0, 1.2, 0.0);
        for pole in [vec3(0.0, 1.0, 3.0), vec3(-3.0, 1.0, 0.0)] {
            let mut pose = rig.rest_pose();
            assert!(two_bone_toward(&rig, &mut pose, 2, target, Some(pole), 1.0));
            assert!(close(position(&pose, 2).unwrap(), target));
            // The elbow lies on the pole's side of the line to the target.
            let b = position(&pose, 1).unwrap();
            let axis = target.normalize();
            let off = b - axis * b.dot(axis);
            let toward = pole - axis * pole.dot(axis);
            assert!(off.normalize().dot(toward.normalize()) > 0.999, "{b:?}");
        }
        // Half its weight: the hand half way there, about.
        let mut pose = rig.rest_pose();
        let far = vec3(1.0, 1.0, 0.0);
        two_bone_toward(&rig, &mut pose, 2, far, None, 0.5);
        let half = position(&pose, 2).unwrap();
        let rest = vec3(0.0, 2.0, 0.0);
        assert!(
            (half - rest).length() > 0.2 && (half - far).length() > 0.2,
            "{half:?}"
        );
        assert!(!two_bone_toward(&rig, &mut pose, 2, far, None, 0.0));
    }

    #[test]
    fn a_chain_shares_a_look_and_its_end_faces_the_target() {
        let rig = arm();
        let mut pose = rig.rest_pose();
        let target = vec3(4.0, 2.0, 0.5);
        assert!(look_along(
            &rig,
            &mut pose,
            2,
            2,
            target,
            core::f32::consts::PI,
            1.0
        ));
        // The hand faces it, and each joint above turned some of the way.
        let q = rotation(&rig, 2, |n| pose.locals[n].rotation);
        let to = (target - position(&pose, 2).unwrap()).normalize();
        assert!(q.rotate(vec3(0.0, 0.0, 1.0)).dot(to) > 0.999);
        for n in [0, 1] {
            let local = pose.locals[n].rotation;
            assert!(local.w.abs() < 0.9999, "node {n} did not turn: {local:?}");
        }
        // Each turned less than the whole turn alone would.
        let mut alone = rig.rest_pose();
        look_at(&rig, &mut alone, 2, target, core::f32::consts::PI);
        assert!(pose.locals[2].rotation.w.abs() > alone.locals[2].rotation.w.abs());
    }

    #[test]
    fn a_node_looks_at_a_point_within_its_limit() {
        let rig = arm();
        let mut pose = rig.rest_pose();
        let at = position(&pose, 1).unwrap();
        assert!(look_at(
            &rig,
            &mut pose,
            1,
            at + vec3(3.0, 0.0, 0.0),
            core::f32::consts::PI
        ));
        let q = rotation(&rig, 1, |n| pose.locals[n].rotation);
        assert!(close(q.rotate(vec3(0.0, 0.0, 1.0)), vec3(1.0, 0.0, 0.0)));
        // A limit holds it short.
        let mut pose = rig.rest_pose();
        look_at(
            &rig,
            &mut pose,
            1,
            at + vec3(3.0, 0.0, 0.0),
            45f32.to_radians(),
        );
        let q = rotation(&rig, 1, |n| pose.locals[n].rotation);
        let f = q.rotate(vec3(0.0, 0.0, 1.0));
        assert!(
            (f.dot(vec3(0.0, 0.0, 1.0)) - 45f32.to_radians().cos()).abs() < 1e-4,
            "{f:?}"
        );
        // Its child follows.
        assert!(close(
            position(&pose, 2).unwrap(),
            position(&pose, 1).unwrap() + q.rotate(vec3(0.0, 1.0, 0.0))
        ));
    }
}
