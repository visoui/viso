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

/// The distances, in metres, an eye's depth image maps from as `camera`
/// draws it, as a compositor reads one (`XrCompositionLayerDepthInfoKHR`'s
/// `nearZ` and `farZ`): the distance at depth 0 and the one at depth 1.
/// The depth is reversed, so the first is the far plane's (infinite for a
/// camera without one) and the second the near plane's.
pub fn depth_distances(camera: &Camera) -> (f32, f32) {
    // The near plane as `Camera::view_proj` clamps it.
    (camera.far, camera.near.max(1e-4))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_depth_distances_are_where_the_projection_puts_depth_0_and_1() {
        let fov = Fov {
            left: -0.8,
            right: 0.7,
            down: -0.75,
            up: 0.8,
        };
        let depth_at = |c: &Camera, d: f32| {
            let p = c.eye + (c.target - c.eye).normalize() * d;
            c.view_proj(1.0).transform_point(p).z
        };
        // Without a far plane: 1 at the near plane, 0 only at infinity,
        // near / d between.
        let c = eye_camera(Pose::default(), fov, 0.05);
        let (at0, at1) = depth_distances(&c);
        assert_eq!(at0, f32::INFINITY);
        assert!((depth_at(&c, at1) - 1.0).abs() < 1e-5);
        assert!((depth_at(&c, 10.0) - 0.05 / 10.0).abs() < 1e-6);
        // With one: 0 at it.
        let c = Camera { far: 100.0, ..c };
        let (at0, at1) = depth_distances(&c);
        assert!(depth_at(&c, at0).abs() < 1e-5);
        assert!((depth_at(&c, at1) - 1.0).abs() < 1e-5);
    }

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
