//! Where things are in the headset's space: a pose (a position and an
//! orientation, metres in the reference space the session tracks in, +Y up,
//! −Z ahead) and the camera an eye at a pose through its frustum sees with.

use viso_math::{Quat, Vec3, vec3};
use viso_render::scene3d::{Camera, Projection};

/// A position and an orientation in the session's reference space.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Pose {
    pub position: Vec3,
    pub orientation: Quat,
}

impl Default for Pose {
    fn default() -> Pose {
        Pose {
            position: Vec3::ZERO,
            orientation: Quat::IDENTITY,
        }
    }
}

impl Pose {
    /// The direction the pose faces: its −Z.
    pub fn forward(self) -> Vec3 {
        self.orientation.rotate(vec3(0.0, 0.0, -1.0))
    }

    /// The pose's up: its +Y.
    pub fn up(self) -> Vec3 {
        self.orientation.rotate(vec3(0.0, 1.0, 0.0))
    }

    /// `p`, given in this pose's own space, in the space the pose is in.
    pub fn apply(self, p: Vec3) -> Vec3 {
        self.position + self.orientation.rotate(p)
    }
}

/// An eye's frustum: the angles from its forward to each side, in radians,
/// left and down negative for a frustum about the eye's forward.
#[derive(Debug, Clone, Copy, PartialEq, Default)]
pub struct Fov {
    pub left: f32,
    pub right: f32,
    pub down: f32,
    pub up: f32,
}

/// The camera an eye at `pose` sees through `fov` with, `near` metres to
/// its near plane and no far one.
pub fn eye_camera(pose: Pose, fov: Fov, near: f32) -> Camera {
    Camera {
        eye: pose.position,
        target: pose.position + pose.forward(),
        up: pose.up(),
        projection: Projection::Fov {
            left: fov.left,
            right: fov.right,
            down: fov.down,
            up: fov.up,
        },
        near,
        far: f32::INFINITY,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn close(a: Vec3, b: Vec3) -> bool {
        (a - b).length() < 1e-5
    }

    #[test]
    fn an_unturned_pose_looks_down_minus_z_with_y_up() {
        let p = Pose {
            position: vec3(0.0, 1.6, 0.0),
            ..Pose::default()
        };
        let c = eye_camera(p, Fov::default(), 0.05);
        assert!(close(c.target - c.eye, vec3(0.0, 0.0, -1.0)));
        assert!(close(c.up, vec3(0.0, 1.0, 0.0)));
        assert!(close(p.apply(vec3(1.0, 0.0, 0.0)), vec3(1.0, 1.6, 0.0)));
    }

    #[test]
    fn a_turned_pose_turns_its_camera() {
        let quarter = Quat::from_axis_angle(vec3(0.0, 1.0, 0.0), core::f32::consts::FRAC_PI_2);
        let p = Pose {
            position: Vec3::ZERO,
            orientation: quarter,
        };
        // A quarter turn left about +Y faces −X.
        assert!(close(p.forward(), vec3(-1.0, 0.0, 0.0)));
        let c = eye_camera(p, Fov::default(), 0.05);
        assert!(close(c.target, vec3(-1.0, 0.0, 0.0)));
    }
}
