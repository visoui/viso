# viso-rig

A 3D model's rig for Viso: its node hierarchy, skins, morph targets and
animations (`ModelRig`), and the `Pose` they place its nodes in. It samples
animations into a pose (step, linear and cubic-spline keys, with rotations
interpolated so every platform gets the same bits), composes each node's
transform down the hierarchy, gives a skin's joint matrices, and bends a
solved pose with inverse kinematics. It depends on `viso-math` alone and
draws nothing, so a game's server can sample the same poses its client
draws.

This crate is a part of [Viso](https://viso.im). Apps depend on the
[`viso`](https://crates.io/crates/viso) crate, whose renderer re-exports it
under `viso::render::scene3d::model`, where a decoded glTF model carries its
rig (`ModelAsset::rig`); depend on this one directly only to pose models
without the renderer.

```rust
use viso_math::vec3;
use viso_rig::{ModelRig, Pose, ik};

fn pose_at(rig: &ModelRig, pose: &mut Pose, time: f32) {
    rig.rest(pose);
    if let Some(walk) = rig.animation("Walk") {
        rig.animate(pose, walk, time, 1.0);
    }
    pose.solve(rig);
    if let Some(head) = rig.node("Head") {
        // Turn the head by at most one radian toward a point in model space.
        ik::look_at(rig, pose, head, vec3(0.0, 1.6, 2.0), 1.0);
    }
}
```

`animate_additive` layers an animation over what a pose holds,
`ModelRig::joint_matrices` gives a skin's matrices for a solved pose,
`ik::two_bone` and `ik::two_bone_toward` bend an arm or a leg so its end
reaches a target, and `Pose::solve_toward` carries nodes part of the way to
transforms given in model space, as a ragdoll's bodies do.

## License

Licensed under either of [Apache License, Version 2.0](https://github.com/visoui/viso/blob/HEAD/LICENSE-APACHE) or [MIT license](https://github.com/visoui/viso/blob/HEAD/LICENSE-MIT) at your option.
